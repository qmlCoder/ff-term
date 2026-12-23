//! Pure terminal logic: ANSI cells → GPUI highlight runs, and keyboard input →
//! bytes for the PTY. Nothing in this module opens a window or spawns a
//! process, so all of it can be tested headlessly.

use std::ops::Range;

use gpui_kit::{px, rgb, FontStyle, FontWeight, HighlightStyle, Keystroke, UnderlineStyle};
use vt100::{Cell, Color, MouseProtocolEncoding, Screen};

use crate::theme::TerminalPalette;

const CUBE: [u32; 6] = [0, 95, 135, 175, 215, 255];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StyledLine {
    pub text: String,
    pub highlights: Vec<(Range<usize>, HighlightStyle)>,
    /// For rows containing wide (CJK/emoji) glyphs, each glyph and each
    /// same-coloured narrow span gets an explicitly positioned run. The
    /// renderer can then anchor every run to its terminal columns instead of
    /// trusting a fallback font's glyph advance to equal two cell widths.
    pub positioned: Vec<PositionedRun>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PositionedRun {
    pub text: String,
    pub col: u16,
    pub width: u16,
    pub background: u32,
    pub style: HighlightStyle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CursorPaint {
    Hidden,
    Focused,
    Unfocused,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CellPoint {
    pub row: u16,
    pub col: u16,
}

impl CellPoint {
    pub fn new(row: u16, col: u16) -> Self {
        Self { row, col }
    }
}

/// A linear text selection in visible-screen cell coordinates. `anchor` is
/// where the drag started and `head` follows the pointer; either may come
/// first in reading order. Coordinates include the current scrollback offset,
/// so scrolling, new output or a resize clears the selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection {
    pub anchor: CellPoint,
    pub head: CellPoint,
}

impl Selection {
    pub fn new(anchor: CellPoint, head: CellPoint) -> Self {
        Self { anchor, head }
    }

    pub fn collapsed(self) -> bool {
        self.anchor == self.head
    }

    pub fn ordered(self) -> (CellPoint, CellPoint) {
        let anchor = (self.anchor.row, self.anchor.col);
        let head = (self.head.row, self.head.col);
        if anchor <= head {
            (self.anchor, self.head)
        } else {
            (self.head, self.anchor)
        }
    }
}

pub fn selection_contains(selection: Selection, row: u16, col: u16) -> bool {
    let (start, end) = selection.ordered();
    if row < start.row || row > end.row {
        return false;
    }
    if start.row == end.row {
        col >= start.col && col <= end.col
    } else if row == start.row {
        col >= start.col
    } else if row == end.row {
        col <= end.col
    } else {
        true
    }
}

/// Convert the visible vt100 grid (which already includes any scrollback
/// offset) into one styled text line per row. Adjacent cells with the same
/// paint are merged into one highlight range to keep shaping cheap.
pub fn styled_lines(
    screen: &Screen,
    cursor: CursorPaint,
    palette: &TerminalPalette,
    selection: Option<Selection>,
) -> Vec<StyledLine> {
    let (rows, cols) = screen.size();
    let (cursor_row, cursor_col) = screen.cursor_position();
    let show_cursor = cursor != CursorPaint::Hidden
        && screen.scrollback() == 0
        && !screen.hide_cursor()
        && cursor_row < rows
        && cursor_col < cols;

    // A wide character owns both columns, but only its first cell carries the
    // glyph. Put the cursor on that cell when it sits on the right half.
    let mut painted_cursor_col = cursor_col;
    if show_cursor && cursor_col > 0 {
        if let Some(cell) = screen.cell(cursor_row, cursor_col) {
            if cell.is_wide_continuation() {
                painted_cursor_col = cursor_col - 1;
            }
        }
    }

    let mut lines = Vec::with_capacity(rows as usize);
    for row in 0..rows {
        let mut text = String::new();
        let mut highlights = Vec::new();
        let mut run: Option<(usize, CellPaint)> = None;
        let mut positioned = Vec::new();
        let mut narrow: Option<(u16, u16, String, CellPaint)> = None;
        let mut has_wide = false;

        for col in 0..cols {
            let Some(cell) = screen.cell(row, col) else {
                continue;
            };
            let is_cursor = show_cursor && row == cursor_row && col == painted_cursor_col;
            // The second column of a wide glyph must not emit another cell.
            // Every other empty cell still occupies one column, so draw it as
            // a space; that keeps ANSI backgrounds and the cursor block intact.
            if cell.is_wide_continuation() {
                continue;
            }
            let selected =
                selection.is_some_and(|selection| selection_contains(selection, row, col));
            let paint = cell_paint(
                cell,
                is_cursor,
                cursor == CursorPaint::Focused,
                selected,
                palette,
            );
            let contents = cell.contents();
            let contents = if contents.is_empty() { " " } else { contents };

            if cell.is_wide() {
                has_wide = true;
                if let Some((start_col, width, run_text, run_paint)) = narrow.take() {
                    positioned.push(PositionedRun {
                        text: run_text,
                        col: start_col,
                        width,
                        background: run_paint.bg,
                        style: run_paint.to_highlight(),
                    });
                }
                let width = if col + 1 < cols
                    && screen
                        .cell(row, col + 1)
                        .is_some_and(|next| next.is_wide_continuation())
                {
                    2
                } else {
                    1
                };
                positioned.push(PositionedRun {
                    text: contents.to_owned(),
                    col,
                    width,
                    background: paint.bg,
                    style: paint.to_highlight(),
                });
            } else if let Some((start_col, width, run_text, run_paint)) = narrow.as_mut() {
                if *run_paint == paint && *start_col + *width == col {
                    run_text.push_str(contents);
                    *width += 1;
                } else {
                    let (start_col, width, run_text, run_paint) =
                        narrow.take().expect("narrow run exists");
                    positioned.push(PositionedRun {
                        text: run_text,
                        col: start_col,
                        width,
                        background: run_paint.bg,
                        style: run_paint.to_highlight(),
                    });
                    narrow = Some((col, 1, contents.to_owned(), paint));
                }
            } else {
                narrow = Some((col, 1, contents.to_owned(), paint));
            }

            let start = text.len();
            text.push_str(contents);
            let end = text.len();

            match run {
                Some((_, active)) if active == paint => {}
                Some((run_start, active)) => {
                    highlights.push((run_start..start, active.to_highlight()));
                    run = Some((start, paint));
                }
                None => run = Some((start, paint)),
            }
            debug_assert!(end > start);
        }

        if let Some((run_start, active)) = run {
            highlights.push((run_start..text.len(), active.to_highlight()));
        }
        if let Some((start_col, width, run_text, run_paint)) = narrow.take() {
            positioned.push(PositionedRun {
                text: run_text,
                col: start_col,
                width,
                background: run_paint.bg,
                style: run_paint.to_highlight(),
            });
        }
        if text.is_empty() {
            // Preserve row height and make a cursor on a blank row visible.
            let is_cursor = show_cursor && row == cursor_row && painted_cursor_col == 0;
            let selected =
                selection.is_some_and(|selection| selection_contains(selection, row, 0));
            let paint = cell_paint_on_blank(
                is_cursor,
                cursor == CursorPaint::Focused,
                selected,
                palette,
            );
            text.push(' ');
            highlights.push((0..1, paint.to_highlight()));
        }
        lines.push(StyledLine {
            text,
            highlights,
            positioned: if has_wide { positioned } else { Vec::new() },
        });
    }
    lines
}

fn resolve_color(color: Color, default: u32, brighten: bool, palette: &TerminalPalette) -> u32 {
    match color {
        Color::Default => default,
        Color::Idx(index) => {
            let index = if brighten && index < 8 {
                index + 8
            } else {
                index
            };
            indexed_color(palette, index)
        }
        Color::Rgb(r, g, b) => ((r as u32) << 16) | ((g as u32) << 8) | b as u32,
    }
}

pub fn indexed_color(palette: &TerminalPalette, index: u8) -> u32 {
    match index {
        0..=15 => palette.ansi[index as usize],
        16..=231 => {
            let index = (index - 16) as usize;
            let r = CUBE[index / 36];
            let g = CUBE[(index / 6) % 6];
            let b = CUBE[index % 6];
            (r << 16) | (g << 8) | b
        }
        _ => {
            let level = 8 + (index as u32 - 232) * 10;
            (level << 16) | (level << 8) | level
        }
    }
}

fn mix(from: u32, to: u32, amount: f32) -> u32 {
    let channel = |shift: u32| {
        let a = ((from >> shift) & 0xff) as f32;
        let b = ((to >> shift) & 0xff) as f32;
        ((a * amount + b * (1.0 - amount)).round() as u32).min(255) << shift
    };
    channel(16) | channel(8) | channel(0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CellPaint {
    fg: u32,
    bg: u32,
    bold: bool,
    italic: bool,
    underline: bool,
}

impl CellPaint {
    fn to_highlight(self) -> HighlightStyle {
        let color = rgb(self.fg).into();
        HighlightStyle {
            color: Some(color),
            font_weight: self.bold.then_some(FontWeight::BOLD),
            font_style: self.italic.then_some(FontStyle::Italic),
            background_color: Some(rgb(self.bg).into()),
            underline: self.underline.then(|| UnderlineStyle {
                thickness: px(1.),
                color: Some(color),
                wavy: false,
            }),
            strikethrough: None,
            fade_out: None,
        }
    }
}

fn cell_paint(
    cell: &Cell,
    cursor: bool,
    focused: bool,
    selected: bool,
    palette: &TerminalPalette,
) -> CellPaint {
    let mut fg = resolve_color(cell.fgcolor(), palette.fg, cell.bold(), palette);
    let mut bg = resolve_color(cell.bgcolor(), palette.bg, false, palette);
    if cell.dim() {
        fg = mix(fg, bg, 0.62);
    }
    if cell.inverse() {
        std::mem::swap(&mut fg, &mut bg);
    }
    if selected {
        fg = palette.selection_fg;
        bg = palette.selection_bg;
    }
    if cursor {
        fg = palette.bg;
        bg = if focused {
            palette.cursor_focused
        } else {
            palette.cursor_unfocused
        };
    }
    CellPaint {
        fg,
        bg,
        bold: cell.bold(),
        italic: cell.italic(),
        underline: cell.underline(),
    }
}

fn cell_paint_on_blank(
    cursor: bool,
    focused: bool,
    selected: bool,
    palette: &TerminalPalette,
) -> CellPaint {
    let (mut fg, mut bg) = if selected {
        (palette.selection_fg, palette.selection_bg)
    } else {
        (palette.fg, palette.bg)
    };
    if cursor {
        fg = palette.bg;
        bg = if focused {
            palette.cursor_focused
        } else {
            palette.cursor_unfocused
        };
    }
    CellPaint {
        fg,
        bg,
        bold: false,
        italic: false,
        underline: false,
    }
}

/// Extract selected text in reading order. Trailing padding on each line is
/// dropped (terminals pad every row to the grid width), while indentation on
/// the left is preserved. Wide-character continuation cells are skipped so a
/// CJK glyph is copied exactly once.
pub fn selected_text(screen: &Screen, selection: Selection) -> String {
    let (rows, cols) = screen.size();
    if rows == 0 || cols == 0 {
        return String::new();
    }
    let (start, end) = selection.ordered();
    if start.row >= rows {
        return String::new();
    }
    let last_row = end.row.min(rows - 1);
    let mut lines = Vec::new();
    for row in start.row..=last_row {
        let mut first = if row == start.row { start.col } else { 0 };
        // Starting on the right half of a wide glyph still copies the glyph
        // once, from the cell that owns it.
        if row == start.row && first > 0 {
            if screen
                .cell(row, first)
                .is_some_and(|cell| cell.is_wide_continuation())
            {
                first -= 1;
            }
        }
        let last = if row == end.row {
            end.col.min(cols - 1)
        } else {
            cols - 1
        };
        let mut line = String::new();
        if first <= last {
            for col in first..=last {
                let Some(cell) = screen.cell(row, col) else {
                    continue;
                };
                if cell.is_wide_continuation() {
                    continue;
                }
                let contents = cell.contents();
                line.push_str(if contents.is_empty() { " " } else { contents });
            }
        }
        while line.ends_with(' ') {
            line.pop();
        }
        lines.push(line);
    }
    let mut text = lines.join("\n");
    while text.ends_with('\n') {
        text.pop();
    }
    text
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric()
        || matches!(
            ch,
            '_' | '-' | '.' | '/' | '\\' | ':' | '@' | '~' | '$' | '+' | '%' | '=' | '?' | '&' | '#'
        )
}

/// Double-click target: the contiguous word/path around a cell. A click on
/// whitespace or punctuation selects just that cell.
pub fn word_selection(screen: &Screen, point: CellPoint) -> Option<Selection> {
    let (rows, cols) = screen.size();
    if rows == 0 || cols == 0 || point.row >= rows {
        return None;
    }
    let col = point.col.min(cols - 1);
    let mut logical = Vec::new();
    for candidate in 0..cols {
        let cell = screen.cell(point.row, candidate)?;
        if cell.is_wide_continuation() {
            continue;
        }
        let end = if cell.is_wide() {
            candidate.saturating_add(1).min(cols - 1)
        } else {
            candidate
        };
        let is_word = cell.contents().chars().next().is_some_and(is_word_char);
        logical.push((candidate, end, is_word));
    }
    let index = logical
        .iter()
        .position(|(start, end, _)| col >= *start && col <= *end)?;
    if !logical[index].2 {
        return Some(Selection::new(
            CellPoint::new(point.row, logical[index].0),
            CellPoint::new(point.row, logical[index].1),
        ));
    }
    let mut left = index;
    while left > 0 && logical[left - 1].2 {
        left -= 1;
    }
    let mut right = index;
    while right + 1 < logical.len() && logical[right + 1].2 {
        right += 1;
    }
    Some(Selection::new(
        CellPoint::new(point.row, logical[left].0),
        CellPoint::new(point.row, logical[right].1),
    ))
}

/// Triple-click target: the whole visible row.
pub fn line_selection(screen: &Screen, row: u16) -> Option<Selection> {
    let (rows, cols) = screen.size();
    if row >= rows || cols == 0 {
        return None;
    }
    Some(Selection::new(
        CellPoint::new(row, 0),
        CellPoint::new(row, cols - 1),
    ))
}

// ---------------------------------------------------------------------------
// Keyboard → PTY bytes
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TerminalKey {
    /// Bytes to send to the process.
    Input(Vec<u8>),
    /// Read the text clipboard and send it (the app has access to cx).
    Paste,
    /// Copy the current terminal selection (no-op without a selection).
    Copy,
    /// Move through this terminal's local scrollback.
    PageUp,
    PageDown,
}

/// Translate a GPUI keystroke into terminal input.
///
/// Modifier-encoded cursor keys follow xterm's `1;{m}` convention (m =
/// 1 + Shift + 2·Alt + 4·Ctrl). In the normal screen PageUp/PageDown are kept
/// for local scrollback; full-screen programs on the alternate screen receive
/// the usual `ESC [ 5 ~` / `ESC [ 6 ~` sequences.
pub fn map_key(
    keystroke: &Keystroke,
    prefer_character_input: bool,
    app_cursor: bool,
    alt_screen: bool,
) -> Option<TerminalKey> {
    let key = keystroke.key.as_str();
    let modifiers = &keystroke.modifiers;
    let modifier_param = 1
        + u8::from(modifiers.shift)
        + 2 * u8::from(modifiers.alt)
        + 4 * u8::from(modifiers.control);
    let input = |bytes: &[u8]| Some(TerminalKey::Input(bytes.to_vec()));
    let text = |value: String| Some(TerminalKey::Input(value.into_bytes()));

    // Clipboard shortcuts. Both Ctrl+Shift+V (traditional terminal) and
    // Ctrl+V are accepted; the macOS Command key behaves the same way.
    // Ctrl+C alone is left as the interrupt character; the app only turns it
    // into Copy when a selection is active.
    let clipboard_modifier = modifiers.control || modifiers.platform;
    if key.eq_ignore_ascii_case("v") && clipboard_modifier && !modifiers.alt {
        return Some(TerminalKey::Paste);
    }
    if (key.eq_ignore_ascii_case("c")
        && clipboard_modifier
        && modifiers.shift
        && !modifiers.alt)
        || (key.eq_ignore_ascii_case("c")
            && modifiers.platform
            && !modifiers.control
            && !modifiers.alt)
        || (key == "insert" && modifiers.control && !modifiers.alt)
    {
        return Some(TerminalKey::Copy);
    }
    if key == "insert" && modifiers.shift && !modifiers.control && !modifiers.alt {
        return Some(TerminalKey::Paste);
    }

    if modifiers.platform && !cfg!(target_os = "macos") {
        // Leave Win-key shortcuts to the windowing system.
        return None;
    }

    match key {
        "enter" | "return" => return input(b"\r"),
        "tab" if modifiers.shift => return input(b"\x1b[Z"),
        "tab" => return input(b"\t"),
        "backtab" => return input(b"\x1b[Z"),
        "escape" => return input(b"\x1b"),
        "backspace" => {
            return if modifiers.alt {
                input(b"\x1b\x7f")
            } else if modifiers.control {
                input(b"\x17")
            } else {
                input(b"\x7f")
            };
        }
        "pageup" | "pagedown" if !alt_screen => {
            return Some(if key == "pageup" {
                TerminalKey::PageUp
            } else {
                TerminalKey::PageDown
            });
        }
        _ => {}
    }

    if let Some(final_byte) = match key {
        "up" => Some('A'),
        "down" => Some('B'),
        "right" => Some('C'),
        "left" => Some('D'),
        "home" => Some('H'),
        "end" => Some('F'),
        _ => None,
    } {
        if modifier_param == 1 {
            let prefix = if app_cursor { 'O' } else { '[' };
            return text(format!("\x1b{prefix}{final_byte}"));
        }
        return text(format!("\x1b[1;{modifier_param}{final_byte}"));
    }

    if let Some(code) = match key {
        "insert" => Some(2),
        "delete" => Some(3),
        "pageup" => Some(5),
        "pagedown" => Some(6),
        _ => None,
    } {
        return if modifier_param == 1 {
            text(format!("\x1b[{code}~"))
        } else {
            text(format!("\x1b[{code};{modifier_param}~"))
        };
    }

    if let Some(function) = key.strip_prefix('f').and_then(|digits| digits.parse::<u8>().ok()) {
        let sequence = match function {
            1..=4 => {
                let final_byte = char::from(b'P' + function - 1);
                if modifier_param == 1 {
                    format!("\x1bO{final_byte}")
                } else {
                    format!("\x1b[1;{modifier_param}{final_byte}")
                }
            }
            5..=12 => {
                let code = match function {
                    5 => 15,
                    6 => 17,
                    7 => 18,
                    8 => 19,
                    9 => 20,
                    10 => 21,
                    11 => 23,
                    12 => 24,
                    _ => unreachable!(),
                };
                if modifier_param == 1 {
                    format!("\x1b[{code}~")
                } else {
                    format!("\x1b[{code};{modifier_param}~")
                }
            }
            _ => return None,
        };
        return text(sequence);
    }

    // AltGr arrives as Ctrl+Alt with `prefer_character_input`: it is text, not
    // a control chord. A plain Alt chord is a menu shortcut on Windows and is
    // deliberately not forwarded as ESC-prefixed text.
    if prefer_character_input && modifiers.alt && modifiers.control {
        return typed_text(keystroke, true);
    }
    if modifiers.alt {
        return None;
    }
    if modifiers.control {
        if key == "space" || key == "@" {
            return input(b"\0");
        }
        let letter = key
            .chars()
            .next()
            .filter(char::is_ascii)
            .map(|c| c.to_ascii_uppercase());
        if let Some(letter) = letter {
            let byte = letter as u8;
            if (b'@'..=b'_').contains(&byte) {
                return input(&[byte & 0x1f]);
            }
        }
        return None;
    }

    typed_text(keystroke, false)
}

fn typed_text(keystroke: &Keystroke, prefer_layout_key: bool) -> Option<TerminalKey> {
    if let Some(chars) = keystroke.key_char.as_deref().filter(|chars| !chars.is_empty()) {
        return Some(TerminalKey::Input(chars.as_bytes().to_vec()));
    }
    let unmodified = !keystroke.modifiers.shift
        && !keystroke.modifiers.control
        && !keystroke.modifiers.alt
        && !keystroke.modifiers.platform;
    if unmodified || prefer_layout_key {
        if let Some(ch) = keystroke
            .key
            .chars()
            .next()
            .filter(|_| keystroke.key.chars().count() == 1)
        {
            return Some(TerminalKey::Input(ch.to_string().into_bytes()));
        }
    }
    None
}

/// Encode one mouse-wheel notch as xterm mouse input for applications that
/// enabled mouse reporting (for example full-screen TUIs such as pi).
/// `col` and `row` are zero-based terminal cells. Wheel buttons are 64 (up)
/// and 65 (down); SGR encoding is the common `CSI < button ; col ; row M`
/// form, while the legacy encodings add 32 and cap coordinates at one byte.
pub fn encode_wheel_mouse(
    up: bool,
    col: u16,
    row: u16,
    shift: bool,
    alt: bool,
    control: bool,
    encoding: MouseProtocolEncoding,
) -> Vec<u8> {
    let button = u16::from(!up)
        + 64
        + 4 * u16::from(shift)
        + 8 * u16::from(alt)
        + 16 * u16::from(control);
    let x = u32::from(col) + 1;
    let y = u32::from(row) + 1;
    match encoding {
        MouseProtocolEncoding::Sgr => format!("\x1b[<{button};{x};{y}M").into_bytes(),
        MouseProtocolEncoding::Default => vec![
            0x1b,
            b'[',
            b'M',
            (button + 32).min(255) as u8,
            (x + 32).min(255) as u8,
            (y + 32).min(255) as u8,
        ],
        MouseProtocolEncoding::Utf8 => {
            let mut bytes = vec![0x1b, b'[', b'M', (button + 32) as u8];
            let mut push = |value: u32| {
                if let Some(ch) = char::from_u32(value + 32) {
                    let mut buffer = [0u8; 4];
                    bytes.extend_from_slice(ch.encode_utf8(&mut buffer).as_bytes());
                }
            };
            push(x);
            push(y);
            bytes
        }
    }
}

/// Normalise clipboard line endings to what a terminal expects and, when the
/// application enabled bracketed paste, hide the end marker inside the payload
/// so pasted text cannot terminate the paste early.
pub fn paste_bytes(text: &str, bracketed: bool) -> Vec<u8> {
    let normalised = text
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\n', "\r")
        .replace('\0', "");
    if bracketed {
        let payload = normalised.replace("\x1b[201~", "");
        let mut bytes = Vec::with_capacity(payload.len() + 12);
        bytes.extend_from_slice(b"\x1b[200~");
        bytes.extend_from_slice(payload.as_bytes());
        bytes.extend_from_slice(b"\x1b[201~");
        bytes
    } else {
        normalised.into_bytes()
    }
}

/// Answers the handful of terminal queries that interactive programs and
/// ConPTY wait on before drawing their first frame. In particular ConPTY emits
/// `ESC [ 6 n` (report cursor position) right after startup and after a resize;
/// a terminal that never replies stalls with a blank screen.
#[derive(Default)]
pub struct QueryResponder {
    /// An incomplete CSI/OSC sequence carried over to the next read.
    pending: Vec<u8>,
}

impl QueryResponder {
    pub fn feed(
        &mut self,
        bytes: &[u8],
        screen: &Screen,
        palette: &TerminalPalette,
    ) -> Vec<u8> {
        let mut data = std::mem::take(&mut self.pending);
        data.extend_from_slice(bytes);
        let mut replies = Vec::new();
        let (rows, cols) = screen.size();
        let (cursor_row, cursor_col) = screen.cursor_position();
        let mut index = 0;

        while index < data.len() {
            if data[index] != 0x1b {
                index += 1;
                continue;
            }
            if index + 1 >= data.len() {
                break;
            }
            match data[index + 1] {
                b'[' => {
                    let mut end = index + 2;
                    while end < data.len() && !(0x40..=0x7e).contains(&data[end]) {
                        end += 1;
                    }
                    if end >= data.len() {
                        break;
                    }
                    let sequence = &data[index..=end];
                    match sequence {
                        b"\x1b[6n" => replies.extend_from_slice(
                            format!("\x1b[{};{}R", cursor_row + 1, cursor_col + 1).as_bytes(),
                        ),
                        b"\x1b[5n" => replies.extend_from_slice(b"\x1b[0n"),
                        b"\x1b[c" | b"\x1b[0c" => replies.extend_from_slice(b"\x1b[?1;2c"),
                        b"\x1b[>c" | b"\x1b[>0c" => replies.extend_from_slice(b"\x1b[>0;10;1c"),
                        b"\x1b[18t" => replies.extend_from_slice(
                            format!("\x1b[8;{rows};{cols}t").as_bytes(),
                        ),
                        _ => {}
                    }
                    index = end + 1;
                }
                b']' => {
                    let mut end = index + 2;
                    let mut terminator = None;
                    while end < data.len() {
                        if data[end] == 0x07 {
                            terminator = Some((end, end + 1));
                            break;
                        }
                        if data[end] == 0x1b
                            && end + 1 < data.len()
                            && data[end + 1] == b'\\'
                        {
                            terminator = Some((end, end + 2));
                            break;
                        }
                        end += 1;
                    }
                    let Some((payload_end, next)) = terminator else {
                        break;
                    };
                    let payload = &data[index + 2..payload_end];
                    let query = match payload {
                        b"10;?" => Some((10, palette.fg)),
                        b"11;?" => Some((11, palette.bg)),
                        b"12;?" => Some((12, palette.cursor_focused)),
                        _ => None,
                    };
                    if let Some((kind, color)) = query {
                        let red = (color >> 16) & 0xff;
                        let green = (color >> 8) & 0xff;
                        let blue = color & 0xff;
                        replies.extend_from_slice(
                            format!(
                                "\x1b]{kind};rgb:{red:02x}{red:02x}/{green:02x}{green:02x}/{blue:02x}{blue:02x}\x1b\\"
                            )
                            .as_bytes(),
                        );
                    }
                    index = next;
                }
                _ => index += 2,
            }
        }

        if index < data.len() {
            self.pending = data[index..].to_vec();
            // A malformed, never-terminated OSC must not grow without bound.
            if self.pending.len() > 8192 {
                let drop_count = self.pending.len() - 2048;
                self.pending.drain(..drop_count);
            }
        }
        replies
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{palette, ThemePreference};

    fn key(text: &'static str) -> Keystroke {
        Keystroke::parse(text).unwrap()
    }

    fn input(bytes: &[u8]) -> Option<TerminalKey> {
        Some(TerminalKey::Input(bytes.to_vec()))
    }

    fn pal() -> TerminalPalette {
        palette(ThemePreference::Day).terminal
    }

    #[test]
    fn styled_lines_split_ansi_colours_and_cursor() {
        let palette = pal();
        let mut parser = vt100::Parser::new(3, 20, 10);
        parser.process(b"\x1b[31mred\x1b[0m plain");
        let lines = styled_lines(parser.screen(), CursorPaint::Focused, &palette, None);
        assert_eq!(lines.len(), 3);

        let line = &lines[0];
        let red = line
            .highlights
            .iter()
            .find(|(range, _)| &line.text[range.clone()] == "red")
            .expect("red run exists");
        assert_eq!(red.1.color, Some(rgb(palette.ansi[1]).into()));

        // The cursor sits after "plain" and paints the following cell.
        let cursor_col = parser.screen().cursor_position().1 as usize;
        let cursor_range = line
            .highlights
            .iter()
            .find(|(range, style)| {
                style.background_color == Some(rgb(palette.cursor_focused).into())
                    && range.start >= "red plain".len()
            })
            .expect("cursor cell has the cursor colour");
        assert!(cursor_range.0.start >= "red plain".len());
        assert!(cursor_col >= "red plain".len());
    }

    #[test]
    fn inverse_hidden_cursor_and_bright_colours_are_honoured() {
        let palette = pal();
        let mut parser = vt100::Parser::new(2, 20, 0);
        parser.process(b"\x1b[7;1;31mX\x1b[0m\x1b[?25l");
        let lines = styled_lines(parser.screen(), CursorPaint::Focused, &palette, None);
        let line = &lines[0];
        let (range, style) = line
            .highlights
            .iter()
            .find(|(range, _)| &line.text[range.clone()] == "X")
            .unwrap();
        assert_eq!(range.start, 0);
        let red = palette.ansi[9];
        assert_eq!(style.color, Some(rgb(palette.bg).into()));
        assert_eq!(style.background_color, Some(rgb(red).into()));
        assert_eq!(style.font_weight, Some(FontWeight::BOLD));
        assert!(line
            .highlights
            .iter()
            .all(|(_, style)| style.background_color != Some(rgb(palette.cursor_focused).into())));
    }

    #[test]
    fn indexed_palette_matches_xterm_cube_and_grayscale() {
        let palette = pal();
        assert_eq!(indexed_color(&palette, 16), 0x000000);
        assert_eq!(indexed_color(&palette, 196), 0xff0000);
        assert_eq!(indexed_color(&palette, 231), 0xffffff);
        assert_eq!(indexed_color(&palette, 232), 0x080808);
        assert_eq!(indexed_color(&palette, 255), 0xeeeeee);
        assert_eq!(indexed_color(&palette, 2), palette.ansi[2]);
    }

    #[test]
    fn special_keys_and_cursor_modes_map_to_standard_sequences() {
        assert_eq!(map_key(&key("up"), false, false, false), input(b"\x1b[A"));
        assert_eq!(map_key(&key("up"), false, true, false), input(b"\x1bOA"));
        assert_eq!(map_key(&key("down"), false, false, false), input(b"\x1b[B"));
        assert_eq!(map_key(&key("shift-tab"), false, false, false), input(b"\x1b[Z"));
        assert_eq!(map_key(&key("enter"), false, false, false), input(b"\r"));
        assert_eq!(map_key(&key("backspace"), false, false, false), input(b"\x7f"));
        assert_eq!(map_key(&key("delete"), false, false, false), input(b"\x1b[3~"));
        assert_eq!(map_key(&key("f1"), false, false, false), input(b"\x1bOP"));
        assert_eq!(map_key(&key("f5"), false, false, false), input(b"\x1b[15~"));
        assert_eq!(map_key(&key("ctrl-up"), false, false, false), input(b"\x1b[1;5A"));
        assert_eq!(map_key(&key("shift-up"), false, false, false), input(b"\x1b[1;2A"));
    }

    #[test]
    fn control_chords_text_and_paste_shortcuts() {
        assert_eq!(map_key(&key("ctrl-c"), false, false, false), input(b"\x03"));
        assert_eq!(map_key(&key("ctrl-d"), false, false, false), input(b"\x04"));
        assert_eq!(map_key(&key("ctrl-space"), false, false, false), input(b"\0"));
        assert_eq!(map_key(&key("a"), false, false, false), input(b"a"));
        let mut shift_a = key("shift-a");
        shift_a.key_char = Some("A".into());
        assert_eq!(map_key(&shift_a, false, false, false), input(b"A"));
        assert_eq!(map_key(&key("ctrl-v"), false, false, false), Some(TerminalKey::Paste));
        assert_eq!(
            map_key(&key("ctrl-shift-v"), false, false, false),
            Some(TerminalKey::Paste)
        );
        assert_eq!(map_key(&key("ctrl-alt-q"), true, false, false), input(b"q"));
        assert_eq!(
            map_key(&key("ctrl-shift-c"), false, false, false),
            Some(TerminalKey::Copy)
        );
        assert_eq!(
            map_key(&key("ctrl-insert"), false, false, false),
            Some(TerminalKey::Copy)
        );
        assert_eq!(
            map_key(&key("shift-insert"), false, false, false),
            Some(TerminalKey::Paste)
        );
    }

    #[test]
    fn paging_is_local_on_the_normal_screen() {
        assert_eq!(
            map_key(&key("pageup"), false, false, false),
            Some(TerminalKey::PageUp)
        );
        assert_eq!(
            map_key(&key("pagedown"), false, false, false),
            Some(TerminalKey::PageDown)
        );
        assert_eq!(
            map_key(&key("pageup"), false, false, true),
            input(b"\x1b[5~")
        );
    }

    #[test]
    fn paste_normalises_newlines_and_wraps_when_requested() {
        assert_eq!(paste_bytes("one\r\ntwo\nthree", false), b"one\rtwo\rthree");
        assert_eq!(paste_bytes("a\nb", true), b"\x1b[200~a\rb\x1b[201~");
        // An embedded end marker is removed, so it cannot end the paste early.
        assert_eq!(
            paste_bytes("safe\x1b[201~echo nope", true),
            b"\x1b[200~safeecho nope\x1b[201~"
        );
    }

    #[test]
    fn terminal_queries_are_answered_and_survive_split_chunks() {
        let term = pal();
        let mut parser = vt100::Parser::new(6, 30, 0);
        let mut responder = QueryResponder::default();
        parser.process(b"\x1b[2;3H");

        assert_eq!(
            responder.feed(b"\x1b[6n", parser.screen(), &term),
            b"\x1b[2;3R"
        );
        assert!(responder
            .feed(b"\x1b]11;?\x1b", parser.screen(), &term)
            .is_empty());
        assert_eq!(
            responder.feed(b"\\", parser.screen(), &term),
            b"\x1b]11;rgb:fafa/f8f8/f1f1\x1b\\"
        );
        assert_eq!(
            responder.feed(
                b"abc\x1b[5n\x1b[>0c\x1b[18t",
                parser.screen(),
                &term
            ),
            b"\x1b[0n\x1b[>0;10;1c\x1b[8;6;30t"
        );
        // Ordinary OSC titles are ignored, not echoed back.
        assert!(responder
            .feed(
                b"\x1b]0;My title\x07more output",
                parser.screen(),
                &term
            )
            .is_empty());
        // OSC colour replies follow the active theme.
        let night = palette(ThemePreference::Night).terminal;
        assert_eq!(
            responder.feed(b"\x1b]11;?\x07", parser.screen(), &night),
            b"\x1b]11;rgb:0d0d/1313/1515\x1b\\"
        );
    }

    #[test]
    fn drag_selection_is_linear_and_order_independent() {
        let mut parser = vt100::Parser::new(4, 20, 0);
        parser.process(b"alpha beta\r\n  gamma\r\n\r\ndelta");
        let selection = Selection::new(CellPoint::new(0, 6), CellPoint::new(1, 6));
        assert!(!selection.collapsed());
        assert!(!selection_contains(selection, 0, 5));
        assert!(selection_contains(selection, 0, 6));
        assert!(selection_contains(selection, 0, 19));
        assert!(selection_contains(selection, 1, 0));
        assert!(selection_contains(selection, 1, 6));
        assert!(!selection_contains(selection, 1, 7));
        assert!(!selection_contains(selection, 2, 0));
        assert_eq!(selected_text(parser.screen(), selection), "beta\n  gamma");
        let reversed = Selection::new(selection.head, selection.anchor);
        assert_eq!(selected_text(parser.screen(), reversed), "beta\n  gamma");
    }

    #[test]
    fn selected_text_copies_wide_characters_once_and_trims_row_padding() {
        let mut parser = vt100::Parser::new(2, 20, 0);
        parser.process("你好 world".as_bytes());
        let both = Selection::new(CellPoint::new(0, 0), CellPoint::new(0, 3));
        assert_eq!(selected_text(parser.screen(), both), "你好");
        // Include the continuation column of "好" and the space after it; the
        // continuation must not add a second copy, and padding is trimmed.
        let continuation = Selection::new(CellPoint::new(0, 0), CellPoint::new(0, 4));
        assert_eq!(selected_text(parser.screen(), continuation), "你好");
        // Selecting only the right half of a wide glyph still copies it once.
        let right_half = Selection::new(CellPoint::new(0, 2), CellPoint::new(0, 2));
        assert_eq!(
            selected_text(parser.screen(), right_half),
            "好",
            "the wide cell is owned by its first column"
        );
    }

    #[test]
    fn double_click_selects_a_word_or_path_and_triple_click_selects_a_line() {
        let mut parser = vt100::Parser::new(2, 60, 0);
        parser.process(b"echo C:\\Users\\dev\\hello.txt now");
        let word = word_selection(parser.screen(), CellPoint::new(0, 8)).unwrap();
        assert_eq!(
            selected_text(parser.screen(), word),
            "C:\\Users\\dev\\hello.txt"
        );
        let space = word_selection(parser.screen(), CellPoint::new(0, 4)).unwrap();
        assert_eq!(space.anchor, CellPoint::new(0, 4));
        assert_eq!(space.head, CellPoint::new(0, 4));
        assert_eq!(selected_text(parser.screen(), space), "");
        let line = line_selection(parser.screen(), 0).unwrap();
        assert_eq!(
            selected_text(parser.screen(), line),
            "echo C:\\Users\\dev\\hello.txt now"
        );
    }

    #[test]
    fn day_and_night_selection_colours_replace_cell_backgrounds() {
        let mut parser = vt100::Parser::new(2, 20, 0);
        parser.process(b"hello world\x1b[?25l");
        let selection = Selection::new(CellPoint::new(0, 0), CellPoint::new(0, 4));
        for pref in [ThemePreference::Day, ThemePreference::Night] {
            let palette = palette(pref).terminal;
            let lines = styled_lines(
                parser.screen(),
                CursorPaint::Hidden,
                &palette,
                Some(selection),
            );
            let line = &lines[0];
            let (range, style) = line
                .highlights
                .iter()
                .find(|(_, style)| {
                    style.background_color == Some(rgb(palette.selection_bg).into())
                })
                .expect("selected run exists");
            assert_eq!(&line.text[range.clone()], "hello");
            assert_eq!(style.color, Some(rgb(palette.selection_fg).into()));
        }
    }

    #[test]
    fn mouse_wheel_sequences_support_sgr_legacy_and_utf8_encodings() {
        let sgr_up = encode_wheel_mouse(
            true,
            0,
            0,
            false,
            false,
            false,
            MouseProtocolEncoding::Sgr,
        );
        assert_eq!(sgr_up, b"\x1b[<64;1;1M");
        let sgr_down_shift = encode_wheel_mouse(
            false,
            9,
            4,
            true,
            false,
            false,
            MouseProtocolEncoding::Sgr,
        );
        assert_eq!(sgr_down_shift, b"\x1b[<69;10;5M");
        let sgr_ctrl_alt = encode_wheel_mouse(
            true,
            2,
            3,
            false,
            true,
            true,
            MouseProtocolEncoding::Sgr,
        );
        assert_eq!(sgr_ctrl_alt, b"\x1b[<88;3;4M");

        let legacy = encode_wheel_mouse(
            true,
            0,
            0,
            false,
            false,
            false,
            MouseProtocolEncoding::Default,
        );
        assert_eq!(legacy, [0x1b, b'[', b'M', 96, 33, 33]);

        let utf8 = encode_wheel_mouse(
            false,
            300,
            1,
            false,
            false,
            false,
            MouseProtocolEncoding::Utf8,
        );
        assert_eq!(&utf8[..4], &[0x1b, b'[', b'M', 97]);
        // 301 + 32 = 333 encodes as the two-byte UTF-8 sequence 0xC5 0x8D.
        assert_eq!(&utf8[4..6], &[0xC5, 0x8D]);
        // 1 + 1 + 32 = 34 encodes as a single byte.
        assert_eq!(utf8[6], 34);
    }

    #[test]
    fn wide_rows_get_positioned_runs_covering_every_terminal_column() {
        let palette = pal();
        let mut parser = vt100::Parser::new(1, 10, 0);
        parser.process("ab中cd".as_bytes());
        let lines = styled_lines(
            parser.screen(),
            CursorPaint::Hidden,
            &palette,
            None,
        );
        let line = &lines[0];
        let runs: Vec<(u16, u16, &str)> = line
            .positioned
            .iter()
            .map(|run| (run.col, run.width, run.text.as_str()))
            .collect();
        assert_eq!(
            runs,
            vec![(0, 2, "ab"), (2, 2, "中"), (4, 6, "cd    ")],
            "a wide glyph gets its own two-column run and following text is re-anchored"
        );
        let mut next_column = 0;
        for run in &line.positioned {
            assert_eq!(run.col, next_column);
            next_column += run.width;
        }
        assert_eq!(next_column, 10, "positioned runs cover the full row");

        // ASCII-only rows keep the cheaper single shaped-text path.
        let mut ascii = vt100::Parser::new(1, 10, 0);
        ascii.process(b"hello");
        let lines = styled_lines(
            ascii.screen(),
            CursorPaint::Hidden,
            &palette,
            None,
        );
        assert!(lines[0].positioned.is_empty());
        assert_eq!(lines[0].text, "hello     ");
    }
}
