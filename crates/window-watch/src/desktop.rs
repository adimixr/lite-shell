//! Reads the current windows from the system.

use std::ffi::c_void;

use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::BOOL;

use crate::{Rect, WindowInfo};

/// Parts of Windows itself that never have caption buttons, and the notch.
const IGNORED_CLASSES: [&str; 6] = [
    "Progman",
    "WorkerW",
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "LiteShellNotchInput",
    "LiteShellNotchVisual",
];

/// All windows the user can see, front to back.
pub fn visible_windows() -> Vec<WindowInfo> {
    let mut windows: Vec<WindowInfo> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(collect), LPARAM(&mut windows as *mut _ as isize));
    }
    windows
}

/// True when the front window fills the whole monitor, taskbar included. A
/// maximized window can do that too if the taskbar hides itself; that is not
/// fullscreen.
pub fn is_fullscreen(monitor: Rect, windows: &[WindowInfo]) -> bool {
    windows
        .iter()
        .find(|w| w.rect.intersects(&monitor) && w.rect.width() > monitor.width() / 2)
        .is_some_and(|w| w.rect.contains(&monitor) && !w.maximized)
}

unsafe extern "system" fn collect(hwnd: HWND, state: LPARAM) -> BOOL {
    let windows = unsafe { &mut *(state.0 as *mut Vec<WindowInfo>) };
    if let Some(info) = unsafe { inspect(hwnd) } {
        windows.push(info);
    }
    true.into()
}

unsafe fn inspect(hwnd: HWND) -> Option<WindowInfo> {
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return None;
        }
        // Cloaked: on another virtual desktop, or a suspended Store app.
        if attribute::<u32>(hwnd, DWMWA_CLOAKED).unwrap_or(0) != 0 {
            return None;
        }
        let ex_style = WINDOW_EX_STYLE(GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32);
        // Overlays that clicks pass through cannot have usable buttons.
        if ex_style.contains(WS_EX_LAYERED | WS_EX_TRANSPARENT) {
            return None;
        }
        let mut class = [0u16; 64];
        let length = GetClassNameW(hwnd, &mut class) as usize;
        let class = String::from_utf16_lossy(&class[..length]);
        if IGNORED_CLASSES.contains(&class.as_str()) {
            return None;
        }

        let mut outer = RECT::default();
        GetWindowRect(hwnd, &mut outer).ok()?;
        let rect: Rect =
            attribute::<RECT>(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS).unwrap_or(outer).into();
        if rect.is_empty() {
            return None;
        }
        // Reported relative to the outer rectangle, including invisible borders.
        let reported_buttons = attribute::<RECT>(hwnd, DWMWA_CAPTION_BUTTON_BOUNDS)
            .map(|b| {
                Rect::new(
                    outer.left + b.left,
                    outer.top + b.top,
                    outer.left + b.right,
                    outer.top + b.bottom,
                )
            })
            .filter(|b| !b.is_empty());
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
        // Browsers stay "maximized" in fullscreen but lose their caption.
        let captioned = style & WS_CAPTION.0 == WS_CAPTION.0;
        let frame = WS_SYSMENU | WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX;
        Some(WindowInfo {
            rect,
            reported_buttons,
            right_to_left: ex_style.contains(WS_EX_LAYOUTRTL),
            framed: style & frame.0 != 0,
            maximized: IsZoomed(hwnd).as_bool() && captioned,
            opaque: !ex_style.contains(WS_EX_LAYERED),
            scale: GetDpiForWindow(hwnd).max(96) as f32 / 96.0,
        })
    }
}

unsafe fn attribute<T: Default>(hwnd: HWND, key: DWMWINDOWATTRIBUTE) -> Option<T> {
    let mut value = T::default();
    unsafe {
        DwmGetWindowAttribute(
            hwnd,
            key,
            &mut value as *mut T as *mut c_void,
            size_of::<T>() as u32,
        )
        .ok()?;
    }
    Some(value)
}

impl From<RECT> for Rect {
    fn from(r: RECT) -> Self {
        Rect::new(r.left, r.top, r.right, r.bottom)
    }
}
