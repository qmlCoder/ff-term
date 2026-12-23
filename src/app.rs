//! FF Term's native GPUI view and the window entry point.
//!
//! The window is deliberately a two-pane composition: a warm, quiet device
//! list on the left and an edge-to-edge ink terminal on the right. GPUI Kit
//! provides the runtime, assets, theme and text input controls; the terminal
//! surface itself is painted from the vt100 screen model in `terminal.rs`.

use std::collections::HashMap;
use std::ops::Range;
use std::time::Duration;

use gpui_kit::assets::{AllAssets, IconName};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::theme::{Theme, ThemeMode};
use gpui_kit::component::{Icon, Sizable as _, Size as UiSize};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::devices::{
    default_store_path, next_device_id, Device, DeviceFields, DeviceStore, LOCAL_ID, LOCAL_NAME,
};
use crate::session::{
    local_shell, LaunchSpec, SessionStatus, Shell, TerminalSession, MIN_COLS, MIN_ROWS,
};
use crate::terminal::{
    encode_wheel_mouse, map_key, paste_bytes, styled_lines, CellPoint, CursorPaint, StyledLine,
    TerminalKey,
};
use crate::theme::{palette, Palette, TerminalPalette, ThemePreference};
use vt100::MouseProtocolMode;

// ---------------------------------------------------------------------------
// Visual language
// ---------------------------------------------------------------------------

const UI_FONT: &str = "Microsoft YaHei";
const TERM_FONT: &str = "Cascadia Mono";
const SIDEBAR_W: f32 = 292.0;
const TAB_BAR_H: f32 = 42.0;
const PANE_HEADER_H: f32 = 30.0;
const SPLIT_DIVIDER_W: f32 = 1.0;
const MAX_PANES_PER_TAB: usize = 4;
const SCROLLBAR_WIDTH: f32 = 12.0;
const SCROLLBAR_INSET: f32 = 2.0;
const SCROLLBAR_MARGIN: f32 = 6.0;
const SCROLLBAR_MIN_THUMB: f32 = 24.0;
const DEVICE_MENU_W: f32 = 170.0;
const DEVICE_MENU_H: f32 = 46.0;
const TERM_FONT_SIZE: f32 = 14.0;
const TERM_LINE_HEIGHT: f32 = 20.0;
const TERM_PAD_X: f32 = 22.0;
const TERM_PAD_Y: f32 = 16.0;

// ---------------------------------------------------------------------------
// Small reusable element builders
// ---------------------------------------------------------------------------

fn clickable(
    cx: &mut Context<AppView>,
    id: impl Into<ElementId>,
    handler: impl Fn(&mut AppView, &mut Window, &mut Context<AppView>) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .cursor_pointer()
        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
            handler(this, window, cx)
        }))
}

fn sidebar_icon_button(
    cx: &mut Context<AppView>,
    id: &'static str,
    icon: IconName,
    label: &'static str,
    palette: &Palette,
    handler: impl Fn(&mut AppView, &mut Window, &mut Context<AppView>) + 'static,
) -> Stateful<Div> {
    clickable(cx, id, handler)
        .size(px(32.))
        .rounded(px(10.))
        .flex()
        .items_center()
        .justify_center()
        .text_color(rgb(palette.ink_soft))
        .aria_label(label)
        .hover(move |style| style.bg(rgb(palette.icon_button_hover)))
        .child(Icon::new(icon).size(px(16.)))
}

#[derive(Clone, Copy)]
enum ModalButtonStyle {
    Primary,
    Secondary,
    Danger,
    DangerGhost,
}

fn modal_button(
    cx: &mut Context<AppView>,
    id: &'static str,
    label: &'static str,
    style: ModalButtonStyle,
    palette: &Palette,
    handler: impl Fn(&mut AppView, &mut Window, &mut Context<AppView>) + 'static,
) -> Stateful<Div> {
    let (background, hover_background, foreground, border) = match style {
        ModalButtonStyle::Primary => (
            palette.accent,
            palette.accent_hover,
            palette.accent_fg,
            palette.accent,
        ),
        ModalButtonStyle::Secondary => (
            palette.secondary_bg,
            palette.secondary_hover,
            palette.secondary_fg,
            palette.secondary_border,
        ),
        ModalButtonStyle::Danger => (
            palette.danger_bg,
            palette.danger_hover,
            palette.danger_fg,
            palette.danger_border,
        ),
        ModalButtonStyle::DangerGhost => (
            palette.modal_bg,
            palette.danger_ghost_hover,
            palette.danger_ghost_fg,
            palette.modal_bg,
        ),
    };
    clickable(cx, id, handler)
        .h(px(36.))
        .px(px(15.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(10.))
        .bg(rgb(background))
        .border(px(1.))
        .border_color(rgb(border))
        .text_color(rgb(foreground))
        .text_size(px(12.5))
        .font_weight(FontWeight::MEDIUM)
        .hover(move |style| style.bg(rgb(hover_background)))
        .child(label)
}

pub(crate) struct DeviceEditor {
    pub(crate) mode: EditorMode,
    pub(crate) name: Entity<InputState>,
    pub(crate) host: Entity<InputState>,
    pub(crate) user: Entity<InputState>,
    pub(crate) port: Entity<InputState>,
    pub(crate) error: Option<String>,
    pub(crate) confirm_delete: bool,
    _subscriptions: Vec<Subscription>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum EditorMode {
    Add,
    Edit(String),
}

pub(crate) type SessionId = u64;

/// A tab's pane layout. Splits are always left/right; each leaf owns one PTY
/// session. Kept as a tree so splitting an already-split pane behaves like a
/// terminal emulator (the splitter divides only the active pane's space).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PaneNode {
    Pane {
        session: SessionId,
        label: String,
    },
    Split {
        left: Box<PaneNode>,
        right: Box<PaneNode>,
    },
}

impl PaneNode {
    fn pane(session: SessionId, label: String) -> Self {
        Self::Pane { session, label }
    }

    fn is_split(&self) -> bool {
        matches!(self, Self::Split { .. })
    }

    pub(crate) fn pane_count(&self) -> usize {
        match self {
            Self::Pane { .. } => 1,
            Self::Split { left, right } => left.pane_count() + right.pane_count(),
        }
    }

    fn contains(&self, target: SessionId) -> bool {
        match self {
            Self::Pane { session, .. } => *session == target,
            Self::Split { left, right } => left.contains(target) || right.contains(target),
        }
    }

    pub(crate) fn first_session(&self) -> SessionId {
        match self {
            Self::Pane { session, .. } => *session,
            Self::Split { left, .. } => left.first_session(),
        }
    }

    fn first_label(&self) -> &str {
        match self {
            Self::Pane { label, .. } => label,
            Self::Split { left, .. } => left.first_label(),
        }
    }

    fn collect_sessions(&self, out: &mut Vec<SessionId>) {
        match self {
            Self::Pane { session, .. } => out.push(*session),
            Self::Split { left, right } => {
                left.collect_sessions(out);
                right.collect_sessions(out);
            }
        }
    }

    pub(crate) fn session_ids(&self) -> Vec<SessionId> {
        let mut ids = Vec::new();
        self.collect_sessions(&mut ids);
        ids
    }

    fn collect_panes(&self, out: &mut Vec<(SessionId, String)>) {
        match self {
            Self::Pane { session, label } => out.push((*session, label.clone())),
            Self::Split { left, right } => {
                left.collect_panes(out);
                right.collect_panes(out);
            }
        }
    }

    /// Replace `target` with `[old pane | new pane]`. Returns false when the
    /// target is not part of this tree.
    fn split_right(&mut self, target: SessionId, new_session: SessionId, new_label: String) -> bool {
        match self {
            Self::Pane { session, .. } if *session == target => {
                let old_session = *session;
                let old_label = match self {
                    Self::Pane { label, .. } => std::mem::take(label),
                    _ => unreachable!(),
                };
                *self = Self::Split {
                    left: Box::new(Self::pane(old_session, old_label)),
                    right: Box::new(Self::pane(new_session, new_label)),
                };
                true
            }
            Self::Pane { .. } => false,
            Self::Split { left, right } => {
                left.split_right(target, new_session, new_label.clone())
                    || right.split_right(target, new_session, new_label)
            }
        }
    }

    /// Remove a leaf. The parent Split collapses to the surviving sibling.
    fn remove_leaf(&mut self, target: SessionId) -> bool {
        let Self::Split { left, right } = self else {
            return false;
        };
        if matches!(left.as_ref(), Self::Pane { session, .. } if *session == target) {
            *self = right.as_ref().clone();
            return true;
        }
        if matches!(right.as_ref(), Self::Pane { session, .. } if *session == target) {
            *self = left.as_ref().clone();
            return true;
        }
        left.remove_leaf(target) || right.remove_leaf(target)
    }
}

#[derive(Clone, Debug)]
pub(crate) struct TerminalTab {
    pub(crate) title: String,
    pub(crate) root: PaneNode,
    pub(crate) active_pane: SessionId,
}

#[derive(Clone, Debug)]
pub(crate) struct DeviceWorkspace {
    pub(crate) tabs: Vec<TerminalTab>,
    pub(crate) active_tab: usize,
    next_terminal_number: u32,
}

impl DeviceWorkspace {
    fn new() -> Self {
        Self {
            tabs: Vec::new(),
            active_tab: 0,
            next_terminal_number: 1,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct PaneMetrics {
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) width: f32,
    pub(crate) height: f32,
    pub(crate) header_h: f32,
    pub(crate) cols: u16,
    pub(crate) rows: u16,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct PaneDivider {
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) width: f32,
    pub(crate) height: f32,
}

#[derive(Clone, Copy, Debug)]
struct ScrollbarDrag {
    session_id: SessionId,
    start_y: f32,
    start_pos: f32,
    top: f32,
    travel: f32,
}

#[derive(Clone, Debug)]
pub(crate) struct DeviceContextMenu {
    pub(crate) device_id: String,
    pub(crate) x: f32,
    pub(crate) y: f32,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct ScrollbarGeometry {
    pub(crate) track_y: f32,
    pub(crate) track_height: f32,
    pub(crate) thumb_offset: f32,
    pub(crate) thumb_height: f32,
    pub(crate) travel: f32,
}

/// Scrollbar geometry in window coordinates. The thumb represents the visible
/// rows out of all history + visible rows; `offset` is vt100's count of rows
/// above the live viewport, so "position from top" is `top - offset`.
pub(crate) fn scrollbar_geometry(
    metrics: &PaneMetrics,
    rows: u16,
    top: usize,
    offset: usize,
) -> Option<ScrollbarGeometry> {
    if top == 0 || rows == 0 {
        return None;
    }
    let body_height = (metrics.height - metrics.header_h).max(1.0);
    let track_height = (body_height - 2.0 * SCROLLBAR_MARGIN).max(1.0);
    let total = (top + rows as usize) as f32;
    let thumb_height = (track_height * rows as f32 / total)
        .clamp(SCROLLBAR_MIN_THUMB.min(track_height), track_height);
    let travel = (track_height - thumb_height).max(0.0);
    let position = top as f32 - offset.min(top) as f32;
    let fraction = (position / top as f32).clamp(0.0, 1.0);
    Some(ScrollbarGeometry {
        track_y: TAB_BAR_H + metrics.y + metrics.header_h + SCROLLBAR_MARGIN,
        track_height,
        thumb_offset: fraction * travel,
        thumb_height,
        travel,
    })
}

impl DeviceEditor {
    fn new(
        mode: EditorMode,
        device: Option<&Device>,
        window: &mut Window,
        cx: &mut Context<AppView>,
    ) -> Self {
        let name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("例如：开发服务器")
                .default_value(device.map(|d| d.name.clone()).unwrap_or_default())
        });
        let host = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("IP 或域名，例如 192.168.1.10")
                .default_value(device.map(|d| d.host.clone()).unwrap_or_default())
        });
        let user = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("留空则使用 SSH 默认用户")
                .default_value(device.map(|d| d.username.clone()).unwrap_or_default())
        });
        let port = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("22")
                .default_value(
                    device
                        .map(|d| d.port.to_string())
                        .unwrap_or_else(|| "22".into()),
                )
        });
        Self {
            mode,
            name,
            host,
            user,
            port,
            error: None,
            confirm_delete: false,
            _subscriptions: Vec::new(),
        }
    }

    fn wire_enter(&mut self, cx: &mut Context<AppView>) {
        for input in [&self.name, &self.host, &self.user, &self.port] {
            let subscription = cx.subscribe(input, |_this, _input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    let weak = cx.entity().downgrade();
                    cx.defer(move |cx| {
                        let _ = weak.update(cx, |this, cx| this.submit_editor(cx));
                    });
                }
            });
            self._subscriptions.push(subscription);
        }
    }

    fn read_fields(&self, cx: &App) -> DeviceFields {
        DeviceFields {
            name: self.name.read(cx).value().to_string(),
            host: self.host.read(cx).value().to_string(),
            port: self.port.read(cx).value().to_string(),
            username: self.user.read(cx).value().to_string(),
        }
    }
}

pub struct AppView {
    pub(crate) active_id: String,
    pub(crate) store: DeviceStore,
    pub(crate) sessions: HashMap<SessionId, TerminalSession>,
    session_tasks: HashMap<SessionId, Task<()>>,
    pub(crate) workspaces: HashMap<String, DeviceWorkspace>,
    tab_scroll: ScrollHandle,
    pub(crate) pane_metrics: HashMap<SessionId, PaneMetrics>,
    pub(crate) pane_dividers: Vec<PaneDivider>,
    next_session_id: SessionId,
    pub(crate) editor: Option<DeviceEditor>,
    pub(crate) focus: FocusHandle,
    local_shell: Shell,
    notice: Option<String>,
    pub(crate) theme: ThemePreference,
    pub(crate) palette: Palette,
    pub(crate) window_title: String,
    pub(crate) sidebar_collapsed: bool,
    pub(crate) ime_preedit: Option<String>,
    pub(crate) device_menu: Option<DeviceContextMenu>,
    scrollback_tops: HashMap<SessionId, usize>,
    scrollbar_drag: Option<ScrollbarDrag>,
    term_cols: u16,
    term_rows: u16,
    term_cell_width: f32,
    scroll_remainder: f32,
    focus_terminal_pending: bool,
    selection_dragging: Option<SessionId>,
    toast: Option<(u64, String)>,
    toast_seq: u64,
    toast_task: Option<Task<()>>,
    persist_theme: bool,
    /// Disabled only by the headless UI tests, which should never spawn a shell.
    auto_connect: bool,
}

impl AppView {
    pub fn new(
        store: DeviceStore,
        notice: Option<String>,
        local_shell: Shell,
        theme: ThemePreference,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self::build(
            store,
            notice,
            local_shell,
            theme,
            window,
            cx,
            true,
            true,
        );
        this.ensure_workspace(LOCAL_ID, cx);
        crate::window_chrome::apply(window, &this.palette);
        window.focus(&this.focus, cx);
        this
    }

    #[cfg(test)]
    pub(crate) fn for_test(
        store: DeviceStore,
        local_shell: Shell,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self::build(
            store,
            None,
            local_shell,
            ThemePreference::Day,
            window,
            cx,
            false,
            false,
        );
        this.ensure_workspace(LOCAL_ID, cx);
        this
    }

    fn build(
        store: DeviceStore,
        notice: Option<String>,
        local_shell: Shell,
        theme: ThemePreference,
        _window: &mut Window,
        cx: &mut Context<Self>,
        auto_connect: bool,
        persist_theme: bool,
    ) -> Self {
        Self {
            active_id: LOCAL_ID.to_owned(),
            store,
            sessions: HashMap::new(),
            session_tasks: HashMap::new(),
            workspaces: HashMap::new(),
            tab_scroll: ScrollHandle::new(),
            pane_metrics: HashMap::new(),
            pane_dividers: Vec::new(),
            next_session_id: 0,
            editor: None,
            focus: cx.focus_handle(),
            local_shell,
            notice,
            theme,
            palette: palette(theme),
            window_title: String::new(),
            sidebar_collapsed: false,
            ime_preedit: None,
            device_menu: None,
            scrollback_tops: HashMap::new(),
            scrollbar_drag: None,
            term_cols: 100,
            term_rows: 28,
            term_cell_width: 8.4,
            scroll_remainder: 0.0,
            focus_terminal_pending: false,
            selection_dragging: None,
            toast: None,
            toast_seq: 0,
            toast_task: None,
            persist_theme,
            auto_connect,
        }
    }

    // ------------------------------------------------------------ devices

    pub(crate) fn set_theme(
        &mut self,
        theme: ThemePreference,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.theme == theme {
            return;
        }
        self.theme = theme;
        self.palette = palette(theme);
        for session in self.sessions.values_mut() {
            session.set_theme(self.palette.terminal);
        }
        crate::window_chrome::apply(window, &self.palette);
        configure_theme(cx, theme);
        if self.persist_theme {
            if let Err(error) = crate::theme::save_theme_preference(theme) {
                self.notice = Some(format!("外观已切换，但保存设置失败：{error}"));
            }
        }
        cx.refresh_windows();
        cx.notify();
    }

    fn active_remote(&self) -> Option<&Device> {
        self.store.get(&self.active_id)
    }

    fn window_title_text(&self) -> String {
        let selected = self
            .active_remote()
            .map(|device| device.title().to_owned())
            .unwrap_or_else(|| LOCAL_NAME.to_owned());
        format!(
            "FF Term v{} — {selected}",
            env!("CARGO_PKG_VERSION")
        )
    }

    pub(crate) fn open_add_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_editor(None, window, cx);
    }

    pub(crate) fn open_edit_editor(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(device) = self.store.get(id).cloned() else {
            return;
        };
        self.open_editor(Some(&device), window, cx);
    }

    fn open_editor(
        &mut self,
        device: Option<&Device>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.device_menu = None;
        let mode = match device {
            Some(device) => EditorMode::Edit(device.id.clone()),
            None => EditorMode::Add,
        };
        let editing = device.is_some();
        let mut editor = DeviceEditor::new(mode, device, window, cx);
        editor.wire_enter(cx);
        let focus_input = if editing {
            editor.name.clone()
        } else {
            editor.host.clone()
        };
        self.editor = Some(editor);
        focus_input.update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    fn close_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editor.take().is_some() {
            window.focus(&self.focus, cx);
            cx.notify();
        }
    }

    pub(crate) fn submit_editor(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = self.editor.as_ref() else {
            return;
        };
        let fields = match editor.read_fields(cx).validate() {
            Ok(fields) => fields,
            Err(message) => {
                if let Some(editor) = self.editor.as_mut() {
                    editor.error = Some(message);
                }
                cx.notify();
                return;
            }
        };
        let mode = editor.mode.clone();
        let port: u16 = fields
            .port
            .parse()
            .expect("validated port is a valid u16");
        let (id, is_new) = match &mode {
            EditorMode::Add => (next_device_id(), true),
            EditorMode::Edit(id) => (id.clone(), false),
        };
        let device = Device {
            id: id.clone(),
            name: fields.name,
            host: fields.host,
            port,
            username: fields.username,
        };
        let saved = if is_new {
            self.store.add(device)
        } else {
            self.store.update(device)
        };
        if let Err(message) = saved {
            if let Some(editor) = self.editor.as_mut() {
                editor.error = Some(message);
            }
            cx.notify();
            return;
        }

        self.editor = None;
        if is_new {
            self.active_id = id.clone();
            self.ensure_workspace(&id, cx);
        } else {
            self.close_workspace(&id);
            if self.active_id == id {
                self.ensure_workspace(&id, cx);
            }
        }
        self.focus_terminal_pending = true;
        cx.notify();
    }

    pub(crate) fn arm_delete(&mut self, cx: &mut Context<Self>) {
        if let Some(editor) = self.editor.as_mut() {
            editor.confirm_delete = true;
            editor.error = None;
            cx.notify();
        }
    }

    pub(crate) fn cancel_delete(&mut self, cx: &mut Context<Self>) {
        if let Some(editor) = self.editor.as_mut() {
            editor.confirm_delete = false;
            cx.notify();
        }
    }

    pub(crate) fn delete_editor(&mut self, cx: &mut Context<Self>) {
        let Some(EditorMode::Edit(id)) = self.editor.as_ref().map(|editor| editor.mode.clone())
        else {
            return;
        };
        if let Err(message) = self.store.remove(&id) {
            if let Some(editor) = self.editor.as_mut() {
                editor.error = Some(message);
                editor.confirm_delete = false;
            }
            cx.notify();
            return;
        }

        self.close_workspace(&id);
        self.editor = None;
        self.focus_terminal_pending = true;
        if self.active_id == id {
            self.active_id = LOCAL_ID.to_owned();
            self.ensure_workspace(LOCAL_ID, cx);
        }
        cx.notify();
    }

    pub(crate) fn select_device(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if id != LOCAL_ID && self.store.get(id).is_none() {
            return;
        }
        self.active_id = id.to_owned();
        self.scroll_remainder = 0.0;
        self.selection_dragging = None;
        self.scrollbar_drag = None;
        self.ime_preedit = None;
        self.device_menu = None;
        self.ensure_workspace(id, cx);
        window.focus(&self.focus, cx);
        cx.notify();
    }

    pub(crate) fn open_device_menu(
        &mut self,
        device_id: &str,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Only remote devices have an edit/context menu.
        if device_id == LOCAL_ID || self.store.get(device_id).is_none() {
            if self.device_menu.take().is_some() {
                cx.notify();
            }
            return;
        }
        let viewport = window.viewport_size();
        let max_x = (viewport.width.as_f32() - DEVICE_MENU_W - 8.0).max(8.0);
        let max_y = (viewport.height.as_f32() - DEVICE_MENU_H - 8.0).max(8.0);
        self.device_menu = Some(DeviceContextMenu {
            device_id: device_id.to_owned(),
            x: position.x.as_f32().clamp(8.0, max_x),
            y: position.y.as_f32().clamp(8.0, max_y),
        });
        self.selection_dragging = None;
        self.scrollbar_drag = None;
        cx.notify();
    }

    fn close_device_menu(&mut self, cx: &mut Context<Self>) {
        if self.device_menu.take().is_some() {
            cx.notify();
        }
    }

    // ------------------------------------------------------- workspaces

    fn active_tab(&self) -> Option<&TerminalTab> {
        let workspace = self.workspaces.get(&self.active_id)?;
        workspace.tabs.get(workspace.active_tab)
    }

    fn active_tab_mut(&mut self) -> Option<&mut TerminalTab> {
        let workspace = self.workspaces.get_mut(&self.active_id)?;
        workspace.tabs.get_mut(workspace.active_tab)
    }

    fn sidebar_width(&self) -> f32 {
        if self.sidebar_collapsed {
            0.0
        } else {
            SIDEBAR_W
        }
    }

    fn active_pane_id(&self) -> Option<SessionId> {
        self.active_tab().map(|tab| tab.active_pane)
    }

    fn alloc_session_id(&mut self) -> SessionId {
        self.next_session_id = self.next_session_id.wrapping_add(1).max(1);
        self.next_session_id
    }

    fn ensure_workspace(&mut self, device_id: &str, cx: &mut Context<Self>) {
        let needs_tab = self
            .workspaces
            .get(device_id)
            .is_none_or(|workspace| workspace.tabs.is_empty());
        if needs_tab {
            self.create_tab_in_workspace(device_id, cx);
        } else if let Some(workspace) = self.workspaces.get_mut(device_id) {
            if workspace.active_tab >= workspace.tabs.len() {
                workspace.active_tab = workspace.tabs.len().saturating_sub(1);
            }
        }
        if let Some(active_tab) = self.workspaces.get(device_id).map(|w| w.active_tab) {
            self.tab_scroll.scroll_to_item(active_tab);
        }
    }

    fn create_tab_in_workspace(
        &mut self,
        device_id: &str,
        cx: &mut Context<Self>,
    ) -> Option<SessionId> {
        let session_id = self.alloc_session_id();
        let workspace = self
            .workspaces
            .entry(device_id.to_owned())
            .or_insert_with(DeviceWorkspace::new);
        let number = workspace.next_terminal_number.max(1);
        workspace.next_terminal_number = number.saturating_add(1);
        let label = format!("终端 {number}");
        workspace.tabs.push(TerminalTab {
            title: label.clone(),
            root: PaneNode::pane(session_id, label),
            active_pane: session_id,
        });
        workspace.active_tab = workspace.tabs.len() - 1;
        let active_tab = workspace.active_tab;
        self.tab_scroll.scroll_to_item(active_tab);
        if self.auto_connect {
            self.spawn_session_for(session_id, device_id, cx);
        }
        Some(session_id)
    }

    fn close_workspace(&mut self, device_id: &str) {
        let Some(workspace) = self.workspaces.remove(device_id) else {
            return;
        };
        let mut session_ids = Vec::new();
        for tab in &workspace.tabs {
            tab.root.collect_sessions(&mut session_ids);
        }
        for session_id in &session_ids {
            self.session_tasks.remove(session_id);
            self.sessions.remove(session_id);
            self.pane_metrics.remove(session_id);
            self.scrollback_tops.remove(session_id);
        }
        self.selection_dragging = None;
        self.ime_preedit = None;
        self.scrollbar_drag = None;
    }

    pub(crate) fn activate_pane(&mut self, session_id: SessionId) {
        let active_tab = self.active_tab_mut();
        if let Some(tab) = active_tab {
            if tab.root.contains(session_id) {
                tab.active_pane = session_id;
            }
        }
        self.selection_dragging = None;
        self.ime_preedit = None;
    }

    fn select_tab(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(workspace) = self.workspaces.get_mut(&self.active_id) {
            if index < workspace.tabs.len() {
                workspace.active_tab = index;
                self.tab_scroll.scroll_to_item(index);
            }
        }
        self.selection_dragging = None;
        self.scrollbar_drag = None;
        self.ime_preedit = None;
        self.scroll_remainder = 0.0;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    pub(crate) fn new_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let device_id = self.active_id.clone();
        if self.create_tab_in_workspace(&device_id, cx).is_some() {
            self.selection_dragging = None;
            self.ime_preedit = None;
            window.focus(&self.focus, cx);
            cx.notify();
        }
    }

    /// Collapse the left device panel to give the terminal the full width, or
    /// bring it back. Sessions, tabs and the selected device are unaffected.
    pub(crate) fn toggle_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sidebar_collapsed = !self.sidebar_collapsed;
        self.selection_dragging = None;
        self.scrollbar_drag = None;
        self.ime_preedit = None;
        self.scroll_remainder = 0.0;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// Split the active pane into `[existing pane | new pane]`.
    pub(crate) fn split_active_right(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let device_id = self.active_id.clone();
        let Some(active_pane) = self.active_pane_id() else {
            self.new_tab(window, cx);
            return;
        };
        let pane_count = self
            .active_tab()
            .map(|tab| tab.root.pane_count())
            .unwrap_or(0);
        if pane_count >= MAX_PANES_PER_TAB {
            self.show_toast(
                format!("每个标签页最多拆成 {MAX_PANES_PER_TAB} 个窗格"),
                cx,
            );
            return;
        }

        let new_session = self.alloc_session_id();
        let new_label = {
            let workspace = self
                .workspaces
                .entry(device_id.clone())
                .or_insert_with(DeviceWorkspace::new);
            let number = workspace.next_terminal_number.max(1);
            workspace.next_terminal_number = number.saturating_add(1);
            format!("终端 {number}")
        };
        let split = if let Some(tab) = self.active_tab_mut() {
            let changed = tab
                .root
                .split_right(active_pane, new_session, new_label);
            if changed {
                tab.active_pane = new_session;
            }
            changed
        } else {
            false
        };
        if !split {
            return;
        }
        if self.auto_connect {
            self.spawn_session_for(new_session, &device_id, cx);
        }
        self.selection_dragging = None;
        self.ime_preedit = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    pub(crate) fn close_tab_at(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let device_id = self.active_id.clone();
        let closed_sessions = {
            let Some(workspace) = self.workspaces.get_mut(&device_id) else {
                return;
            };
            if index >= workspace.tabs.len() {
                return;
            }
            let active_before = workspace.active_tab;
            let tab = workspace.tabs.remove(index);
            if !workspace.tabs.is_empty() {
                if index < active_before {
                    workspace.active_tab = active_before - 1;
                } else if index == active_before {
                    workspace.active_tab = active_before.min(workspace.tabs.len() - 1);
                }
            } else {
                workspace.active_tab = 0;
            }
            let mut session_ids = Vec::new();
            tab.root.collect_sessions(&mut session_ids);
            session_ids
        };
        for session_id in &closed_sessions {
            self.session_tasks.remove(session_id);
            self.sessions.remove(session_id);
            self.pane_metrics.remove(session_id);
            self.scrollback_tops.remove(session_id);
        }
        self.selection_dragging = None;
        self.scrollbar_drag = None;
        self.ime_preedit = None;
        if let Some(active_tab) = self.workspaces.get(&device_id).map(|w| w.active_tab) {
            self.tab_scroll.scroll_to_item(active_tab);
        }
        if self
            .workspaces
            .get(&device_id)
            .is_some_and(|workspace| workspace.tabs.is_empty())
        {
            // A device is never left without a terminal: closing its last tab
            // starts a fresh one, just like opening a new tab.
            self.create_tab_in_workspace(&device_id, cx);
        }
        window.focus(&self.focus, cx);
        cx.notify();
    }

    pub(crate) fn close_pane(
        &mut self,
        session_id: SessionId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let device_id = self.active_id.clone();
        let Some(workspace) = self.workspaces.get(&device_id) else {
            return;
        };
        let Some(tab_index) = workspace
            .tabs
            .iter()
            .position(|tab| tab.root.contains(session_id))
        else {
            return;
        };
        if workspace.tabs[tab_index].root.pane_count() <= 1 {
            self.close_tab_at(tab_index, window, cx);
            return;
        }

        let (fallback, closed_was_active) = {
            let workspace = self.workspaces.get(&device_id).expect("workspace exists");
            let tab = &workspace.tabs[tab_index];
            let ids = tab.root.session_ids();
            let position = ids.iter().position(|id| *id == session_id).unwrap_or(0);
            let neighbor = if position > 0 {
                ids.get(position - 1).copied()
            } else {
                ids.get(position + 1).copied()
            };
            (neighbor, tab.active_pane == session_id)
        };
        {
            let workspace = self.workspaces.get_mut(&device_id).expect("workspace exists");
            let tab = &mut workspace.tabs[tab_index];
            if !tab.root.remove_leaf(session_id) {
                return;
            }
            if closed_was_active {
                tab.active_pane = fallback.unwrap_or_else(|| tab.root.first_session());
            }
            tab.title = tab.root.first_label().to_owned();
        }
        self.session_tasks.remove(&session_id);
        self.sessions.remove(&session_id);
        self.pane_metrics.remove(&session_id);
        self.scrollback_tops.remove(&session_id);
        if self
            .scrollbar_drag
            .is_some_and(|drag| drag.session_id == session_id)
        {
            self.scrollbar_drag = None;
        }
        self.selection_dragging = None;
        self.ime_preedit = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn device_has_running_session(&self, device_id: &str) -> bool {
        let Some(workspace) = self.workspaces.get(device_id) else {
            return false;
        };
        workspace.tabs.iter().any(|tab| {
            let mut session_ids = Vec::new();
            tab.root.collect_sessions(&mut session_ids);
            session_ids.iter().any(|session_id| {
                self.sessions
                    .get(session_id)
                    .is_some_and(|session| session.status.is_running())
            })
        })
    }

    // ------------------------------------------------------------ sessions

    fn spawn_session_for(
        &mut self,
        session_id: SessionId,
        device_id: &str,
        cx: &mut Context<Self>,
    ) {
        self.session_tasks.remove(&session_id);
        self.sessions.remove(&session_id);
        let spec = if device_id == LOCAL_ID {
            Some(LaunchSpec::from_shell(&self.local_shell))
        } else {
            self.store.get(device_id).cloned().map(LaunchSpec::Ssh)
        };
        let (rows, cols) = self
            .pane_metrics
            .get(&session_id)
            .map(|metrics| (metrics.rows, metrics.cols))
            .unwrap_or((self.term_rows, self.term_cols));
        let spawned = match spec {
            Some(spec) => TerminalSession::spawn(spec, rows, cols),
            None => Err("找不到这台设备的配置".to_owned()),
        };

        match spawned {
            Ok(mut session) => {
                session.set_theme(self.palette.terminal);
                let events = session.events();
                self.sessions.insert(session_id, session);
                let task = cx.spawn(async move |this, cx| {
                    while let Ok(event) = events.recv().await {
                        let updated = this.update(cx, |this, cx| {
                            if let Some(session) = this.sessions.get_mut(&session_id) {
                                session.apply_event(event);
                                cx.notify();
                            }
                        });
                        if updated.is_err() {
                            break;
                        }
                    }
                });
                self.session_tasks.insert(session_id, task);
            }
            Err(error) => {
                let mut session = TerminalSession::failed(rows, cols, &error);
                session.set_theme(self.palette.terminal);
                self.sessions.insert(session_id, session);
            }
        }
    }

    fn reconnect_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let device_id = self.active_id.clone();
        self.scroll_remainder = 0.0;
        self.selection_dragging = None;
        self.scrollbar_drag = None;
        match self.active_pane_id() {
            Some(session_id) => {
                if self.auto_connect {
                    self.spawn_session_for(session_id, &device_id, cx);
                }
            }
            None => self.ensure_workspace(&device_id, cx),
        }
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn clear_active(&mut self, cx: &mut Context<Self>) {
        self.scroll_remainder = 0.0;
        self.selection_dragging = None;
        self.scrollbar_drag = None;
        if let Some(session_id) = self.active_pane_id() {
            if let Some(session) = self.sessions.get_mut(&session_id) {
                session.clear();
                cx.notify();
            }
        }
    }

    fn scroll_pane_to_bottom(
        &mut self,
        session_id: SessionId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(session) = self.sessions.get_mut(&session_id) {
            let offset = session.parser.screen().scrollback() as isize;
            if session.scroll_by(-offset) {
                cx.notify();
            }
        }
        window.focus(&self.focus, cx);
    }

    // -------------------------------------------------------------- input

    pub(crate) fn copy_active_selection(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(active) = self.active_pane_id() else {
            return false;
        };
        let Some(text) = self
            .sessions
            .get(&active)
            .and_then(|session| session.selected_text())
        else {
            return false;
        };
        self.copy_to_clipboard(&text, cx);
        true
    }

    fn copy_to_clipboard(&mut self, text: &str, cx: &mut Context<Self>) {
        if text.is_empty() {
            return;
        }
        let count = text.chars().count();
        cx.write_to_clipboard(ClipboardItem::new_string(text.to_owned()));
        self.show_toast(format!("已复制 {count} 个字符"), cx);
    }

    fn show_toast(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        self.toast_seq = self.toast_seq.wrapping_add(1);
        let seq = self.toast_seq;
        self.toast = Some((seq, text.into()));
        self.toast_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1900))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.toast.as_ref().is_some_and(|(id, _)| *id == seq) {
                    this.toast = None;
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    fn paste_clipboard(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            return false;
        };
        let Some(active) = self.active_pane_id() else {
            return false;
        };
        let Some(session) = self.sessions.get_mut(&active) else {
            return false;
        };
        let bracketed = session.parser.screen().bracketed_paste();
        session.write(&paste_bytes(text.as_ref(), bracketed))
    }

    /// Send committed text from the platform text-input handler (WM_CHAR or
    /// an IME commit) to the active terminal. Control-only WM_CHAR messages
    /// (Enter, Ctrl chords, etc.) were already handled by `on_key_down`.
    fn insert_committed_text(&mut self, text: &str, cx: &mut Context<Self>) {
        if self.editor.is_some()
            || text.is_empty()
            || text.chars().all(|ch| ch.is_control())
        {
            return;
        }
        let Some(active) = self.active_pane_id() else {
            return;
        };
        let mut changed = false;
        if let Some(session) = self.sessions.get_mut(&active) {
            session.clear_selection();
            changed = session.write(text.as_bytes());
        }
        if changed {
            self.scroll_remainder = 0.0;
            cx.notify();
        }
    }

    fn on_key_down(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.device_menu.is_some() {
            let escape = event.keystroke.key == "escape";
            self.device_menu = None;
            cx.notify();
            if escape {
                return;
            }
        }
        if self.editor.is_some() {
            return;
        }
        let Some(active) = self.active_pane_id() else {
            return;
        };
        let has_selection = self
            .sessions
            .get(&active)
            .is_some_and(|session| session.has_selection());
        let keystroke = &event.keystroke;

        // Escape first drops a selection; a second Escape reaches the program.
        if has_selection && keystroke.key == "escape" {
            if let Some(session) = self.sessions.get_mut(&active) {
                session.clear_selection();
            }
            cx.notify();
            return;
        }
        // Ctrl+C copies when text is selected, otherwise it stays SIGINT.
        if has_selection
            && keystroke.key.eq_ignore_ascii_case("c")
            && keystroke.modifiers.control
            && !keystroke.modifiers.alt
            && !keystroke.modifiers.shift
        {
            self.copy_active_selection(cx);
            return;
        }

        let (app_cursor, alt_screen, page) = {
            let Some(session) = self.sessions.get(&active) else {
                return;
            };
            let screen = session.parser.screen();
            (
                screen.application_cursor(),
                screen.alternate_screen(),
                (session.rows as isize - 1).max(1),
            )
        };
        let Some(key) = map_key(
            keystroke,
            event.prefer_character_input,
            app_cursor,
            alt_screen,
        ) else {
            return;
        };

        if let TerminalKey::Input(bytes) = &key {
            if !bytes.is_empty()
                && bytes
                    .iter()
                    .all(|byte| *byte >= 0x20 && *byte != 0x7f)
            {
                // Printable text (ASCII, AltGr characters and IME commits) is
                // delivered by GPUI's platform text-input handler below.
                // Sending it here as well would type every character twice.
                return;
            }
        }

        let mut copy_requested = false;
        let mut changed = false;
        if let Some(session) = self.sessions.get_mut(&active) {
            changed = match key {
                TerminalKey::Input(bytes) => session.write(&bytes),
                TerminalKey::Paste => {
                    let bracketed = session.parser.screen().bracketed_paste();
                    match cx.read_from_clipboard().and_then(|item| item.text()) {
                        Some(text) => session.write(&paste_bytes(text.as_ref(), bracketed)),
                        None => false,
                    }
                }
                TerminalKey::Copy => {
                    copy_requested = true;
                    false
                }
                TerminalKey::PageUp => session.scroll_by(page),
                TerminalKey::PageDown => session.scroll_by(-page),
            };
        }
        if copy_requested {
            self.copy_active_selection(cx);
        } else if changed {
            cx.notify();
        }
    }

    fn cell_at(
        &self,
        session_id: SessionId,
        position: &Point<Pixels>,
    ) -> Option<CellPoint> {
        let session = self.sessions.get(&session_id)?;
        let metrics = self.pane_metrics.get(&session_id)?;
        if session.rows == 0 || session.cols == 0 {
            return None;
        }
        let x = position.x.as_f32() - self.sidebar_width() - metrics.x - TERM_PAD_X;
        let y = position.y.as_f32()
            - TAB_BAR_H
            - metrics.y
            - metrics.header_h
            - TERM_PAD_Y;
        let col = (x / self.term_cell_width.max(1.0))
            .floor()
            .clamp(0.0, (session.cols - 1) as f32) as u16;
        let row = (y / TERM_LINE_HEIGHT)
            .floor()
            .clamp(0.0, (session.rows - 1) as f32) as u16;
        Some(CellPoint::new(row, col))
    }

    fn pointer_is_on_scrollbar(&self, session_id: SessionId, position: &Point<Pixels>) -> bool {
        let Some(session) = self.sessions.get(&session_id) else {
            return false;
        };
        let Some(metrics) = self.pane_metrics.get(&session_id) else {
            return false;
        };
        let Some(top) = self.scrollback_tops.get(&session_id).copied() else {
            return false;
        };
        let offset = session.parser.screen().scrollback();
        let Some(geometry) = scrollbar_geometry(metrics, session.rows, top, offset) else {
            return false;
        };
        let x = position.x.as_f32();
        let y = position.y.as_f32();
        let sidebar_width = self.sidebar_width();
        let column_left =
            sidebar_width + metrics.x + metrics.width - SCROLLBAR_INSET - SCROLLBAR_WIDTH;
        let column_right = sidebar_width + metrics.x + metrics.width - SCROLLBAR_INSET;
        x >= column_left
            && x <= column_right
            && y >= geometry.track_y
            && y <= geometry.track_y + geometry.track_height
    }

    /// Where the focused program is actually accepting text. Most programs
    /// leave the hardware cursor at the caret, but full-screen TUIs such as pi
    /// hide it and paint a one-or-two-cell reverse-video "fake cursor" while
    /// leaving the real terminal cursor at the end of the last drawn row.
    /// Prefer that short inverse run in that case so the IME preedit and
    /// candidate window land in the input box instead of at the far right.
    pub(crate) fn ime_anchor(&self, session_id: SessionId) -> Option<(u16, u16)> {
        let screen = self.sessions.get(&session_id)?.parser.screen();
        let (rows, cols) = screen.size();
        let (cursor_row, cursor_col) = screen.cursor_position();
        if screen.alternate_screen() && cols > 0 && cursor_col + 1 >= cols {
            let mut short_inverse_runs = Vec::new();
            for row in 0..rows {
                let mut col = 0;
                while col < cols {
                    if !screen
                        .cell(row, col)
                        .is_some_and(|cell| cell.inverse())
                    {
                        col += 1;
                        continue;
                    }
                    let start = col;
                    while col < cols
                        && screen
                            .cell(row, col)
                            .is_some_and(|cell| cell.inverse())
                    {
                        col += 1;
                    }
                    if col - start <= 2 {
                        short_inverse_runs.push((row, start));
                    }
                }
            }
            if let Some(&(row, col)) = short_inverse_runs.last() {
                return Some((row, col));
            }
        }
        Some((cursor_row, cursor_col))
    }

    fn on_terminal_mouse_down(
        &mut self,
        session_id: SessionId,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pointer_is_on_scrollbar(session_id, &event.position) {
            return;
        }
        self.activate_pane(session_id);
        window.focus(&self.focus, cx);
        let Some(point) = self.cell_at(session_id, &event.position) else {
            return;
        };
        let click_count = event.click_count;
        let extend = event.modifiers.shift;

        if click_count >= 3 {
            self.selection_dragging = None;
            if let Some(session) = self.sessions.get_mut(&session_id) {
                session.select_line_at(point);
            }
            cx.notify();
        } else if click_count == 2 {
            self.selection_dragging = None;
            if let Some(session) = self.sessions.get_mut(&session_id) {
                session.select_word_at(point);
            }
            cx.notify();
        } else {
            if let Some(session) = self.sessions.get_mut(&session_id) {
                if extend {
                    session.extend_selection(point);
                } else {
                    session.start_selection(point);
                }
            }
            self.selection_dragging = Some(session_id);
            cx.notify();
        }
    }

    fn on_terminal_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.scrollbar_drag.is_some() {
            if event.dragging() {
                self.apply_scrollbar_drag(event.position.y.as_f32(), cx);
            }
            return;
        }
        let Some(session_id) = self.selection_dragging else {
            return;
        };
        if !event.dragging() {
            return;
        }
        let Some(point) = self.cell_at(session_id, &event.position) else {
            return;
        };
        if let Some(session) = self.sessions.get_mut(&session_id) {
            if session.update_selection(point) {
                cx.notify();
            }
        }
    }

    fn on_terminal_mouse_up(
        &mut self,
        event: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.scrollbar_drag.take().is_some() {
            cx.notify();
            return;
        }
        let Some(session_id) = self.selection_dragging.take() else {
            return;
        };
        let release_point = self.cell_at(session_id, &event.position);
        let collapsed = {
            let Some(session) = self.sessions.get_mut(&session_id) else {
                return;
            };
            if let Some(point) = release_point {
                session.update_selection(point);
            }
            let collapsed = session
                .selection()
                .is_none_or(|selection| selection.collapsed());
            if collapsed {
                session.clear_selection();
            }
            collapsed
        };
        let _ = collapsed;
        cx.notify();
    }

    fn apply_scrollbar_drag(&mut self, pointer_y: f32, cx: &mut Context<Self>) {
        let Some(drag) = self.scrollbar_drag else {
            return;
        };
        if drag.travel <= 0.0 || drag.top <= 0.0 {
            return;
        }
        let position = (drag.start_pos
            + (pointer_y - drag.start_y) / drag.travel * drag.top)
            .clamp(0.0, drag.top);
        let offset = (drag.top - position).round().clamp(0.0, drag.top) as usize;
        if let Some(session) = self.sessions.get_mut(&drag.session_id) {
            if session.set_scrollback_offset(offset) {
                cx.notify();
            }
        }
    }

    fn on_scrollbar_mouse_down(
        &mut self,
        session_id: SessionId,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.sessions.get(&session_id) else {
            return;
        };
        let Some(metrics) = self.pane_metrics.get(&session_id).copied() else {
            return;
        };
        let Some(top) = self.scrollback_tops.get(&session_id).copied() else {
            return;
        };
        if top == 0 {
            return;
        }
        let offset = session.parser.screen().scrollback();
        let Some(geometry) = scrollbar_geometry(&metrics, session.rows, top, offset) else {
            return;
        };
        let pointer_y = event.position.y.as_f32();
        let relative_y = (pointer_y - geometry.track_y).clamp(0.0, geometry.track_height);
        let on_thumb = relative_y >= geometry.thumb_offset
            && relative_y <= geometry.thumb_offset + geometry.thumb_height;
        let top_f = top as f32;
        let start_position = if on_thumb {
            top_f - offset.min(top) as f32
        } else {
            let fraction = if geometry.travel > 0.0 {
                ((relative_y - geometry.thumb_height / 2.0) / geometry.travel).clamp(0.0, 1.0)
            } else {
                1.0
            };
            let position = (fraction * top_f).round();
            let offset = (top_f - position).round().clamp(0.0, top_f) as usize;
            if let Some(session) = self.sessions.get_mut(&session_id) {
                session.set_scrollback_offset(offset);
            }
            position
        };
        self.scrollbar_drag = Some(ScrollbarDrag {
            session_id,
            start_y: pointer_y,
            start_pos: start_position,
            top: top_f,
            travel: geometry.travel.max(1.0),
        });
        self.selection_dragging = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn on_terminal_right_click(
        &mut self,
        session_id: SessionId,
        _event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pointer_is_on_scrollbar(session_id, &_event.position) {
            return;
        }
        self.activate_pane(session_id);
        window.focus(&self.focus, cx);
        let has_selection = self
            .sessions
            .get(&session_id)
            .is_some_and(|session| session.has_selection());
        if has_selection {
            if self.copy_active_selection(cx) {
                if let Some(session) = self.sessions.get_mut(&session_id) {
                    session.clear_selection();
                }
                cx.notify();
            }
        } else if self.paste_clipboard(cx) {
            cx.notify();
        }
    }

    fn on_scroll(
        &mut self,
        session_id: SessionId,
        event: &ScrollEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.editor.is_some() {
            return;
        }
        let lines = match &event.delta {
            ScrollDelta::Lines(point) => point.y,
            ScrollDelta::Pixels(point) => point.y.as_f32() / TERM_LINE_HEIGHT,
        };
        if lines == 0.0 || !lines.is_finite() {
            return;
        }
        if self.scroll_remainder != 0.0
            && self.scroll_remainder.signum() != lines.signum()
        {
            self.scroll_remainder = 0.0;
        }
        self.scroll_remainder += lines;
        let steps = self.scroll_remainder.trunc() as isize;
        self.scroll_remainder -= steps as f32;
        if steps == 0 {
            return;
        }
        let mouse_encoding = self.sessions.get(&session_id).and_then(|session| {
            let screen = session.parser.screen();
            (screen.mouse_protocol_mode() != MouseProtocolMode::None)
                .then(|| screen.mouse_protocol_encoding())
        });
        if let Some(encoding) = mouse_encoding {
            // Full-screen TUIs (pi, editors, pagers) own their scrolling and
            // opt into wheel events via xterm mouse reporting. Forward one
            // notch instead of scrolling our local scrollback, which does not
            // exist on the alternate screen.
            let Some(cell) = self.cell_at(session_id, &event.position) else {
                return;
            };
            let sequence = encode_wheel_mouse(
                steps > 0,
                cell.col,
                cell.row,
                event.modifiers.shift,
                event.modifiers.alt,
                event.modifiers.control,
                encoding,
            );
            if let Some(session) = self.sessions.get_mut(&session_id) {
                if session.write(&sequence) {
                    cx.notify();
                }
            }
            return;
        }
        let alternate_screen = self
            .sessions
            .get(&session_id)
            .is_some_and(|session| session.parser.screen().alternate_screen());
        if alternate_screen {
            // Alternate-scroll fallback for full-screen TUIs that do not
            // enable xterm mouse reporting. pi currently belongs here: its
            // PageUp/PageDown bindings scroll the transcript, so translate a
            // wheel notch to the corresponding page key instead of silently
            // dropping it on the alternate screen (which has no local
            // scrollback).
            let sequence: &[u8] = if steps > 0 { b"\x1b[5~" } else { b"\x1b[6~" };
            if let Some(session) = self.sessions.get_mut(&session_id) {
                if session.write(sequence) {
                    cx.notify();
                }
            }
            return;
        }
        if let Some(session) = self.sessions.get_mut(&session_id) {
            if session.scroll_by(steps) {
                cx.notify();
            }
        }
    }

    // ------------------------------------------------------------- render

    /// Runs at the top of every render: finishes deferred focus changes and
    /// recomputes the terminal grid from the real shaped width of 'M'.
    fn prepare_render(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.focus_terminal_pending && self.editor.is_none() {
            self.focus_terminal_pending = false;
            window.focus(&self.focus, cx);
        }
        let title = self.window_title_text();
        if self.window_title != title {
            self.window_title = title.clone();
            window.set_window_title(&title);
        }
        let viewport = window.viewport_size();
        let font_id =
            window
                .text_system()
                .resolve_font(&gpui_kit::font(TERM_FONT));
        let cell_width = window
            .text_system()
            .layout_width(font_id, px(TERM_FONT_SIZE), 'M')
            .as_f32()
            .max(1.0);
        self.term_cell_width = cell_width;
        let content_width = (viewport.width.as_f32() - self.sidebar_width()).max(1.0);
        let content_height = (viewport.height.as_f32() - TAB_BAR_H).max(1.0);
        self.pane_metrics.clear();
        self.pane_dividers.clear();
        self.scrollback_tops.clear();

        let Some(tab) = self.active_tab().cloned() else {
            let cols = ((content_width - 2.0 * TERM_PAD_X) / cell_width)
                .floor()
                .max(MIN_COLS as f32) as u16;
            let rows = ((content_height - 2.0 * TERM_PAD_Y) / TERM_LINE_HEIGHT)
                .floor()
                .max(MIN_ROWS as f32) as u16;
            self.term_cols = cols.min(500);
            self.term_rows = rows.min(260);
            return;
        };

        let header_h = if tab.root.is_split() {
            PANE_HEADER_H
        } else {
            0.0
        };
        let mut metrics = HashMap::new();
        let mut dividers = Vec::new();
        let mut leaves = Vec::new();
        tab.root.collect_panes(&mut leaves);
        let pane_count = leaves.len().max(1);
        // Panes in a tab always share the row equally.
        let usable = (content_width - (pane_count - 1) as f32 * SPLIT_DIVIDER_W)
            .max(pane_count as f32);
        let pane_width = usable / pane_count as f32;
        let mut scrollback_tops = HashMap::new();
        for (index, (session_id, _)) in leaves.iter().enumerate() {
            let x = index as f32 * (pane_width + SPLIT_DIVIDER_W);
            let cols = ((pane_width - 2.0 * TERM_PAD_X) / cell_width)
                .floor()
                .max(MIN_COLS as f32)
                .min(500.0) as u16;
            let rows = ((content_height - header_h - 2.0 * TERM_PAD_Y) / TERM_LINE_HEIGHT)
                .floor()
                .max(MIN_ROWS as f32)
                .min(260.0) as u16;
            metrics.insert(
                *session_id,
                PaneMetrics {
                    x,
                    y: 0.0,
                    width: pane_width,
                    height: content_height,
                    header_h,
                    cols,
                    rows,
                },
            );
            if let Some(session) = self.sessions.get_mut(session_id) {
                session.resize(rows, cols);
                scrollback_tops.insert(*session_id, session.scrollback_top());
            }
            if index + 1 < pane_count {
                dividers.push(PaneDivider {
                    x: x + pane_width,
                    y: 0.0,
                    width: SPLIT_DIVIDER_W,
                    height: content_height,
                });
            }
        }
        if let Some(active) = metrics.get(&tab.active_pane) {
            self.term_cols = active.cols;
            self.term_rows = active.rows;
        }
        self.scrollback_tops = scrollback_tops;
        self.pane_metrics = metrics;
        self.pane_dividers = dividers;
    }

    fn render_brand(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = &self.palette;
        div()
            .h(px(70.))
            .px(px(22.))
            .flex_none()
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        div()
                            .w(px(31.))
                            .h(px(31.))
                            .rounded(px(10.))
                            .bg(rgb(p.brand_logo_bg))
                            .flex()
                            .items_center()
                            .justify_center()
                            .font_family(TERM_FONT)
                            .text_size(px(12.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(p.brand_logo_fg))
                            .child(">_"),
                    )
                    .child(
                        div()
                            .text_size(px(17.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(p.ink))
                            .child("FF Term"),
                    )
                    .child(
                        div()
                            .h(px(20.))
                            .px(px(6.))
                            .rounded(px(6.))
                            .bg(rgb(p.brand_chip_bg))
                            .flex()
                            .items_center()
                            .font_family(TERM_FONT)
                            .text_size(px(10.))
                            .text_color(rgb(p.muted))
                            .child(concat!("v", env!("CARGO_PKG_VERSION"))),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(sidebar_icon_button(
                        cx,
                        "add-device-button",
                        IconName::Plus,
                        "添加 SSH 设备",
                        p,
                        |this, window, cx| this.open_add_editor(window, cx),
                    ))
                    .child(sidebar_icon_button(
                        cx,
                        "collapse-sidebar-button",
                        IconName::PanelLeftClose,
                        "折叠设备面板",
                        p,
                        |this, window, cx| this.toggle_sidebar(window, cx),
                    )),
            )
            .into_any_element()
    }

    fn render_device_row(
        &self,
        id: String,
        title: String,
        subtitle: String,
        icon: IconName,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = &self.palette;
        let selected = self.active_id == id;
        let running = self.device_has_running_session(&id);
        let remote = id != LOCAL_ID;
        let click_id = id.clone();

        let mut main = clickable(
            cx,
            SharedString::from(format!("device-{id}")),
            move |this, window, cx| this.select_device(&click_id, window, cx),
        )
        .flex_1()
        .min_w(px(0.))
        .h_full()
        .flex()
        .items_center()
        .gap(px(11.))
        .pl(px(10.))
        .pr(px(8.))
        .rounded(px(13.))
        .aria_label(format!("选择设备 {title}"))
        .child(
            div()
                .size(px(36.))
                .flex_none()
                .rounded(px(11.))
                .flex()
                .items_center()
                .justify_center()
                .bg(rgb(if selected {
                    p.icon_tile_selected_bg
                } else {
                    p.icon_tile_bg
                }))
                .text_color(rgb(if selected {
                    p.icon_tile_selected_fg
                } else {
                    p.icon_tile_fg
                }))
                .child(Icon::new(icon).size(px(17.))),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .flex_1()
                .min_w(px(0.))
                .overflow_hidden()
                .child(
                    div()
                        .text_size(px(13.5))
                        .line_height(px(20.))
                        .font_weight(if selected {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::MEDIUM
                        })
                        .text_color(rgb(if selected { p.ink } else { p.ink_soft }))
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(title.clone()),
                )
                .child(
                    div()
                        .font_family(TERM_FONT)
                        .text_size(px(10.5))
                        .line_height(px(16.))
                        .text_color(rgb(p.muted))
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(subtitle),
                ),
        )
        .when(running, |main| {
            main.child(
                div()
                    .w(px(7.))
                    .h(px(7.))
                    .flex_none()
                    .rounded_full()
                    .bg(rgb(if selected {
                        p.row_running_dot_selected
                    } else {
                        p.row_running_dot
                    })),
            )
        });
        if remote {
            let menu_id = id.clone();
            main = main.on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    this.open_device_menu(&menu_id, event.position, window, cx)
                }),
            );
        }
        if !selected {
            main = main.hover(move |style| style.bg(rgb(p.row_hover)));
        }

        let mut row = div()
            .w_full()
            .h(px(64.))
            .mb(px(4.))
            .flex()
            .flex_none()
            .items_center()
            .rounded(px(14.))
            .border(px(1.))
            .child(main);
        if selected {
            row.bg(rgb(p.card_bg))
                .border_color(rgb(p.card_edge))
                .shadow_sm()
                .into_any_element()
        } else {
            row.border_color(rgba(0x00000000)).into_any_element()
        }
    }

    fn render_device_menu(
        &self,
        menu: DeviceContextMenu,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = &self.palette;
        let Some(device) = self.store.get(&menu.device_id) else {
            return div().into_any_element();
        };
        let device_name = device.title().to_owned();
        let edit_id = menu.device_id.clone();
        div()
            .absolute()
            .left(px(0.))
            .top(px(0.))
            .w_full()
            .h_full()
            .child(
                div()
                    .id("device-menu-backdrop")
                    .occlude()
                    .absolute()
                    .left(px(0.))
                    .top(px(0.))
                    .size_full()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _event: &MouseDownEvent, _window, cx| {
                            this.close_device_menu(cx)
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|this, _event: &MouseDownEvent, _window, cx| {
                            this.close_device_menu(cx)
                        }),
                    ),
            )
            .child(
                div()
                    .id("device-menu-surface")
                    .occlude()
                    .absolute()
                    .left(px(menu.x))
                    .top(px(menu.y))
                    .w(px(DEVICE_MENU_W))
                    .p(px(5.))
                    .rounded(px(11.))
                    .bg(rgb(p.card_bg))
                    .border(px(1.))
                    .border_color(rgb(p.card_edge))
                    .shadow_sm()
                    .flex()
                    .flex_col()
                    .child(
                        clickable(
                            cx,
                            "device-menu-edit",
                            move |this, window, cx| {
                                this.open_edit_editor(&edit_id, window, cx)
                            },
                        )
                        .h(px(34.))
                        .px(px(9.))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .rounded(px(7.))
                        .text_size(px(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(p.ink))
                        .hover(move |style| style.bg(rgb(p.ghost_hover)))
                        .aria_label(format!("编辑设备 {device_name}"))
                        .child(
                            Icon::new(IconName::Pencil)
                                .size(px(13.))
                                .text_color(rgb(p.muted)),
                        )
                        .child("编辑设备"),
                    ),
            )
            .into_any_element()
    }

    fn render_empty_remotes(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = &self.palette;
        div()
            .mt(px(4.))
            .p(px(15.))
            .rounded(px(16.))
            .bg(rgb(p.empty_bg))
            .border(px(1.))
            .border_color(rgb(p.empty_border))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .size(px(34.))
                    .rounded(px(11.))
                    .bg(rgb(p.empty_icon_bg))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(rgb(p.empty_icon_fg))
                    .child(Icon::new(IconName::Globe).size(px(17.))),
            )
            .child(
                div()
                    .pt(px(2.))
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(p.ink))
                    .child("还没有远程设备"),
            )
            .child(
                div()
                    .text_size(px(11.5))
                    .line_height(px(18.))
                    .text_color(rgb(p.muted))
                    .child("添加一台 SSH 主机，连接成功后就能在这里切换。"),
            )
            .child(
                clickable(cx, "add-device-cta", |this, window, cx| {
                    this.open_add_editor(window, cx)
                })
                .mt(px(4.))
                .h(px(36.))
                .w_full()
                .flex()
                .items_center()
                .justify_center()
                .gap(px(7.))
                .rounded(px(10.))
                .bg(rgb(p.accent))
                .text_color(rgb(p.accent_fg))
                .text_size(px(12.5))
                .font_weight(FontWeight::MEDIUM)
                .hover(move |style| style.bg(rgb(p.accent_hover)))
                .child(
                    Icon::new(IconName::Plus)
                        .size(px(14.))
                        .text_color(rgb(p.accent_fg)),
                )
                .child("添加 SSH 设备"),
            )
            .into_any_element()
    }

    fn render_inline_add(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = &self.palette;
        clickable(cx, "add-device-inline", |this, window, cx| {
            this.open_add_editor(window, cx)
        })
        .mt(px(8.))
        .h(px(38.))
        .w_full()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .gap(px(7.))
        .rounded(px(12.))
        .border(px(1.))
        .border_dashed()
        .border_color(rgb(p.inline_add_border))
        .text_color(rgb(p.inline_add_fg))
        .text_size(px(12.))
        .hover(move |style| style.bg(rgb(p.row_hover)))
        .child(
            Icon::new(IconName::Plus)
                .size(px(13.))
                .text_color(rgb(p.inline_add_fg)),
        )
        .child("添加 SSH 设备")
        .into_any_element()
    }

    fn render_notice(&self, text: &str, cx: &mut Context<Self>) -> AnyElement {
        let p = &self.palette;
        div()
            .mx(px(14.))
            .mb(px(10.))
            .p(px(11.))
            .flex_none()
            .rounded(px(12.))
            .bg(rgb(p.notice_bg))
            .border(px(1.))
            .border_color(rgb(p.notice_border))
            .flex()
            .items_start()
            .gap(px(8.))
            .child(
                Icon::new(IconName::CircleAlert)
                    .mt(px(1.))
                    .size(px(14.))
                    .text_color(rgb(p.notice_icon)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .text_size(px(11.))
                    .line_height(px(17.))
                    .text_color(rgb(p.notice_fg))
                    .child(text.to_owned()),
            )
            .child(
                clickable(cx, "dismiss-notice", |this, _window, cx| {
                    this.notice = None;
                    cx.notify();
                })
                .flex_none()
                .size(px(22.))
                .rounded(px(6.))
                .flex()
                .items_center()
                .justify_center()
                .text_color(rgb(p.notice_dismiss_fg))
                .hover(move |style| style.bg(rgb(p.notice_dismiss_hover)))
                .aria_label("关闭提示")
                .child(Icon::new(IconName::X).size(px(12.))),
            )
            .into_any_element()
    }

    fn render_appearance_control(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = &self.palette;
        let mut options = div().flex().items_center().gap(px(1.));
        for (preference, icon, label, id) in [
            (ThemePreference::Day, IconName::Sun, "白天", "theme-day"),
            (ThemePreference::Night, IconName::Moon, "黑夜", "theme-night"),
        ] {
            let active = self.theme == preference;
            let foreground = if active { p.ink } else { p.muted };
            let mut option = clickable(cx, id, move |this, window, cx| {
                this.set_theme(preference, window, cx)
            })
            .h(px(27.))
            .px(px(8.))
            .rounded(px(8.))
            .border(px(1.))
            .flex()
            .items_center()
            .gap(px(5.))
            .text_size(px(11.))
            .font_weight(if active {
                FontWeight::SEMIBOLD
            } else {
                FontWeight::MEDIUM
            })
            .text_color(rgb(foreground))
            .aria_label(format!("切换到{label}模式"))
            .child(
                Icon::new(icon)
                    .size(px(12.))
                    .text_color(rgb(foreground)),
            )
            .child(label);
            option = if active {
                option
                    .bg(rgb(p.card_bg))
                    .border_color(rgb(p.card_edge))
            } else {
                option
                    .border_color(rgba(0x00000000))
                    .hover(move |style| style.bg(rgb(p.row_hover)))
            };
            options = options.child(option);
        }
        div()
            .px(px(22.))
            .pt(px(12.))
            .pb(px(10.))
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .text_size(px(11.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(p.muted))
                    .child("外观"),
            )
            .child(
                div()
                    .p(px(2.))
                    .rounded(px(11.))
                    .bg(rgb(p.brand_chip_bg))
                    .border(px(1.))
                    .border_color(rgb(p.sidebar_edge))
                    .child(options),
            )
            .into_any_element()
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = &self.palette;
        let mut list = div()
            .id("device-list")
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll()
            .px(px(14.))
            .pt(px(2.));

        list = list.child(
            div()
                .px(px(10.))
                .pb(px(7.))
                .text_size(px(11.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(p.muted))
                .child("本机"),
        );
        list = list.child(self.render_device_row(
            LOCAL_ID.to_owned(),
            LOCAL_NAME.to_owned(),
            format!("{} · 本地", self.local_shell.label),
            IconName::Monitor,
            cx,
        ));

        let count = self.store.devices.len();
        list = list.child(
            div()
                .mt(px(20.))
                .mb(px(7.))
                .px(px(10.))
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(11.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(p.muted))
                        .child("远程设备"),
                )
                .child(
                    div()
                        .min_w(px(20.))
                        .h(px(18.))
                        .px(px(5.))
                        .rounded(px(9.))
                        .bg(rgb(p.count_bg))
                        .flex()
                        .items_center()
                        .justify_center()
                        .font_family(TERM_FONT)
                        .text_size(px(10.))
                        .text_color(rgb(p.muted))
                        .child(count.to_string()),
                ),
        );

        if count == 0 {
            list = list.child(self.render_empty_remotes(cx));
        } else {
            for device in &self.store.devices {
                list = list.child(self.render_device_row(
                    device.id.clone(),
                    device.title().to_owned(),
                    device.address(),
                    IconName::Server,
                    cx,
                ));
            }
            list = list.child(self.render_inline_add(cx));
        }
        list = list.child(div().h(px(10.)).flex_none());

        let notice = self
            .notice
            .as_deref()
            .map(|text| self.render_notice(text, cx));

        div()
            .w(px(SIDEBAR_W))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .bg(rgb(p.sidebar_bg))
            .border_r(px(1.))
            .border_color(rgb(p.sidebar_edge))
            .child(self.render_brand(cx))
            .child(list)
            .when_some(notice, |sidebar, notice| sidebar.child(notice))
            .child(
                div()
                    .flex_none()
                    .border_t(px(1.))
                    .border_color(rgb(p.sidebar_edge))
                    .flex()
                    .flex_col()
                    .child(self.render_appearance_control(cx))
                    .child(
                        div()
                            .px(px(22.))
                            .pb(px(13.))
                            .pt(px(2.))
                            .flex()
                            .items_center()
                            .gap(px(9.))
                            .child(
                                Icon::new(IconName::ShieldCheck)
                                    .size(px(16.))
                                    .text_color(rgb(p.footer_icon)),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.))
                                    .text_color(rgb(p.muted))
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .font_weight(FontWeight::MEDIUM)
                .child("拖选后右键复制 · 无选区右键粘贴"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(10.5))
                                            .text_color(rgb(p.faint))
                                            .child("凭据由系统 SSH 管理，不保存在这里"),
                                    ),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn render_terminal_line(line: StyledLine, cell_width: f32) -> Div {
        let row = div()
            .w_full()
            .h(px(TERM_LINE_HEIGHT))
            .flex_none()
            .overflow_hidden();
        if line.positioned.is_empty() {
            row.child(StyledText::new(line.text).with_highlights(line.highlights))
        } else {
            // Wide glyphs fall back to a CJK font whose advance is not
            // necessarily two Latin cell widths. Anchor every glyph and every
            // coloured span to its real terminal columns; otherwise a row
            // slowly drifts left and leaves unpainted background chunks at
            // the right edge (visible as a black/grey checkerboard in TUIs
            // such as OpenCode).
            row.relative()
                .children(line.positioned.into_iter().map(move |run| {
                    div()
                        .absolute()
                        .left(px(run.col as f32 * cell_width))
                        .top(px(0.))
                        .w(px(run.width as f32 * cell_width))
                        .h(px(TERM_LINE_HEIGHT))
                        .flex_none()
                        .overflow_hidden()
                        .bg(rgb(run.background))
                        .child({
                            let len = run.text.len();
                            StyledText::new(run.text)
                                .with_highlights(vec![(0..len, run.style)])
                        })
                }))
        }
    }

    fn render_terminal_body(
        &self,
        session_id: SessionId,
        is_active: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = &self.palette;
        let session = self.sessions.get(&session_id);
        let cursor = if is_active && self.focus.is_focused(window) {
            CursorPaint::Focused
        } else {
            CursorPaint::Unfocused
        };
        let mut surface = div()
            .id(SharedString::from(format!("terminal-surface-{session_id}")))
            .when(is_active, |this| this.track_focus(&self.focus))
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .px(px(TERM_PAD_X))
            .pt(px(TERM_PAD_Y))
            .font_family(TERM_FONT)
            .text_size(px(TERM_FONT_SIZE))
            .line_height(px(TERM_LINE_HEIGHT))
            .text_color(rgb(p.terminal.fg))
            .cursor_text()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    this.on_terminal_mouse_down(session_id, event, window, cx)
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    this.on_terminal_right_click(session_id, event, window, cx)
                }),
            )
            .on_mouse_move(cx.listener(Self::on_terminal_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_terminal_mouse_up))
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(Self::on_terminal_mouse_up),
            )
            .on_key_down(cx.listener(Self::on_key_down))
            .on_scroll(cx.listener(
                move |this, event: &ScrollEvent, window, cx| {
                    this.on_scroll(session_id, event, window, cx)
                },
            ));

        if let Some(session) = session {
            let lines = styled_lines(
                session.parser.screen(),
                cursor,
                &p.terminal,
                session.selection(),
            );
            let screen = div()
                .flex()
                .flex_col()
                .flex_none()
                .whitespace_nowrap()
                .children(
                    lines
                        .into_iter()
                        .map(|line| Self::render_terminal_line(line, self.term_cell_width)),
                );
            surface = surface.child(screen);
        } else {
            surface = surface.child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(8.))
                    .font_family(UI_FONT)
                    .child(
                        Icon::new(IconName::SquareTerminal)
                            .size(px(30.))
                            .text_color(rgb(p.terminal_empty_icon)),
                    )
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(p.terminal_empty_title))
                            .child("终端还没有启动"),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(p.terminal_empty_text))
                            .child("点击「新标签页」开始一个新的会话。"),
                    ),
            );
        }

        let scrollback = session
            .map(|session| session.parser.screen().scrollback())
            .unwrap_or(0);
        let mut body = div()
            .relative()
            .flex_1()
            .min_h(px(0.))
            .bg(rgb(p.terminal.bg))
            .overflow_hidden()
            .child(surface);

        if is_active {
            // Paint-only element that registers this view as the focused
            // platform text input handler for the terminal. WM_CHAR and IME
            // commits arrive through `EntityInputHandler` below.
            let view = cx.entity();
            let focus = self.focus.clone();
            body = body.child(
                gpui_kit::canvas(
                    |_, _, _| {},
                    move |bounds, _, window, cx| {
                        window.handle_input(
                            &focus,
                            gpui_kit::ElementInputHandler::new(bounds, view.clone()),
                            cx,
                        );
                    },
                )
                .absolute()
                .size_full(),
            );
        }

        if is_active {
            if let (Some(preedit), Some(session), Some(metrics)) = (
                self.ime_preedit.as_deref(),
                session,
                self.pane_metrics.get(&session_id),
            ) {
                if !preedit.is_empty() {
                    let (row, col) = self
                        .ime_anchor(session_id)
                        .unwrap_or_else(|| session.parser.screen().cursor_position());
                    let available = (metrics.width - 2.0 * TERM_PAD_X).max(self.term_cell_width);
                    let preedit_width =
                        preedit.chars().count() as f32 * self.term_cell_width;
                    let cursor_x = TERM_PAD_X + col as f32 * self.term_cell_width;
                    let x = cursor_x
                        .min(TERM_PAD_X + (available - preedit_width).max(0.0))
                        .max(TERM_PAD_X);
                    let y = TERM_PAD_Y + row as f32 * TERM_LINE_HEIGHT;
                    body = body.child(
                        div()
                            .absolute()
                            .left(px(x))
                            .top(px(y))
                            .h(px(TERM_LINE_HEIGHT))
                            .px(px(2.))
                            .rounded(px(2.))
                            .bg(rgb(p.terminal.selection_bg))
                            .text_color(rgb(p.terminal.selection_fg))
                            .border_b(px(1.))
                            .border_color(rgb(p.accent))
                            .font_family(TERM_FONT)
                            .text_size(px(TERM_FONT_SIZE))
                            .line_height(px(TERM_LINE_HEIGHT))
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .child(preedit.to_owned()),
                    );
                }
            }
        }

        if scrollback > 0 {
            body = body.child(
                div()
                    .absolute()
                    .right(px(18.))
                    .bottom(px(16.))
                    .child(
                        clickable(
                            cx,
                            SharedString::from(format!("scroll-to-bottom-{session_id}")),
                            move |this, window, cx| {
                                this.scroll_pane_to_bottom(session_id, window, cx)
                            },
                        )
                        .h(px(30.))
                        .px(px(11.))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .rounded(px(15.))
                        .bg(rgb(p.scroll_bg))
                        .border(px(1.))
                        .border_color(rgb(p.scroll_border))
                        .text_size(px(11.5))
                        .text_color(rgb(p.scroll_fg))
                        .hover(move |style| style.bg(rgb(p.scroll_hover)))
                        .aria_label("回到终端底部")
                        .child(Icon::new(IconName::ArrowDown).size(px(13.)))
                        .child("回到底部 · 历史记录"),
                    ),
            );
        }
        if let (Some(session), Some(metrics), Some(top)) = (
            session,
            self.pane_metrics.get(&session_id),
            self.scrollback_tops.get(&session_id).copied(),
        ) {
            let offset = session.parser.screen().scrollback();
            if let Some(geometry) = scrollbar_geometry(metrics, session.rows, top, offset) {
                let dragging = self
                    .scrollbar_drag
                    .is_some_and(|drag| drag.session_id == session_id);
                let thumb_color = if dragging {
                    p.scroll_thumb_active
                } else {
                    p.scroll_thumb
                };
                body = body.child(
                    div()
                        .id(SharedString::from(format!("scrollbar-{session_id}")))
                        .absolute()
                        .right(px(SCROLLBAR_INSET))
                        .top(px(SCROLLBAR_MARGIN))
                        .bottom(px(SCROLLBAR_MARGIN))
                        .w(px(SCROLLBAR_WIDTH))
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(
                                move |this, event: &MouseDownEvent, window, cx| {
                                    this.on_scrollbar_mouse_down(
                                        session_id, event, window, cx,
                                    )
                                },
                            ),
                        )
                        .on_mouse_move(cx.listener(Self::on_terminal_mouse_move))
                        .on_mouse_up(
                            MouseButton::Left,
                            cx.listener(Self::on_terminal_mouse_up),
                        )
                        .on_mouse_up_out(
                            MouseButton::Left,
                            cx.listener(Self::on_terminal_mouse_up),
                        )
                        .aria_label("拖动查看终端历史")
                        .child(
                            div()
                                .absolute()
                                .right(px(3.))
                                .top(px(0.))
                                .bottom(px(0.))
                                .w(px(4.))
                                .rounded(px(2.))
                                .bg(rgb(p.scroll_track)),
                        )
                        .child(
                            div()
                                .absolute()
                                .right(px(1.))
                                .top(px(geometry.thumb_offset))
                                .w(px(6.))
                                .h(px(geometry.thumb_height))
                                .rounded(px(3.))
                                .bg(rgb(thumb_color)),
                        ),
                );
            }
        }
        body.into_any_element()
    }

    fn render_pane_header(
        &self,
        session_id: SessionId,
        label: &str,
        active: bool,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let status = self
            .sessions
            .get(&session_id)
            .map(|session| session.status.clone())
            .unwrap_or(SessionStatus::Exited(None));
        let dot = status_style(&status, palette).dot;
        let foreground = if active {
            palette.terminal_title
        } else {
            palette.terminal_subtle
        };
        div()
            .h(px(PANE_HEADER_H))
            .w_full()
            .flex_none()
            .flex()
            .items_center()
            .bg(rgb(if active {
                palette.card_bg
            } else {
                palette.header_bg
            }))
            .border_b(px(1.))
            .border_color(rgb(palette.header_edge))
            .child(
                clickable(
                    cx,
                    SharedString::from(format!("pane-header-{session_id}")),
                    move |this, window, cx| {
                        this.activate_pane(session_id);
                        window.focus(&this.focus, cx);
                        cx.notify();
                    },
                )
                .flex_1()
                .h_full()
                .min_w(px(0.))
                .flex()
                .items_center()
                .gap(px(7.))
                .pl(px(10.))
                .child(
                    div()
                        .w(px(3.))
                        .h(px(14.))
                        .flex_none()
                        .rounded_full()
                        .bg(if active {
                            rgb(palette.accent)
                        } else {
                            rgba(0x00000000)
                        }),
                )
                .child(div().size(px(6.)).flex_none().rounded_full().bg(rgb(dot)))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .text_size(px(11.5))
                        .font_weight(if active {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::MEDIUM
                        })
                        .text_color(rgb(foreground))
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(label.to_owned()),
                ),
            )
            .child(
                clickable(
                    cx,
                    SharedString::from(format!("close-pane-{session_id}")),
                    move |this, window, cx| this.close_pane(session_id, window, cx),
                )
                .mr(px(6.))
                .size(px(20.))
                .flex_none()
                .rounded(px(6.))
                .flex()
                .items_center()
                .justify_center()
                .text_color(rgb(palette.muted))
                .hover(move |style| style.bg(rgb(palette.ghost_hover)))
                .aria_label(format!("关闭窗格 {label}"))
                .child(Icon::new(IconName::X).size(px(12.))),
            )
            .into_any_element()
    }

    fn render_tab_content(
        &self,
        tab: &TerminalTab,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = &self.palette;
        let split = tab.root.is_split();
        let mut panes = Vec::new();
        tab.root.collect_panes(&mut panes);
        let mut container = div()
            .relative()
            .flex_1()
            .min_h(px(0.))
            .w_full()
            .bg(rgb(p.terminal.bg))
            .overflow_hidden();

        for (session_id, label) in panes {
            let Some(metrics) = self.pane_metrics.get(&session_id).copied() else {
                continue;
            };
            let active = session_id == tab.active_pane;
            let mut pane = div()
                .absolute()
                .left(px(metrics.x))
                .top(px(metrics.y))
                .w(px(metrics.width))
                .h(px(metrics.height))
                .flex()
                .flex_col()
                .overflow_hidden()
                .bg(rgb(p.terminal.bg));
            if split {
                pane = pane.child(self.render_pane_header(session_id, &label, active, p, cx));
            }
            pane = pane.child(
                div()
                    .relative()
                    .flex_1()
                    .min_h(px(0.))
                    .child(self.render_terminal_body(session_id, active, window, cx)),
            );
            container = container.child(pane);
        }

        for divider in &self.pane_dividers {
            container = container.child(
                div()
                    .absolute()
                    .left(px(divider.x))
                    .top(px(divider.y))
                    .w(px(divider.width))
                    .h(px(divider.height))
                    .bg(rgb(p.header_edge)),
            );
        }

        if let Some((_, message)) = &self.toast {
            container = container.child(
                div()
                    .absolute()
                    .left(px(0.))
                    .right(px(0.))
                    .bottom(px(14.))
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .h(px(30.))
                            .px(px(12.))
                            .rounded(px(15.))
                            .bg(rgb(p.toast_bg))
                            .border(px(1.))
                            .border_color(rgb(p.toast_border))
                            .text_color(rgb(p.toast_fg))
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                Icon::new(IconName::Check)
                                    .size(px(13.))
                                    .text_color(rgb(p.toast_fg)),
                            )
                            .child(message.clone()),
                    ),
            );
        }
        container.into_any_element()
    }

    fn render_tab_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = &self.palette;
        let workspace = self.workspaces.get(&self.active_id);
        let active_index = workspace.map(|workspace| workspace.active_tab).unwrap_or(0);
        let tabs = workspace
            .map(|workspace| workspace.tabs.clone())
            .unwrap_or_default();
        let mut strip = div()
            .id("tab-strip")
            .h_full()
            .flex()
            .items_center()
            .gap(px(6.))
            .flex_1()
            .min_w(px(0.))
            .overflow_x_scroll()
            .track_scroll(&self.tab_scroll);

        for (index, tab_info) in tabs.into_iter().enumerate() {
            let active = index == active_index;
            let status = self
                .sessions
                .get(&tab_info.active_pane)
                .map(|session| session.status.clone())
                .unwrap_or(SessionStatus::Exited(None));
            let dot = status_style(&status, p).dot;
            let title = tab_info.title.clone();
            let foreground = if active {
                p.terminal_title
            } else {
                p.terminal_subtle
            };
            let mut label = clickable(
                cx,
                SharedString::from(format!("tab-{index}")),
                move |this, window, cx| this.select_tab(index, window, cx),
            )
            .h_full()
            .flex()
            .items_center()
            .gap(px(7.))
            .px(px(9.))
            .rounded(px(8.))
            .text_color(rgb(foreground));
            if !active {
                label = label.hover(move |style| style.bg(rgb(p.ghost_hover)));
            }
            let tab = div()
                .h(px(32.))
                .flex()
                .flex_none()
                .items_center()
                .rounded(px(9.))
                .border(px(1.))
                .bg(if active {
                    rgb(p.terminal.bg)
                } else {
                    rgba(0x00000000)
                })
                .border_color(if active {
                    rgb(p.header_edge)
                } else {
                    rgba(0x00000000)
                })
                .child(
                    label
                        .child(div().size(px(6.)).flex_none().rounded_full().bg(rgb(dot)))
                        .child(
                            div()
                                .text_size(px(12.))
                                .font_weight(if active {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::MEDIUM
                                })
                                .child(title.clone()),
                        ),
                )
                .child(
                    clickable(
                        cx,
                        SharedString::from(format!("close-tab-{index}")),
                        move |this, window, cx| this.close_tab_at(index, window, cx),
                    )
                    .mr(px(4.))
                    .size(px(20.))
                    .flex_none()
                    .rounded(px(5.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(rgb(p.muted))
                    .hover(move |style| style.bg(rgb(p.ghost_hover)))
                    .aria_label(format!("关闭标签页 {title}"))
                    .child(Icon::new(IconName::X).size(px(11.))),
                );
            strip = strip.child(tab);
        }

        let actions = div()
            .h_full()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(6.))
            .pl(px(10.))
            .border_l(px(1.))
            .border_color(rgb(p.header_edge))
            .child(Self::chrome_button(
                cx,
                "new-tab-button",
                "新标签页",
                IconName::Plus,
                ChromeButtonStyle::Ghost,
                p,
                |this, window, cx| this.new_tab(window, cx),
            ))
            .child(Self::chrome_button(
                cx,
                "split-right-button",
                "向右拆分",
                IconName::PanelRightOpen,
                ChromeButtonStyle::Ghost,
                p,
                |this, window, cx| this.split_active_right(window, cx),
            ));

        let mut bar = div()
            .h(px(TAB_BAR_H))
            .w_full()
            .flex_none()
            .px(px(14.))
            .flex()
            .items_center()
            .gap(px(8.))
            .bg(rgb(p.header_bg))
            .border_b(px(1.))
            .border_color(rgb(p.header_edge));
        if self.sidebar_collapsed {
            bar = bar.child(Self::chrome_button(
                cx,
                "expand-sidebar-button",
                "设备",
                IconName::PanelLeftOpen,
                ChromeButtonStyle::Ghost,
                p,
                |this, window, cx| this.toggle_sidebar(window, cx),
            ));
        }
        bar.child(strip).child(actions).into_any_element()
    }

    fn render_main(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let p = &self.palette;
        let tab_bar = self.render_tab_bar(cx);
        let content = match self.active_tab().cloned() {
            Some(tab) => self.render_tab_content(&tab, window, cx),
            None => div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(10.))
                .child(
                    Icon::new(IconName::SquareTerminal)
                        .size(px(30.))
                        .text_color(rgb(p.terminal_empty_icon)),
                )
                .child(
                    div()
                        .text_size(px(14.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(p.terminal_empty_title))
                        .child("没有打开的标签页"),
                )
                .child(Self::chrome_button(
                    cx,
                    "empty-new-tab-button",
                    "新建标签页",
                    IconName::Plus,
                    ChromeButtonStyle::Primary,
                    p,
                    |this, window, cx| this.new_tab(window, cx),
                ))
                .into_any_element(),
        };

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .bg(rgb(p.terminal.bg))
            .child(tab_bar)
            .child(content)
            .into_any_element()
    }

    fn chrome_button(
        cx: &mut Context<Self>,
        id: &'static str,
        label: impl Into<SharedString>,
        icon: IconName,
        style: ChromeButtonStyle,
        palette: &Palette,
        handler: impl Fn(&mut AppView, &mut Window, &mut Context<AppView>) + 'static,
    ) -> Stateful<Div> {
        let (background, hover_background, foreground, border) = match style {
            ChromeButtonStyle::Ghost => (
                palette.header_bg,
                palette.ghost_hover,
                palette.ghost_fg,
                palette.ghost_border,
            ),
            ChromeButtonStyle::Primary => (
                palette.chrome_primary_bg,
                palette.chrome_primary_hover,
                palette.chrome_primary_fg,
                palette.chrome_primary_bg,
            ),
        };
        let label: SharedString = label.into();
        clickable(cx, id, handler)
            .h(px(34.))
            .px(px(11.))
            .flex()
            .flex_none()
            .items_center()
            .gap(px(7.))
            .rounded(px(9.))
            .border(px(1.))
            .border_color(rgb(border))
            .bg(rgb(background))
            .text_color(rgb(foreground))
            .text_size(px(12.))
            .font_weight(FontWeight::MEDIUM)
            .hover(move |style| style.bg(rgb(hover_background)))
            .child(Icon::new(icon).size(px(14.)).text_color(rgb(foreground)))
            .child(label)
    }

    fn editor_field(label: &'static str, input: &Entity<InputState>, palette: &Palette) -> Div {
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(palette.ink_soft))
                    .child(label),
            )
            .child(Input::new(input).with_size(UiSize::Large).w_full())
    }

    fn render_editor_overlay(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let editor = self.editor.as_ref()?;
        let p = &self.palette;
        let is_edit = matches!(editor.mode, EditorMode::Edit(_));
        let title = if is_edit { "编辑设备" } else { "添加设备" };
        let subtitle = if is_edit {
            "修改连接信息，保存后会按新配置重新建立会话。"
        } else {
            "通过系统 SSH 连接远程主机，密码和密钥不会保存在这里。"
        };

        let header = div()
            .px(px(26.))
            .pt(px(24.))
            .flex()
            .items_start()
            .justify_between()
            .gap(px(16.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .flex_1()
                    .child(
                        div()
                            .text_size(px(20.))
                            .line_height(px(28.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(p.ink))
                            .child(title),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .line_height(px(19.))
                            .text_color(rgb(p.muted))
                            .child(subtitle),
                    ),
            )
            .child(sidebar_icon_button(
                cx,
                "close-device-dialog",
                IconName::X,
                "关闭对话框",
                p,
                |this, window, cx| this.close_editor(window, cx),
            ));

        let mut form = div()
            .px(px(26.))
            .pt(px(18.))
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(Self::editor_field("名称（可选）", &editor.name, p))
            .child(Self::editor_field("主机地址", &editor.host, p))
            .child(
                div()
                    .flex()
                    .gap(px(12.))
                    .child(
                        Self::editor_field("用户名（可选）", &editor.user, p)
                            .flex_1()
                            .min_w(px(0.)),
                    )
                    .child(Self::editor_field("端口", &editor.port, p).w(px(110.))),
            );

        if let Some(error) = &editor.error {
            form = form.child(
                div()
                    .px(px(12.))
                    .py(px(9.))
                    .flex()
                    .items_start()
                    .gap(px(8.))
                    .rounded(px(10.))
                    .bg(rgb(p.error_bg))
                    .border(px(1.))
                    .border_color(rgb(p.error_border))
                    .child(
                        Icon::new(IconName::CircleAlert)
                            .mt(px(1.))
                            .size(px(14.))
                            .text_color(rgb(p.error_icon)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .text_size(px(12.))
                            .line_height(px(18.))
                            .text_color(rgb(p.error_fg))
                            .child(error.clone()),
                    ),
            );
        }

        let footer = if editor.confirm_delete {
            div()
                .px(px(26.))
                .pt(px(22.))
                .pb(px(24.))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .flex_1()
                        .child(
                            div()
                                .text_size(px(13.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(p.error_title))
                                .child("删除这台设备？"),
                        )
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(rgb(p.muted))
                                .child("只删除连接配置，不会影响远程主机。"),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .gap(px(8.))
                        .child(modal_button(
                            cx,
                            "cancel-delete-button",
                            "保留",
                            ModalButtonStyle::Secondary,
                            p,
                            |this, _window, cx| this.cancel_delete(cx),
                        ))
                        .child(modal_button(
                            cx,
                            "confirm-delete-button",
                            "删除设备",
                            ModalButtonStyle::Danger,
                            p,
                            |this, _window, cx| this.delete_editor(cx),
                        )),
                )
        } else {
            let mut footer = div()
                .px(px(26.))
                .pt(px(22.))
                .pb(px(24.))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.));
            if is_edit {
                footer = footer.child(modal_button(
                    cx,
                    "delete-device-button",
                    "删除设备",
                    ModalButtonStyle::DangerGhost,
                    p,
                    |this, _window, cx| this.arm_delete(cx),
                ));
            } else {
                footer = footer.child(div());
            }
            footer.child(
                div()
                    .flex()
                    .flex_none()
                    .gap(px(8.))
                    .child(modal_button(
                        cx,
                        "cancel-device-button",
                        "取消",
                        ModalButtonStyle::Secondary,
                        p,
                        |this, window, cx| this.close_editor(window, cx),
                    ))
                    .child(modal_button(
                        cx,
                        "save-device-button",
                        "保存并连接",
                        ModalButtonStyle::Primary,
                        p,
                        |this, _window, cx| this.submit_editor(cx),
                    )),
            )
        };

        let card = div()
            .id("device-dialog")
            .w(px(468.))
            .rounded(px(22.))
            .bg(rgb(p.modal_bg))
            .border(px(1.))
            .border_color(rgb(p.modal_border))
            .shadow_xl()
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(header)
            .child(form)
            .child(footer);

        let _ = window;
        Some(
            div()
                .id("device-dialog-overlay")
                .absolute()
                .top(px(0.))
                .left(px(0.))
                .size_full()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .bg(rgba(p.overlay))
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    if event.keystroke.key != "escape" {
                        return;
                    }
                    if let Some(editor) = this.editor.as_mut() {
                        if editor.confirm_delete {
                            editor.confirm_delete = false;
                            cx.notify();
                            cx.stop_propagation();
                            return;
                        }
                    }
                    this.close_editor(window, cx);
                    cx.stop_propagation();
                }))
                .child(card)
                .into_any_element(),
        )
    }
}

#[derive(Clone, Copy)]
enum ChromeButtonStyle {
    Ghost,
    Primary,
}

fn status_style(status: &SessionStatus, palette: &Palette) -> crate::theme::StatusStyle {
    match status {
        SessionStatus::Running => palette.status.running,
        SessionStatus::Exited(Some(0)) => palette.status.idle,
        SessionStatus::Exited(_) => palette.status.error,
        SessionStatus::Failed(_) => palette.status.error,
    }
}

impl EntityInputHandler for AppView {
    fn text_for_range(
        &mut self,
        _range: Range<usize>,
        _adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        // The terminal keeps its editable content in the child program, not
        // in a local text buffer. IME commits arrive as replacement text.
        None
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: 0..0,
            reversed: false,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        None
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.ime_preedit.take().is_some() {
            cx.notify();
        }
    }

    fn replace_text_in_range(
        &mut self,
        _range: Option<Range<usize>>,
        text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ime_preedit = None;
        self.insert_committed_text(text, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _range: Option<Range<usize>>,
        _new_text: &str,
        _new_selected_range: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Keep composition local: the pinyin/preedit text is painted as an
        // inline overlay at the terminal cursor, but is not written to the
        // PTY. The committed characters arrive through `replace_text_in_range`.
        let next = (!_new_text.is_empty()).then(|| _new_text.to_owned());
        if self.ime_preedit != next {
            self.ime_preedit = next;
            cx.notify();
        }
    }

    fn bounds_for_range(
        &mut self,
        _range_utf16: Range<usize>,
        element_bounds: gpui_kit::Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<gpui_kit::Bounds<Pixels>> {
        // Put the IME candidate window at the active terminal cursor.
        let Some(session_id) = self.active_pane_id() else {
            return Some(element_bounds);
        };
        let Some(session) = self.sessions.get(&session_id) else {
            return Some(element_bounds);
        };
        let Some(metrics) = self.pane_metrics.get(&session_id) else {
            return Some(element_bounds);
        };
        let (row, col) = self
            .ime_anchor(session_id)
            .unwrap_or_else(|| session.parser.screen().cursor_position());
        let x = self.sidebar_width()
            + metrics.x
            + TERM_PAD_X
            + col as f32 * self.term_cell_width;
        let y = TAB_BAR_H
            + metrics.y
            + metrics.header_h
            + TERM_PAD_Y
            + row as f32 * TERM_LINE_HEIGHT;
        Some(gpui_kit::Bounds::new(
            gpui_kit::Point::new(px(x), px(y)),
            gpui_kit::size(
                px(self.term_cell_width.max(2.0)),
                px(TERM_LINE_HEIGHT),
            ),
        ))
    }

    fn character_index_for_point(
        &mut self,
        _point: gpui_kit::Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

impl Render for AppView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.prepare_render(window, cx);
        let p = self.palette;
        let sidebar = self.render_sidebar(cx);
        let main = self.render_main(window, cx);
        let overlay = self.render_editor_overlay(window, cx);
        div()
            .relative()
            .size_full()
            .flex()
            .overflow_hidden()
            .bg(rgb(p.sidebar_bg))
            .font_family(UI_FONT)
            .text_color(rgb(p.ink))
            .when(!self.sidebar_collapsed, |root| root.child(sidebar))
            .child(main)
            .when_some(self.device_menu.clone(), |root, menu| {
                root.child(self.render_device_menu(menu, cx))
            })
            .when_some(overlay, |root, overlay| root.child(overlay))
    }
}

// ---------------------------------------------------------------------------
// Application startup
// ---------------------------------------------------------------------------

fn configure_theme(cx: &mut App, preference: ThemePreference) {
    let p = palette(preference);
    let theme = Theme::global_mut(cx);
    // gpui-component's light input path uses `background` as the field fill
    // and `input` as its resting border. We drive all colours explicitly from
    // the FF Term palette in both modes, instead of letting the component
    // crate derive a dark input fill from its own theme.
    theme.mode = ThemeMode::Light;
    theme.font_family = UI_FONT.into();
    theme.mono_font_family = TERM_FONT.into();
    theme.radius = px(9.);
    theme.radius_lg = px(14.);
    theme.colors.background = rgb(p.modal_bg).into();
    theme.colors.foreground = rgb(p.ink).into();
    theme.colors.input = rgb(p.input_border).into();
    theme.colors.border = rgb(p.modal_border).into();
    theme.colors.ring = rgb(p.input_ring).into();
    theme.colors.primary = rgb(p.accent).into();
    theme.colors.primary_foreground = rgb(p.accent_fg).into();
    theme.colors.caret = rgb(p.accent).into();
    theme.colors.selection = rgba(p.input_selection).into();
    theme.colors.muted_foreground = rgb(p.muted).into();
}

fn env_position() -> Option<Point<Pixels>> {
    let raw = std::env::var("FF_TERM_POS").ok()?;
    let (x, y) = raw.split_once(',')?;
    let x: f32 = x.trim().parse().ok()?;
    let y: f32 = y.trim().parse().ok()?;
    Some(point(px(x), px(y)))
}

/// Open the FF Term window and run the GPUI event loop.
pub fn run() {
    gpui_kit::application()
        .with_assets(AllAssets)
        .run(|cx: &mut App| {
            gpui_kit::init(cx);
            let theme_preference = crate::theme::load_theme_preference().unwrap_or_else(|| {
                if matches!(
                    cx.window_appearance(),
                    WindowAppearance::Dark | WindowAppearance::VibrantDark
                ) {
                    ThemePreference::Night
                } else {
                    ThemePreference::Day
                }
            });
            configure_theme(cx, theme_preference);

            let shell = local_shell();
            let (store, notice) = DeviceStore::load_or_recover(default_store_path());

            let mut width = 1240.0_f32;
            let mut height = 800.0_f32;
            let mut origin = point(px(80.), px(60.));
            if let Some(display) = cx.primary_display() {
                let bounds = display.visible_bounds();
                let display_width = bounds.size.width.as_f32();
                let display_height = bounds.size.height.as_f32();
                width = width.min(display_width - 32.0).max(1000.0);
                height = height.min(display_height - 32.0).max(620.0);
                origin = point(
                    bounds.origin.x + px(((display_width - width) / 2.0).max(0.0)),
                    bounds.origin.y + px(((display_height - height) / 2.0).max(0.0)),
                );
            }
            if let Some(position) = env_position() {
                origin = position;
            }

            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    origin,
                    size(px(width), px(height)),
                ))),
                window_min_size: Some(size(px(1000.), px(620.))),
                titlebar: Some(TitlebarOptions {
                    title: Some("FF Term".into()),
                    ..Default::default()
                }),
                focus: std::env::var_os("FF_TERM_NOFOCUS").is_none(),
                ..Default::default()
            };

            if let Err(error) = gpui_kit::open_window(options, cx, move |window, cx| {
                cx.new(|cx| {
                    AppView::new(store, notice, shell, theme_preference, window, cx)
                })
            }) {
                eprintln!("无法创建 FF Term 窗口：{error}");
            }
        });
}
