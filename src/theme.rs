//! Whole-app appearance: one palette drives the sidebar, dialogs, terminal
//! chrome, ANSI colours, cursor and selection. Day and night are stored as a
//! tiny `settings.json` next to the device list.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemePreference {
    #[default]
    Day,
    Night,
}

impl ThemePreference {
    pub fn is_night(self) -> bool {
        matches!(self, Self::Night)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Day => "白天",
            Self::Night => "黑夜",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TerminalPalette {
    pub bg: u32,
    pub fg: u32,
    pub cursor_focused: u32,
    pub cursor_unfocused: u32,
    pub selection_bg: u32,
    pub selection_fg: u32,
    pub ansi: [u32; 16],
}

impl Default for TerminalPalette {
    fn default() -> Self {
        palette(ThemePreference::Day).terminal
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StatusStyle {
    pub dot: u32,
    pub text: u32,
    pub bg: u32,
    pub border: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StatusPalette {
    pub running: StatusStyle,
    pub idle: StatusStyle,
    pub error: StatusStyle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    pub is_night: bool,

    // Sidebar and device list
    pub sidebar_bg: u32,
    pub sidebar_edge: u32,
    pub card_bg: u32,
    pub card_edge: u32,
    pub ink: u32,
    pub ink_soft: u32,
    pub muted: u32,
    pub faint: u32,
    pub accent: u32,
    pub accent_hover: u32,
    pub accent_fg: u32,
    pub brand_logo_bg: u32,
    pub brand_logo_fg: u32,
    pub brand_chip_bg: u32,
    pub icon_button_hover: u32,
    pub icon_tile_bg: u32,
    pub icon_tile_fg: u32,
    pub icon_tile_selected_bg: u32,
    pub icon_tile_selected_fg: u32,
    pub row_hover: u32,
    pub row_running_dot: u32,
    pub row_running_dot_selected: u32,
    pub count_bg: u32,
    pub empty_bg: u32,
    pub empty_border: u32,
    pub empty_icon_bg: u32,
    pub empty_icon_fg: u32,
    pub inline_add_border: u32,
    pub inline_add_fg: u32,
    pub footer_icon: u32,
    pub notice_bg: u32,
    pub notice_border: u32,
    pub notice_icon: u32,
    pub notice_fg: u32,
    pub notice_dismiss_fg: u32,
    pub notice_dismiss_hover: u32,

    // Dialog, form controls and buttons
    pub modal_bg: u32,
    pub modal_border: u32,
    pub overlay: u32,
    pub secondary_bg: u32,
    pub secondary_hover: u32,
    pub secondary_fg: u32,
    pub secondary_border: u32,
    pub danger_bg: u32,
    pub danger_hover: u32,
    pub danger_fg: u32,
    pub danger_border: u32,
    pub danger_ghost_hover: u32,
    pub danger_ghost_fg: u32,
    pub error_bg: u32,
    pub error_border: u32,
    pub error_fg: u32,
    pub error_title: u32,
    pub error_icon: u32,
    pub input_border: u32,
    pub input_ring: u32,
    pub input_selection: u32,

    // Terminal header and overlays
    pub header_bg: u32,
    pub header_edge: u32,
    pub header_icon_bg: u32,
    pub header_icon_border: u32,
    pub header_icon_fg: u32,
    pub ghost_hover: u32,
    pub ghost_fg: u32,
    pub ghost_border: u32,
    pub chrome_primary_bg: u32,
    pub chrome_primary_hover: u32,
    pub chrome_primary_fg: u32,
    pub terminal_title: u32,
    pub terminal_subtle: u32,
    pub terminal_empty_icon: u32,
    pub terminal_empty_title: u32,
    pub terminal_empty_text: u32,
    pub scroll_bg: u32,
    pub scroll_hover: u32,
    pub scroll_border: u32,
    pub scroll_fg: u32,
    pub scroll_track: u32,
    pub scroll_thumb: u32,
    pub scroll_thumb_active: u32,
    pub toast_bg: u32,
    pub toast_fg: u32,
    pub toast_border: u32,

    pub status: StatusPalette,
    pub terminal: TerminalPalette,
}

pub fn palette(preference: ThemePreference) -> Palette {
    match preference {
        ThemePreference::Day => DAY,
        ThemePreference::Night => NIGHT,
    }
}

const DAY: Palette = Palette {
    is_night: false,
    sidebar_bg: 0xF3F0E8,
    sidebar_edge: 0xE0DBD0,
    card_bg: 0xFCFBF7,
    card_edge: 0xDAD4C7,
    ink: 0x202A25,
    ink_soft: 0x4D5B53,
    muted: 0x77817A,
    faint: 0x969C96,
    accent: 0x2D5B45,
    accent_hover: 0x3A7056,
    accent_fg: 0xF5FAF1,
    brand_logo_bg: 0x243D31,
    brand_logo_fg: 0xE1F2D1,
    brand_chip_bg: 0xE8E4D9,
    icon_button_hover: 0xE8E4DA,
    icon_tile_bg: 0xEAE6DC,
    icon_tile_fg: 0x586A5F,
    icon_tile_selected_bg: 0x2A4638,
    icon_tile_selected_fg: 0xEBF4E3,
    row_hover: 0xECE8DF,
    row_running_dot: 0x61A77D,
    row_running_dot_selected: 0x4B9869,
    count_bg: 0xE7E3D8,
    empty_bg: 0xECE8DE,
    empty_border: 0xE1DCD0,
    empty_icon_bg: 0xDEDDD1,
    empty_icon_fg: 0x52685A,
    inline_add_border: 0xD5D0C4,
    inline_add_fg: 0x67756C,
    footer_icon: 0x6C7E72,
    notice_bg: 0xFAEBDD,
    notice_border: 0xECD2BC,
    notice_icon: 0x9A5937,
    notice_fg: 0x78472F,
    notice_dismiss_fg: 0x8A573D,
    notice_dismiss_hover: 0xF2DCC8,
    modal_bg: 0xFAF8F3,
    modal_border: 0xE2DDD1,
    overlay: 0x081015B8,
    secondary_bg: 0xFAF8F3,
    secondary_hover: 0xF0ECE4,
    secondary_fg: 0x44534B,
    secondary_border: 0xDED8CC,
    danger_bg: 0xB94B38,
    danger_hover: 0xA54130,
    danger_fg: 0xFFF9F5,
    danger_border: 0xB94B38,
    danger_ghost_hover: 0xF7E8E2,
    danger_ghost_fg: 0xA34837,
    error_bg: 0xFAE9E4,
    error_border: 0xEFCEC5,
    error_fg: 0x923E2E,
    error_title: 0x873D2F,
    error_icon: 0xA94837,
    input_border: 0xD9D4C8,
    input_ring: 0x5D8C72,
    input_selection: 0x50846A40,
    header_bg: 0xEFEBE2,
    header_edge: 0xDED8CC,
    header_icon_bg: 0xE5E8DD,
    header_icon_border: 0xCFD4C5,
    header_icon_fg: 0x365846,
    ghost_hover: 0xE5E1D7,
    ghost_fg: 0x3E5046,
    ghost_border: 0xD5CFC1,
    chrome_primary_bg: 0x2D5B45,
    chrome_primary_hover: 0x3A7056,
    chrome_primary_fg: 0xF5FAF1,
    terminal_title: 0x26342D,
    terminal_subtle: 0x76847B,
    terminal_empty_icon: 0x7E9184,
    terminal_empty_title: 0x3C5043,
    terminal_empty_text: 0x78877D,
    scroll_bg: 0xFFFFFF,
    scroll_hover: 0xEFECE4,
    scroll_border: 0xD4CFC3,
    scroll_fg: 0x42564A,
    scroll_track: 0xE7E2D8,
    scroll_thumb: 0x99A89D,
    scroll_thumb_active: 0x3F6B54,
    toast_bg: 0x213A2E,
    toast_fg: 0xF2F8EE,
    toast_border: 0x365343,
    status: StatusPalette {
        running: StatusStyle {
            dot: 0x3F9867,
            text: 0x236B47,
            bg: 0xE0EFE3,
            border: 0xBDD9C6,
        },
        idle: StatusStyle {
            dot: 0x8A9790,
            text: 0x5B6A62,
            bg: 0xECE9E0,
            border: 0xD9D4C8,
        },
        error: StatusStyle {
            dot: 0xC65846,
            text: 0xA13E2F,
            bg: 0xF9E5DE,
            border: 0xECC4BA,
        },
    },
    terminal: TerminalPalette {
        bg: 0xFAF8F1,
        fg: 0x25312C,
        cursor_focused: 0x2D5B45,
        cursor_unfocused: 0x9EADA3,
        selection_bg: 0xC4DEC7,
        selection_fg: 0x17261F,
        ansi: [
            0x27322C, 0xB63A3B, 0x2F7A4E, 0x866311, 0x2B5FAC, 0x7A4BA4, 0x1F7386,
            0x5E6D64, 0x6B7A72, 0xCF493F, 0x388C5D, 0x9B7313, 0x3E75C2, 0x925CC0,
            0x2D879B, 0x18241D,
        ],
    },
};

const NIGHT: Palette = Palette {
    is_night: true,
    sidebar_bg: 0x13191B,
    sidebar_edge: 0x242E2E,
    card_bg: 0x1C2725,
    card_edge: 0x30423C,
    ink: 0xE8EEE9,
    ink_soft: 0xB6C5BC,
    muted: 0x82928A,
    faint: 0x66756E,
    accent: 0xB9DCA7,
    accent_hover: 0xCDE9BD,
    accent_fg: 0x17261C,
    brand_logo_bg: 0xB9DCA7,
    brand_logo_fg: 0x17261C,
    brand_chip_bg: 0x1E2927,
    icon_button_hover: 0x222E2D,
    icon_tile_bg: 0x1E2927,
    icon_tile_fg: 0x9CB0A3,
    icon_tile_selected_bg: 0x2C4838,
    icon_tile_selected_fg: 0xDDEFD1,
    row_hover: 0x1B2524,
    row_running_dot: 0x5BAE7C,
    row_running_dot_selected: 0x6CC28C,
    count_bg: 0x1F2A29,
    empty_bg: 0x182221,
    empty_border: 0x263533,
    empty_icon_bg: 0x24332F,
    empty_icon_fg: 0x9DB5A6,
    inline_add_border: 0x33413B,
    inline_add_fg: 0x9FAD9F,
    footer_icon: 0x88A092,
    notice_bg: 0x2E241D,
    notice_border: 0x4B3527,
    notice_icon: 0xE7B991,
    notice_fg: 0xE7B991,
    notice_dismiss_fg: 0xD3A17B,
    notice_dismiss_hover: 0x3C2C22,
    modal_bg: 0x171F20,
    modal_border: 0x2B3938,
    overlay: 0x020607C7,
    secondary_bg: 0x1F2B2C,
    secondary_hover: 0x2A3939,
    secondary_fg: 0xC9D7D0,
    secondary_border: 0x344746,
    danger_bg: 0xC1634F,
    danger_hover: 0xD27662,
    danger_fg: 0xFFF8F4,
    danger_border: 0xC1634F,
    danger_ghost_hover: 0x352321,
    danger_ghost_fg: 0xF0A08D,
    error_bg: 0x2D1D1D,
    error_border: 0x50302D,
    error_fg: 0xFFB4AA,
    error_title: 0xFFC2B9,
    error_icon: 0xFF9F90,
    input_border: 0x364746,
    input_ring: 0x8DBA93,
    input_selection: 0x7FAF9650,
    header_bg: 0x151C1E,
    header_edge: 0x263231,
    header_icon_bg: 0x1C2A2A,
    header_icon_border: 0x2D3F3B,
    header_icon_fg: 0xCCD9D3,
    ghost_hover: 0x202E2C,
    ghost_fg: 0xC8D7D0,
    ghost_border: 0x2D3D3C,
    chrome_primary_bg: 0xB9DCA7,
    chrome_primary_hover: 0xCDE9BD,
    chrome_primary_fg: 0x15271D,
    terminal_title: 0xEFF4F0,
    terminal_subtle: 0x84958F,
    terminal_empty_icon: 0x5B6F70,
    terminal_empty_title: 0xBCCBC5,
    terminal_empty_text: 0x7C908D,
    scroll_bg: 0x1B2828,
    scroll_hover: 0x253636,
    scroll_border: 0x344746,
    scroll_fg: 0xD2DFD8,
    scroll_track: 0x1E2A2A,
    scroll_thumb: 0x516660,
    scroll_thumb_active: 0xB9DCA7,
    toast_bg: 0xDCEFD0,
    toast_fg: 0x18281F,
    toast_border: 0xE4F2DB,
    status: StatusPalette {
        running: StatusStyle {
            dot: 0x8EDFA8,
            text: 0xBDEBCB,
            bg: 0x16281F,
            border: 0x2C4637,
        },
        idle: StatusStyle {
            dot: 0x7D918B,
            text: 0x9DADA7,
            bg: 0x1A2424,
            border: 0x2B3837,
        },
        error: StatusStyle {
            dot: 0xF29A84,
            text: 0xFFB6AA,
            bg: 0x2D2020,
            border: 0x503431,
        },
    },
    terminal: TerminalPalette {
        bg: 0x0D1315,
        fg: 0xD7E1DC,
        cursor_focused: 0xB9DCA7,
        cursor_unfocused: 0x526460,
        selection_bg: 0x2C4E43,
        selection_fg: 0xEAF4EC,
        ansi: [
            0x1A2427, 0xF0787C, 0x9BD28F, 0xE7C766, 0x7EAAEE, 0xC5A0F3, 0x78C9D8,
            0xBFCBC6, 0x627471, 0xFF9296, 0xB3E3A7, 0xF5DB86, 0x9CBCF5, 0xD8B8FF,
            0x99DAE5, 0xF0F5F2,
        ],
    },
};

const SETTINGS_VERSION: u32 = 1;

#[derive(Debug, Serialize, Deserialize)]
struct SettingsFile {
    #[serde(default = "settings_version")]
    version: u32,
    #[serde(default)]
    theme: ThemePreference,
}

fn settings_version() -> u32 {
    SETTINGS_VERSION
}

/// `settings.json` lives next to the device list, so `FF_TERM_DATA_DIR` also
/// isolates theme settings during development and screenshots.
pub fn settings_path() -> PathBuf {
    crate::devices::default_store_path().with_file_name("settings.json")
}

pub fn load_theme_preference() -> Option<ThemePreference> {
    load_theme_preference_from(&settings_path()).ok().flatten()
}

pub fn load_theme_preference_from(path: &Path) -> Result<Option<ThemePreference>, String> {
    if !path.exists() {
        return Ok(None);
    }
    let text = fs::read_to_string(path)
        .map_err(|error| format!("无法读取 {}：{error}", path.display()))?;
    let file: SettingsFile = serde_json::from_str(&text)
        .map_err(|error| format!("外观设置不是有效的 JSON：{error}"))?;
    if file.version > SETTINGS_VERSION {
        return Err(format!("外观设置版本 {} 过新", file.version));
    }
    Ok(Some(file.theme))
}

pub fn save_theme_preference(preference: ThemePreference) -> Result<(), String> {
    save_theme_preference_to(&settings_path(), preference)
}

pub fn save_theme_preference_to(
    path: &Path,
    preference: ThemePreference,
) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("无法创建配置目录 {}：{error}", parent.display()))?;
    }
    let file = SettingsFile {
        version: SETTINGS_VERSION,
        theme: preference,
    };
    let text = serde_json::to_string_pretty(&file)
        .map_err(|error| format!("无法序列化外观设置：{error}"))?;
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("settings.json");
    let temp = path.with_file_name(format!(".{file_name}.{}.tmp", std::process::id()));
    fs::write(&temp, text).map_err(|error| format!("无法写入 {}：{error}", temp.display()))?;
    if let Err(error) = fs::rename(&temp, path) {
        let _ = fs::remove_file(&temp);
        return Err(format!("无法保存 {}：{error}", path.display()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn day_and_night_palettes_are_distinct_and_cover_ansi_colours() {
        let day = palette(ThemePreference::Day);
        let night = palette(ThemePreference::Night);
        assert!(!day.is_night);
        assert!(night.is_night);
        assert_ne!(day.sidebar_bg, night.sidebar_bg);
        assert_ne!(day.terminal.bg, night.terminal.bg);
        assert_ne!(day.terminal.fg, night.terminal.fg);
        assert_ne!(day.terminal.selection_bg, night.terminal.selection_bg);
        assert_ne!(day.header_bg, night.header_bg);
        for index in 0..16 {
            assert_ne!(
                day.terminal.ansi[index], night.terminal.ansi[index],
                "ANSI colour {index} should be tuned for each background"
            );
        }
    }

    #[test]
    fn theme_preference_round_trips_atomically() {
        let dir = std::env::temp_dir().join(format!(
            "ffterm-theme-test-{}-{}",
            std::process::id(),
            crate::devices::next_device_id()
        ));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        assert_eq!(load_theme_preference_from(&path).unwrap(), None);
        save_theme_preference_to(&path, ThemePreference::Night).unwrap();
        assert_eq!(
            load_theme_preference_from(&path).unwrap(),
            Some(ThemePreference::Night)
        );
        save_theme_preference_to(&path, ThemePreference::Day).unwrap();
        assert_eq!(
            load_theme_preference_from(&path).unwrap(),
            Some(ThemePreference::Day)
        );
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"theme\": \"day\""), "{text}");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn both_modes_keep_primary_text_contrasted_from_their_background() {
        fn luminance(hex: u32) -> f32 {
            let linear = |channel: u32| {
                let value = channel as f32 / 255.0;
                if value <= 0.04045 {
                    value / 12.92
                } else {
                    ((value + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * linear((hex >> 16) & 0xff)
                + 0.7152 * linear((hex >> 8) & 0xff)
                + 0.0722 * linear(hex & 0xff)
        }
        fn contrast(a: u32, b: u32) -> f32 {
            let (la, lb) = (luminance(a), luminance(b));
            (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
        }
        for pref in [ThemePreference::Day, ThemePreference::Night] {
            let p = palette(pref);
            assert!(contrast(p.ink, p.sidebar_bg) >= 7.0, "{pref:?} sidebar text");
            assert!(
                contrast(p.terminal.fg, p.terminal.bg) >= 7.0,
                "{pref:?} terminal text"
            );
            assert!(
                contrast(p.terminal.selection_fg, p.terminal.selection_bg) >= 5.5,
                "{pref:?} selected text"
            );
            assert!(contrast(p.accent_fg, p.accent) >= 4.5, "{pref:?} accent button");
            assert!(contrast(p.terminal_subtle, p.header_bg) >= 3.0, "{pref:?} terminal subtitle");
        }
    }
}
