//! Where the monitors and taskbars are.

use window_watch::Rect;
use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO,
};
use windows::Win32::UI::Shell::{ABM_GETSTATE, ABS_AUTOHIDE, APPBARDATA, SHAppBarMessage};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, GetWindowRect, IsWindowVisible, MONITORINFOF_PRIMARY,
};
use windows::core::{BOOL, PCWSTR, w};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Monitor {
    pub rect: Rect,
    /// Without the taskbar.
    pub work: Rect,
    pub primary: bool,
}

pub fn monitors() -> Vec<Monitor> {
    unsafe extern "system" fn collect(
        monitor: HMONITOR,
        _: HDC,
        _: *mut RECT,
        list: LPARAM,
    ) -> BOOL {
        let mut info =
            MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        unsafe {
            if GetMonitorInfoW(monitor, &mut info).as_bool() {
                (*(list.0 as *mut Vec<Monitor>)).push(Monitor {
                    rect: info.rcMonitor.into(),
                    work: info.rcWork.into(),
                    primary: info.dwFlags & MONITORINFOF_PRIMARY != 0,
                });
            }
        }
        true.into()
    }
    let mut list: Vec<Monitor> = Vec::new();
    unsafe {
        let list = LPARAM(&mut list as *mut _ as isize);
        let _ = EnumDisplayMonitors(None, None, Some(collect), list);
    }
    list
}

/// Taskbars that are always visible. One that hides itself slides over windows,
/// where glass in the wallpaper would not be seen.
pub fn taskbars() -> Vec<Rect> {
    let mut list = Vec::new();
    unsafe {
        let mut data = APPBARDATA { cbSize: size_of::<APPBARDATA>() as u32, ..Default::default() };
        if SHAppBarMessage(ABM_GETSTATE, &mut data) as u32 & ABS_AUTOHIDE != 0 {
            return list;
        }
        for class in [w!("Shell_TrayWnd"), w!("Shell_SecondaryTrayWnd")] {
            let mut previous: Option<HWND> = None;
            while let Ok(hwnd) = FindWindowExW(None, previous, class, PCWSTR::null()) {
                let mut rect = RECT::default();
                if IsWindowVisible(hwnd).as_bool() && GetWindowRect(hwnd, &mut rect).is_ok() {
                    list.push(rect.into());
                }
                previous = Some(hwnd);
            }
        }
    }
    list
}
