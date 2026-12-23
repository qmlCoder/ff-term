//! Keep the native Windows title bar in step with FF Term's day/night palette.
//! This is best effort: DWM caption colours need Windows 11 and are simply
//! ignored on older builds.

use gpui_kit::Window;

use crate::theme::Palette;

#[cfg(windows)]
pub fn apply(window: &Window, palette: &Palette) {
    use std::ffi::c_void;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    #[link(name = "dwmapi")]
    extern "system" {
        fn DwmSetWindowAttribute(
            hwnd: *mut c_void,
            attribute: u32,
            value: *const c_void,
            size: u32,
        ) -> i32;
    }

    // GPUI's inherent `window_handle()` returns an `AnyWindowHandle`; call the
    // raw-window-handle trait explicitly to get the native HWND.
    let Ok(handle) = <Window as HasWindowHandle>::window_handle(window) else {
        return;
    };
    let RawWindowHandle::Win32(win32) = handle.as_raw() else {
        return;
    };
    let hwnd = win32.hwnd.get() as *mut c_void;
    let set_u32 = |attribute: u32, value: u32| {
        unsafe {
            DwmSetWindowAttribute(
                hwnd,
                attribute,
                &value as *const u32 as *const c_void,
                std::mem::size_of::<u32>() as u32,
            )
        }
    };
    let colorref = |hex: u32| {
        ((hex & 0x0000ff) << 16) | (hex & 0x00ff00) | ((hex >> 16) & 0x0000ff)
    };

    // Attribute 20 is the current immersive-dark-mode flag; 19 is the
    // pre-20H1 spelling and is kept as a fallback.
    let dark = u32::from(palette.is_night);
    if set_u32(20, dark) != 0 {
        let _ = set_u32(19, dark);
    }
    // DWMWA_BORDER_COLOR / CAPTION_COLOR / TEXT_COLOR (Windows 11).
    let _ = set_u32(34, colorref(palette.sidebar_edge));
    let _ = set_u32(35, colorref(palette.sidebar_bg));
    let _ = set_u32(36, colorref(palette.ink));
}

#[cfg(not(windows))]
pub fn apply(_window: &Window, _palette: &Palette) {}
