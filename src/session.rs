//! A real pseudo-terminal session backed by portable-pty's ConPTY (Windows)
//! or openpty (Unix), and a vt100 screen model for rendering.

use std::env;
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use async_channel::{unbounded, Receiver};
use portable_pty::{
    native_pty_system, Child, CommandBuilder, MasterPty, PtyPair, PtySize,
};

use crate::devices::Device;
use crate::terminal::{
    line_selection, selected_text, word_selection, CellPoint, QueryResponder, Selection,
};
use crate::theme::TerminalPalette;

pub const SCROLLBACK_LEN: usize = 4_000;
pub const MIN_COLS: u16 = 12;
pub const MIN_ROWS: u16 = 4;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shell {
    pub program: String,
    pub args: Vec<String>,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LaunchSpec {
    /// A local program, such as the detected PowerShell installation.
    Command { program: String, args: Vec<String> },
    /// The system OpenSSH client with a device's validated arguments.
    Ssh(Device),
}

impl LaunchSpec {
    pub fn from_shell(shell: &Shell) -> Self {
        Self::Command {
            program: shell.program.clone(),
            args: shell.args.clone(),
        }
    }

    pub fn command_builder(&self) -> Result<CommandBuilder, String> {
        let (program, args) = match self {
            Self::Command { program, args } => (program.clone(), args.clone()),
            Self::Ssh(device) => (ssh_program(), device.ssh_args()?),
        };
        let mut builder = CommandBuilder::new(program);
        for arg in args {
            builder.arg(arg);
        }
        builder.env("TERM", "xterm-256color");
        builder.env("COLORTERM", "truecolor");
        if let Some(home) = home_dir() {
            builder.cwd(home);
        }
        Ok(builder)
    }
}

fn home_dir() -> Option<PathBuf> {
    let raw = env::var_os("USERPROFILE")
        .or_else(|| env::var_os("HOME"))
        .or_else(|| env::var_os("HOMEDRIVE").zip(env::var_os("HOMEPATH")).map(|(a, b)| {
            let mut joined = a;
            joined.push(b);
            joined
        }))?;
    let path = PathBuf::from(raw);
    path.is_dir().then_some(path)
}

fn find_in_path(file_name: &str) -> Option<PathBuf> {
    let path = env::var_os("PATH")?;
    env::split_paths(&path)
        .map(|dir| dir.join(file_name))
        .find(|candidate| candidate.is_file())
}

fn existing(candidate: PathBuf) -> Option<PathBuf> {
    candidate.is_file().then_some(candidate)
}

/// Prefer PowerShell 7, then Windows PowerShell, then cmd. All paths are
/// resolved to an executable so ConPTY does not need to search for them.
#[cfg(windows)]
pub fn local_shell() -> Shell {
    let system_root = env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));

    let pwsh = env::var_os("ProgramFiles")
        .map(|root| PathBuf::from(root).join(r"PowerShell\7\pwsh.exe"))
        .and_then(existing)
        .or_else(|| find_in_path("pwsh.exe"))
        .or_else(|| {
            env::var_os("LOCALAPPDATA").and_then(|root| {
                existing(PathBuf::from(root).join(r"Microsoft\WindowsApps\pwsh.exe"))
            })
        });
    if let Some(program) = pwsh {
        return Shell {
            program: program.to_string_lossy().into_owned(),
            args: vec!["-NoLogo".into()],
            label: "PowerShell 7".into(),
        };
    }

    let windows_powershell = existing(
        system_root
            .join(r"System32\WindowsPowerShell\v1.0\powershell.exe"),
    )
    .or_else(|| find_in_path("powershell.exe"));
    if let Some(program) = windows_powershell {
        return Shell {
            program: program.to_string_lossy().into_owned(),
            args: vec!["-NoLogo".into()],
            label: "Windows PowerShell".into(),
        };
    }

    let cmd = env::var_os("ComSpec")
        .map(PathBuf::from)
        .filter(|path| path.is_file())
        .or_else(|| existing(system_root.join(r"System32\cmd.exe")))
        .unwrap_or_else(|| PathBuf::from("cmd.exe"));
    Shell {
        program: cmd.to_string_lossy().into_owned(),
        args: Vec::new(),
        label: "命令提示符".into(),
    }
}

#[cfg(not(windows))]
pub fn local_shell() -> Shell {
    let program = env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
    let label = Path::new(&program)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("shell")
        .to_owned();
    Shell {
        program,
        args: Vec::new(),
        label,
    }
}

/// The in-box OpenSSH client is preferable to whatever `ssh` happens to be
/// first on PATH (Git for Windows also ships one).
fn ssh_program() -> String {
    #[cfg(windows)]
    {
        let system_root = env::var_os("SystemRoot")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        let in_box = system_root.join(r"System32\OpenSSH\ssh.exe");
        if in_box.is_file() {
            return in_box.to_string_lossy().into_owned();
        }
    }
    "ssh".into()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionStatus {
    Running,
    Exited(Option<u32>),
    Failed(String),
}

impl SessionStatus {
    pub fn is_running(&self) -> bool {
        matches!(self, Self::Running)
    }

    pub fn label(&self) -> String {
        match self {
            Self::Running => "运行中".into(),
            Self::Exited(Some(0)) => "已结束".into(),
            Self::Exited(Some(code)) => format!("已断开 · {code}"),
            Self::Exited(None) => "已断开".into(),
            Self::Failed(_) => "启动失败".into(),
        }
    }
}

#[derive(Clone, Debug)]
pub enum SessionEvent {
    Output(Vec<u8>),
    Exited(Option<u32>),
    Error(String),
}

pub struct TerminalSession {
    pub parser: vt100::Parser,
    pub status: SessionStatus,
    pub cols: u16,
    pub rows: u16,
    writer: Option<Box<dyn Write + Send>>,
    master: Option<Box<dyn MasterPty + Send>>,
    child: Option<Arc<Mutex<Box<dyn Child + Send + Sync>>>>,
    events: Receiver<SessionEvent>,
    responder: QueryResponder,
    theme: TerminalPalette,
    selection: Option<Selection>,
}

fn pty_size(rows: u16, cols: u16) -> PtySize {
    PtySize {
        rows,
        cols,
        pixel_width: 0,
        pixel_height: 0,
    }
}

impl TerminalSession {
    pub fn spawn(spec: LaunchSpec, rows: u16, cols: u16) -> Result<Self, String> {
        let rows = rows.max(MIN_ROWS);
        let cols = cols.max(MIN_COLS);
        let command = spec.command_builder()?;

        let pair = native_pty_system()
            .openpty(pty_size(rows, cols))
            .map_err(|error| format!("无法创建伪终端（ConPTY）：{error}"))?;
        let PtyPair { slave, master } = pair;
        let mut reader = master
            .try_clone_reader()
            .map_err(|error| format!("无法读取伪终端输出：{error}"))?;
        let writer = master
            .take_writer()
            .map_err(|error| format!("无法写入伪终端：{error}"))?;
        let child = slave
            .spawn_command(command)
            .map_err(|error| format!("无法启动终端进程：{error}"))?;
        drop(slave);

        let child: Arc<Mutex<Box<dyn Child + Send + Sync>>> = Arc::new(Mutex::new(child));
        let (sender, receiver) = unbounded();

        let reader_sender = sender.clone();
        let reader_thread = thread::Builder::new()
            .name("ffterm-reader".into())
            .spawn(move || {
                let mut buffer = [0u8; 8192];
                loop {
                    match reader.read(&mut buffer) {
                        Ok(0) => break,
                        Ok(read) => {
                            if reader_sender
                                .send_blocking(SessionEvent::Output(buffer[..read].to_vec()))
                                .is_err()
                            {
                                break;
                            }
                        }
                        Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                        Err(error) => {
                            let _ = reader_sender.send_blocking(SessionEvent::Error(format!(
                                "终端输出读取失败：{error}"
                            )));
                            break;
                        }
                    }
                }
            });
        if let Err(error) = reader_thread {
            if let Ok(mut child) = child.lock() {
                let _ = child.kill();
            }
            return Err(format!("无法启动终端输出线程：{error}"));
        }

        let monitor_child = child.clone();
        let monitor_sender = sender;
        let monitor = thread::Builder::new()
            .name("ffterm-wait".into())
            .spawn(move || loop {
                thread::sleep(Duration::from_millis(40));
                let status = match monitor_child.lock() {
                    Ok(mut child) => child.try_wait(),
                    Err(_) => break,
                };
                match status {
                    Ok(Some(status)) => {
                        let _ = monitor_sender
                            .send_blocking(SessionEvent::Exited(Some(status.exit_code())));
                        break;
                    }
                    Ok(None) => {}
                    Err(error) => {
                        let _ = monitor_sender
                            .send_blocking(SessionEvent::Error(format!("读取进程状态失败：{error}")));
                        break;
                    }
                }
            });
        if let Err(error) = monitor {
            if let Ok(mut child) = child.lock() {
                let _ = child.kill();
            }
            return Err(format!("无法启动进程状态线程：{error}"));
        }

        Ok(Self {
            parser: vt100::Parser::new(rows, cols, SCROLLBACK_LEN),
            status: SessionStatus::Running,
            cols,
            rows,
            writer: Some(writer),
            master: Some(master),
            child: Some(child),
            events: receiver,
            responder: QueryResponder::default(),
            theme: TerminalPalette::default(),
            selection: None,
        })
    }

    /// A session that never started; its parser contains a readable error so
    /// the terminal area (not just the header badge) explains what happened.
    pub fn failed(rows: u16, cols: u16, message: &str) -> Self {
        let rows = rows.max(MIN_ROWS);
        let cols = cols.max(MIN_COLS);
        let mut parser = vt100::Parser::new(rows, cols, SCROLLBACK_LEN);
        feed_error(&mut parser, "无法启动终端", message, Some("按「重新连接」重试，或检查设备配置与系统 SSH 客户端。"));
        let (_sender, receiver) = unbounded();
        Self {
            parser,
            status: SessionStatus::Failed(message.trim().to_owned()),
            cols,
            rows,
            writer: None,
            master: None,
            child: None,
            events: receiver,
            responder: QueryResponder::default(),
            theme: TerminalPalette::default(),
            selection: None,
        }
    }

    pub fn events(&self) -> Receiver<SessionEvent> {
        self.events.clone()
    }

    pub fn apply_event(&mut self, event: SessionEvent) {
        match event {
            SessionEvent::Output(bytes) => {
                if !bytes.is_empty() {
                    self.selection = None;
                    self.parser.process(&bytes);
                    // ConPTY asks for the cursor position at startup and
                    // around resizes; without this reply the pane stays blank.
                    let replies = self
                        .responder
                        .feed(&bytes, self.parser.screen(), &self.theme);
                    if !replies.is_empty() {
                        if let Some(writer) = self.writer.as_mut() {
                            let _ = writer.write_all(&replies).and_then(|_| writer.flush());
                        }
                    }
                }
            }
            SessionEvent::Exited(code) => {
                // A reader error may have arrived first; the real exit status
                // is authoritative once the monitor reports it.
                self.status = SessionStatus::Exited(code);
                self.writer.take();
            }
            SessionEvent::Error(message) => {
                if self.status.is_running() {
                    self.selection = None;
                    self.status = SessionStatus::Failed(message.clone());
                    self.writer.take();
                    feed_error(
                        &mut self.parser,
                        "终端连接中断",
                        &message,
                        Some("按「重新连接」重试。"),
                    );
                    self.master.take();
                }
            }
        }
    }

    /// Send bytes to the process. Typing always returns the local view to the
    /// live prompt, just like walking back down from scrollback in a terminal.
    pub fn write(&mut self, bytes: &[u8]) -> bool {
        if !self.status.is_running() {
            return false;
        }
        self.selection = None;
        let result = match self.writer.as_mut() {
            Some(writer) => writer.write_all(bytes).and_then(|_| writer.flush()),
            None => return false,
        };
        match result {
            Ok(()) => {
                self.parser.screen_mut().set_scrollback(0);
                true
            }
            Err(error) => {
                self.writer.take();
                self.status = SessionStatus::Failed(format!("无法写入终端：{error}"));
                feed_error(
                    &mut self.parser,
                    "无法写入终端",
                    &format!("{error}"),
                    Some("按「重新连接」重试。"),
                );
                false
            }
        }
    }

    /// Resize both the child PTY (so full-screen apps get SIGWINCH / a
    /// WINDOW_BUFFER_SIZE_EVENT) and the local screen model.
    pub fn resize(&mut self, rows: u16, cols: u16) {
        let rows = rows.max(MIN_ROWS);
        let cols = cols.max(MIN_COLS);
        if rows == self.rows && cols == self.cols {
            return;
        }
        self.selection = None;
        if rows < self.rows {
            self.preserve_bottom_on_height_shrink(rows);
        }
        self.rows = rows;
        self.cols = cols;
        if let Some(master) = self.master.as_ref() {
            let _ = master.resize(pty_size(rows, cols));
        }
        self.parser.screen_mut().set_size(rows, cols);
    }

    /// vt100's `set_size` simply truncates the bottom rows when the height
    /// shrinks. Only scroll when the cursor would fall outside the new
    /// viewport; then move just enough top rows into scrollback so the cursor
    /// (normally the shell prompt) stays visible. When the cursor is already
    /// inside the new viewport there is nothing to rescue: scrolling in that
    /// case would wrongly push a top-aligned prompt into history and leave the
    /// user looking at an empty "history" view after a resize.
    fn preserve_bottom_on_height_shrink(&mut self, new_rows: u16) {
        let screen = self.parser.screen();
        if screen.alternate_screen() {
            return;
        }
        let (cursor_row, _) = screen.cursor_position();
        if cursor_row < new_rows {
            return;
        }
        let scroll_up = cursor_row.saturating_sub(new_rows).saturating_add(1);
        let sequence = format!("\x1b[{scroll_up}S\x1b[{scroll_up}A");
        self.parser.process(sequence.as_bytes());
    }

    /// Move through scrollback history; positive values go back in time.
    pub fn scroll_by(&mut self, lines: isize) -> bool {
        if self.parser.screen().alternate_screen() {
            return false;
        }
        let changed = {
            let screen = self.parser.screen_mut();
            let current = screen.scrollback();
            if lines >= 0 {
                // `scrollback_len()` is the configured capacity, not the
                // number of rows actually stored. Setting usize::MAX asks
                // vt100 to clamp to the real top of history.
                screen.set_scrollback(usize::MAX);
                let top = screen.scrollback();
                screen.set_scrollback(current);
                let next = current.saturating_add(lines as usize).min(top);
                if next == current {
                    false
                } else {
                    screen.set_scrollback(next);
                    true
                }
            } else {
                let next = current.saturating_sub(lines.unsigned_abs());
                if next == current {
                    false
                } else {
                    screen.set_scrollback(next);
                    true
                }
            }
        };
        if changed {
            self.selection = None;
        }
        changed
    }

    /// Actual number of rows currently available above the live viewport.
    /// `Screen::scrollback_len()` reports the configured capacity, so ask
    /// vt100 to clamp to the real top instead.
    pub fn scrollback_top(&mut self) -> usize {
        if self.parser.screen().alternate_screen() {
            return 0;
        }
        let screen = self.parser.screen_mut();
        let current = screen.scrollback();
        screen.set_scrollback(usize::MAX);
        let top = screen.scrollback();
        screen.set_scrollback(current);
        top
    }

    /// Scroll to an absolute number of rows above the live viewport (clamped
    /// to the available history). Used by the draggable scrollbar.
    pub fn set_scrollback_offset(&mut self, rows: usize) -> bool {
        if self.parser.screen().alternate_screen() {
            return false;
        }
        let changed = {
            let screen = self.parser.screen_mut();
            let before = screen.scrollback();
            screen.set_scrollback(rows);
            screen.scrollback() != before
        };
        if changed {
            self.selection = None;
        }
        changed
    }

    pub fn clear(&mut self) {
        self.selection = None;
        self.parser.screen_mut().clear_scrollback();
        self.parser.process(b"\x1b[2J\x1b[H");
    }

    pub fn set_theme(&mut self, theme: TerminalPalette) {
        self.theme = theme;
    }

    // ------------------------------------------------------------ selection

    fn normalize_point(&self, point: CellPoint) -> CellPoint {
        let (rows, cols) = self.parser.screen().size();
        if rows == 0 || cols == 0 {
            return CellPoint::default();
        }
        let row = point.row.min(rows - 1);
        let mut col = point.col.min(cols - 1);
        if col > 0
            && self
                .parser
                .screen()
                .cell(row, col)
                .is_some_and(|cell| cell.is_wide_continuation())
        {
            col -= 1;
        }
        CellPoint::new(row, col)
    }

    pub fn start_selection(&mut self, point: CellPoint) {
        let point = self.normalize_point(point);
        self.selection = Some(Selection::new(point, point));
    }

    /// Move the selection head while keeping the drag anchor. Returns whether
    /// the visible selection changed.
    pub fn update_selection(&mut self, point: CellPoint) -> bool {
        let Some(current) = self.selection else {
            self.start_selection(point);
            return true;
        };
        let next = Selection::new(current.anchor, self.normalize_point(point));
        if next == current {
            false
        } else {
            self.selection = Some(next);
            true
        }
    }

    /// Shift-click: keep the existing anchor and place the head at `point`.
    pub fn extend_selection(&mut self, point: CellPoint) -> bool {
        let point = self.normalize_point(point);
        let next = Selection::new(
            self.selection
                .map(|selection| selection.anchor)
                .unwrap_or(point),
            point,
        );
        if self.selection == Some(next) {
            false
        } else {
            self.selection = Some(next);
            true
        }
    }

    pub fn select_word_at(&mut self, point: CellPoint) -> bool {
        let point = self.normalize_point(point);
        let Some(next) = word_selection(self.parser.screen(), point) else {
            return false;
        };
        let changed = self.selection != Some(next);
        self.selection = Some(next);
        changed
    }

    pub fn select_line_at(&mut self, point: CellPoint) -> bool {
        let point = self.normalize_point(point);
        let Some(next) = line_selection(self.parser.screen(), point.row) else {
            return false;
        };
        let changed = self.selection != Some(next);
        self.selection = Some(next);
        changed
    }

    pub fn clear_selection(&mut self) -> bool {
        self.selection.take().is_some()
    }

    pub fn selection(&self) -> Option<Selection> {
        self.selection
    }

    pub fn has_selection(&self) -> bool {
        self.selection.is_some()
    }

    pub fn selected_text(&self) -> Option<String> {
        let selection = self.selection?;
        let text = selected_text(self.parser.screen(), selection);
        (!text.is_empty()).then_some(text)
    }
}

impl Drop for TerminalSession {
    fn drop(&mut self) {
        // Always try, even after an I/O error changed the status: the process
        // can still be alive when only the output reader failed.
        if let Some(child) = self.child.take() {
            if let Ok(mut child) = child.lock() {
                let _ = child.kill();
            }
        }
        self.writer.take();
        self.master.take();
    }
}

fn sanitize_terminal_text(message: &str) -> String {
    message
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .chars()
        .map(|ch| if ch.is_control() && ch != '\n' && ch != '\t' { ' ' } else { ch })
        .collect::<String>()
        .trim()
        .to_owned()
}

fn feed_error(
    parser: &mut vt100::Parser,
    title: &str,
    message: &str,
    hint: Option<&str>,
) {
    let message = sanitize_terminal_text(message).replace('\n', "\r\n  ");
    let title = sanitize_terminal_text(title);
    let mut output = format!(
        "\x1b[0m\x1b[2J\x1b[H\r\n  \x1b[1;31m{title}\x1b[0m\r\n\r\n  {message}\x1b[0m\r\n"
    );
    if let Some(hint) = hint {
        output.push_str(&format!(
            "\r\n  \x1b[90m{}\x1b[0m\r\n",
            sanitize_terminal_text(hint)
        ));
    }
    output.push_str("\x1b[0m");
    parser.process(output.as_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    fn command(program: &str, args: &[&str]) -> LaunchSpec {
        LaunchSpec::Command {
            program: program.into(),
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
        }
    }

    #[cfg(windows)]
    fn echo_spec(text: &str) -> LaunchSpec {
        command("cmd.exe", &["/Q", "/C", &format!("echo {text}")])
    }

    #[cfg(not(windows))]
    fn echo_spec(text: &str) -> LaunchSpec {
        let script = format!("echo {text}");
        command("/bin/sh", &["-c", &script])
    }

    /// Apply events as they arrive (so ConPTY's cursor query gets its reply)
    /// until both reader and monitor threads have closed the channel. A helper
    /// thread + std mpsc gives the test a hard timeout.
    fn pump_until_closed(session: &mut TerminalSession) -> Vec<SessionEvent> {
        let events = session.events();
        let (done_tx, done_rx) = mpsc::channel();
        thread::spawn(move || {
            while let Ok(event) = events.recv_blocking() {
                if done_tx.send(event).is_err() {
                    break;
                }
            }
        });
        let mut collected = Vec::new();
        loop {
            match done_rx.recv_timeout(Duration::from_secs(15)) {
                Ok(event) => {
                    session.apply_event(event.clone());
                    collected.push(event);
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    panic!("PTY threads did not finish in time; collected {collected:?}")
                }
            }
        }
        collected
    }

    #[test]
    fn local_shell_is_detected_and_builds_a_command() {
        let shell = local_shell();
        assert!(!shell.program.is_empty());
        assert!(!shell.label.is_empty());
        let spec = LaunchSpec::from_shell(&shell);
        assert!(spec.command_builder().is_ok());
    }

    #[test]
    fn ssh_launch_validates_the_host_before_building_a_command() {
        let mut device = Device {
            id: "ssh-bad".into(),
            name: "bad".into(),
            host: "-oProxyCommand=calc".into(),
            port: 22,
            username: String::new(),
        };
        let error = LaunchSpec::Ssh(device.clone())
            .command_builder()
            .expect_err("leading dash must be rejected");
        assert!(error.contains("-"));
        device.host = "example.com".into();
        assert!(LaunchSpec::Ssh(device).command_builder().is_ok());
    }

    #[test]
    fn pty_runs_a_process_and_captures_its_output_and_exit_code() {
        let mut session =
            TerminalSession::spawn(echo_spec("ffterm-pty-ok"), 10, 80).expect("spawn pty");
        let events = pump_until_closed(&mut session);
        let mut saw_exit = false;
        for event in events {
            if let SessionEvent::Exited(code) = &event {
                assert_eq!(*code, Some(0));
                saw_exit = true;
            }
        }
        assert!(saw_exit, "monitor thread must report the exit status");
        assert!(matches!(session.status, SessionStatus::Exited(Some(0))));
        let contents = session.parser.screen().contents();
        assert!(
            contents.contains("ffterm-pty-ok"),
            "terminal contents were: {contents:?}"
        );
    }

    #[cfg(windows)]
    #[test]
    fn interactive_pty_accepts_input_and_resizes() {
        let mut session = TerminalSession::spawn(command("cmd.exe", &["/Q"]), 10, 80)
            .expect("spawn interactive cmd");
        session.resize(16, 100);
        assert_eq!(session.parser.screen().size(), (16, 100));
        assert!(session.write(b"echo interactive-ok\r\n"));
        let events = session.events();
        let (done_tx, done_rx) = mpsc::channel();
        thread::spawn(move || {
            while let Ok(event) = events.recv_blocking() {
                if done_tx.send(event).is_err() {
                    break;
                }
            }
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        let mut all = String::new();
        while std::time::Instant::now() < deadline {
            match done_rx.recv_timeout(Duration::from_millis(150)) {
                Ok(event) => {
                    if let SessionEvent::Output(bytes) = &event {
                        all.push_str(&String::from_utf8_lossy(bytes));
                    }
                    session.apply_event(event);
                    if all.contains("interactive-ok") {
                        break;
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(_) => break,
            }
        }
        assert!(all.contains("interactive-ok"), "cmd output was {all:?}");
        assert!(session.write(b"exit\r\n"));
    }

    #[test]
    fn scrollback_clamps_and_follows_output() {
        let mut parser = vt100::Parser::new(3, 20, 50);
        for index in 0..12 {
            parser.process(format!("line-{index}\r\n").as_bytes());
        }
        assert!(parser.screen().scrollback_len() > 0);
        let mut session = TerminalSession::failed(3, 20, "unused");
        session.parser = parser;
        session.rows = 3;
        session.cols = 20;
        assert!(session.scroll_by(3));
        assert_eq!(session.parser.screen().scrollback(), 3);
        assert!(session.scroll_by(1000));
        let maximum = session.parser.screen().scrollback();
        assert!(maximum > 0);
        assert!(!session.scroll_by(1), "already at the top of history");
        assert!(session.scroll_by(-1000));
        assert_eq!(session.parser.screen().scrollback(), 0);
        assert!(!session.scroll_by(-1));
    }

    #[test]
    fn failed_session_renders_its_error_in_the_parser() {
        let session = TerminalSession::failed(10, 60, "ssh.exe not found");
        assert!(matches!(session.status, SessionStatus::Failed(_)));
        assert!(session.parser.screen().contents().contains("ssh.exe not found"));
        assert!(session.parser.screen().contents().contains("无法启动终端"));
    }

    #[test]
    fn selection_copies_exact_text_and_is_cleared_by_output_resize_and_scroll() {
        let mut session = TerminalSession::failed(4, 20, "unused");
        session.parser = vt100::Parser::new(4, 20, 20);
        session
            .parser
            .process(b"first line\r\nsecond line\r\nthird line\r\nfourth");
        session.rows = 4;
        session.cols = 20;

        session.start_selection(CellPoint::new(0, 0));
        assert!(session.update_selection(CellPoint::new(1, 5)));
        assert_eq!(
            session.selected_text().as_deref(),
            Some("first line\nsecond")
        );
        assert!(session.select_word_at(CellPoint::new(1, 2)));
        assert_eq!(session.selected_text().as_deref(), Some("second"));
        assert!(session.select_line_at(CellPoint::new(2, 5)));
        assert_eq!(session.selected_text().as_deref(), Some("third line"));

        // A theme change keeps the selection; layout and screen changes do not.
        let night = crate::theme::palette(crate::theme::ThemePreference::Night).terminal;
        session.set_theme(night);
        assert!(session.has_selection());
        session.resize(5, 30);
        assert!(!session.has_selection());

        session.start_selection(CellPoint::new(0, 0));
        session.update_selection(CellPoint::new(0, 4));
        assert!(session.selected_text().is_some());
        session.apply_event(SessionEvent::Output(b"!".to_vec()));
        assert!(!session.has_selection());

        for index in 0..12 {
            session
                .parser
                .process(format!("line {index}\r\n").as_bytes());
        }
        session.start_selection(CellPoint::new(0, 0));
        session.update_selection(CellPoint::new(0, 3));
        assert!(session.scroll_by(2));
        assert!(!session.has_selection());
    }

    #[test]
    fn shrinking_height_scrolls_top_rows_into_history_and_keeps_the_prompt() {
        let mut session = TerminalSession::failed(6, 30, "unused");
        session.parser = vt100::Parser::new(6, 30, 50);
        session.rows = 6;
        session.cols = 30;
        session
            .parser
            .process(b"row-1\r\nrow-2\r\nrow-3\r\nrow-4\r\nrow-5\r\n$ prompt>");
        assert!(session.parser.screen().contents().contains("$ prompt>"));

        // MIN_ROWS is 4, so a 6-row terminal shrinks to 4 rows by 2 rows.
        session.resize(4, 30);
        assert_eq!(session.parser.screen().size(), (4, 30));
        let shrunk = session.parser.screen().contents();
        assert!(
            shrunk.contains("$ prompt>"),
            "the bottom prompt must stay visible after shrinking: {shrunk:?}"
        );
        assert!(shrunk.contains("row-4") && shrunk.contains("row-5"));
        let top = session.scrollback_top();
        assert!(top >= 2, "the scrolled-off top rows belong to history");
        assert_eq!(session.parser.screen().scrollback(), 0);

        // Growing again must not make the preserved prompt disappear.
        session.resize(6, 30);
        let expanded = session.parser.screen().contents();
        assert!(
            expanded.contains("$ prompt>"),
            "the prompt must still be there after expanding: {expanded:?}"
        );
        assert!(expanded.contains("row-3") || expanded.contains("row-4"));

        // Draggable scrollbar helpers address absolute history positions.
        let top = session.scrollback_top();
        assert!(top > 0);
        assert!(session.set_scrollback_offset(top));
        assert_eq!(session.parser.screen().scrollback(), top);
        assert!(session.set_scrollback_offset(0));
        assert_eq!(session.parser.screen().scrollback(), 0);
        assert!(!session.set_scrollback_offset(0));
    }

    #[test]
    fn shrinking_height_keeps_a_top_prompt_live_without_entering_history() {
        let mut session = TerminalSession::failed(10, 40, "unused");
        session.parser = vt100::Parser::new(10, 40, 50);
        session.rows = 10;
        session.cols = 40;
        session.parser.process(b"PS C:\\Users\\me>");
        assert_eq!(session.parser.screen().scrollback(), 0);

        session.resize(6, 40);
        let screen = session.parser.screen();
        assert_eq!(screen.size(), (6, 40));
        assert_eq!(
            screen.scrollback(),
            0,
            "shrinking must not put the terminal into history view"
        );
        assert!(
            screen.contents().contains("PS C:\\Users\\me>"),
            "a prompt near the top stays visible when only empty rows are removed"
        );
        assert_eq!(
            session.scrollback_top(),
            0,
            "no rows should be pushed into history when the cursor stays in view"
        );

        session.resize(10, 40);
        let screen = session.parser.screen();
        assert_eq!(screen.scrollback(), 0);
        assert!(screen.contents().contains("PS C:\\Users\\me>"));
    }

}
