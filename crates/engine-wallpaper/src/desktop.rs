//! The child window that sits between the desktop icons and Windows' own
//! wallpaper.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::channel;
use std::thread::JoinHandle;
use std::time::Duration;

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::MapWindowPoints;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Error, PCWSTR, Result, w};

use crate::Bounds;

const CLASS: PCWSTR = w!("LiteShellWallpaper");
/// Undocumented: asks Progman to create the WorkerW that holds the wallpaper.
const SPAWN_WORKERW: u32 = 0x052C;
/// Explorer may still be building the desktop when we are asked to attach.
const ATTACH_ATTEMPTS: u32 = 40;
const UNSUPPORTED_ATTEMPTS: u32 = 12;
const ATTACH_DELAY: Duration = Duration::from_millis(250);

/// What the render thread needs to draw into the window.
#[derive(Clone, Copy, Debug)]
pub struct Target {
    pub hwnd: isize,
    pub width: u32,
    pub height: u32,
}

pub struct DesktopWindow {
    thread_id: u32,
    cancelled: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl DesktopWindow {
    /// Returns at once. `ready` is called from the new thread when the window
    /// exists, or when attaching has failed for good.
    pub fn create(
        bounds: Bounds,
        ready: impl FnOnce(Result<Target>) + Send + 'static,
    ) -> Option<Self> {
        let cancelled = Arc::new(AtomicBool::new(false));
        let stop = cancelled.clone();
        let (sender, id) = channel();
        let thread = std::thread::Builder::new()
            .name("wallpaper-window".into())
            .spawn(move || {
                let mut msg = MSG::default();
                unsafe {
                    // Creates the message queue, so that quitting cannot be missed.
                    let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
                    let _ = sender.send(GetCurrentThreadId());
                }
                window_thread(bounds, &stop, ready);
            })
            .ok()?;
        Some(Self { thread_id: id.recv().ok()?, cancelled, thread: Some(thread) })
    }
}

impl Drop for DesktopWindow {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
        unsafe {
            let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn window_thread(
    bounds: Bounds,
    cancelled: &AtomicBool,
    ready: impl FnOnce(Result<Target>) + Send + 'static,
) {
    let Some(result) = attach_with_retry(bounds, cancelled) else { return };
    let hwnd = result.as_ref().ok().map(|t| HWND(t.hwnd as _));
    ready(result);
    let Some(hwnd) = hwnd else { return };

    let mut msg = MSG::default();
    unsafe {
        // GetMessage returns -1 on error, so test for "greater than zero".
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            DispatchMessageW(&msg);
        }
        // Fails harmlessly if Explorer already destroyed the window.
        let _ = DestroyWindow(hwnd);
    }
}

/// `None` if the owner lost interest while we were waiting for Explorer.
fn attach_with_retry(bounds: Bounds, cancelled: &AtomicBool) -> Option<Result<Target>> {
    let unsupported = ERROR_NOT_SUPPORTED.to_hresult();
    let mut last = Error::from_hresult(E_UNEXPECTED);
    for attempt in 1..=ATTACH_ATTEMPTS {
        if cancelled.load(Ordering::Relaxed) {
            return None;
        }
        match unsafe { attach(bounds) } {
            Ok(target) => return Some(Ok(target)),
            // A desktop that is still starting gets a few seconds to change.
            Err(e) if e.code() == unsupported && attempt >= UNSUPPORTED_ATTEMPTS => {
                return Some(Err(e));
            }
            Err(e) => last = e,
        }
        std::thread::sleep(ATTACH_DELAY);
    }
    Some(Err(last))
}

unsafe fn attach(bounds: Bounds) -> Result<Target> {
    unsafe {
        let progman = FindWindowW(w!("Progman"), None)?;
        let ex_style = GetWindowLongPtrW(progman, GWL_EXSTYLE) as u32;
        if ex_style & WS_EX_NOREDIRECTIONBITMAP.0 == 0 {
            return Err(ERROR_NOT_SUPPORTED.to_hresult().into());
        }
        SendMessageTimeoutW(
            progman,
            SPAWN_WORKERW,
            WPARAM(0xD),
            LPARAM(1),
            SMTO_NORMAL,
            1000,
            None,
        );
        let icons = FindWindowExW(Some(progman), None, w!("SHELLDLL_DefView"), None)?;

        let instance: HINSTANCE = GetModuleHandleW(None)?.into();
        // Registering twice fails harmlessly: the class already exists.
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            lpszClassName: CLASS,
            ..Default::default()
        });

        let mut origin = [POINT { x: bounds.left, y: bounds.top }];
        MapWindowPoints(None, Some(progman), &mut origin);
        let (width, height) = (bounds.width as i32, bounds.height as i32);

        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_NOPARENTNOTIFY,
            CLASS,
            None,
            WS_CHILD | WS_CLIPSIBLINGS,
            origin[0].x,
            origin[0].y,
            width,
            height,
            Some(progman),
            None,
            Some(instance),
            None,
        )?;
        let shown = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA).and_then(|_| {
            // Directly below the icons, which keeps it above the child WorkerW.
            SetWindowPos(
                hwnd,
                Some(icons),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            )
        });
        if let Err(e) = shown {
            let _ = DestroyWindow(hwnd);
            return Err(e);
        }
        Ok(Target { hwnd: hwnd.0 as isize, width: bounds.width, height: bounds.height })
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}
