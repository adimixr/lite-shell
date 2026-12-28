use std::process::{Child, Command};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::{COLOR_WINDOW, HBRUSH, UpdateWindow};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Accessibility::NotifyWinEvent;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Result, w};

struct Tester {
    dummy: HWND,
    failures: u32,
}

/// The notch runs as a separate process, as it will in real use.
struct Running(Child);

impl Running {
    fn start(mode: &str) -> Self {
        let exe = std::env::current_exe().unwrap();
        let child = Command::new(exe).args(["run", mode, "40"]).spawn().unwrap();
        while notch(false).is_none() {
            wait(20);
        }
        wait(400);
        Self(child)
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
        wait(100);
    }
}

pub fn run() -> Result<()> {
    let mut t = Tester { dummy: create_dummy()?, failures: 0 };
    let focus = unsafe { GetForegroundWindow() };
    let (w, h) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
    let work = h - 48;

    {
        let _notch = Running::start("slim");
        println!("Slim mode (the riskiest: it stays visible over windows)");

        t.place(0, 0, w / 2, work);
        t.check("left-snapped: notch hides", !visible());
        t.check_buttons("left-snapped");
        t.hotkey();
        t.check("left-snapped: hotkey shows it", visible());
        t.check("left-snapped: it opens expanded", height() > 100);
        t.check_buttons("left-snapped, notch opened by hotkey");
        t.hotkey();
        t.check("left-snapped: second press hides it", !visible());

        t.place(w / 2, 0, w / 2, work);
        t.check("right-snapped: notch stays", visible());
        t.check_buttons("right-snapped");

        // Only a location-change event tells the notch about this move.
        t.place_quietly(0, 0, w / 2, work);
        t.check("moved right to left: notch hides by itself", !visible());

        t.place(0, 0, w, work);
        t.check("full width: notch stays", visible());
        t.check_buttons("full width");
        t.check_shape();

        t.click(60, 12);
        t.check("click expands", height() > 100);
        t.check_buttons("full width, expanded");
        t.post(WM_MOUSELEAVE, 0, 0);
        t.check("pointer leaving collapses", (20..40).contains(&height()));

        t.post(WM_DISPLAYCHANGE, 0, 0);
        t.check("display settings changed: notch returns", visible());
        t.check_shape();

        t.place(w / 2 - 460, 60, 600, 500);
        t.check("floating below the pill: notch stays compact", height() < 40 && visible());
        t.click(60, 12);
        t.check("floating below the pill: expansion refused", height() < 40);
        t.check_buttons("floating below the pill");

        t.place(w / 2, 0, w / 2, work);
        t.event(EVENT_SYSTEM_MOVESIZESTART);
        t.check("dragging: notch hides", !visible());
        t.event(EVENT_SYSTEM_MOVESIZEEND);
        t.check("drag ended: notch returns", visible());

        t.fullscreen(w, h);
        t.check("fullscreen: notch hides", !visible());
        t.windowed();

        let input = notch(false).unwrap();
        let reply = unsafe { SendMessageW(input, WM_MOUSEACTIVATE, None, None) };
        t.check("clicks never take focus", reply.0 == MA_NOACTIVATE as isize);
    }
    {
        let _notch = Running::start("autohide");
        println!("Auto-Hide mode (default)");
        t.place(0, 0, w, work);
        t.check("full width: notch hides", !visible());
        t.hotkey();
        t.check("hotkey shows it", visible());
        t.check_buttons("full width, notch opened by hotkey");
        let start = Instant::now();
        while visible() && start.elapsed() < Duration::from_secs(7) {
            wait(50);
        }
        let seconds = start.elapsed().as_secs_f32();
        t.check("hides again after about 5 s", (4.0..6.0).contains(&seconds));
    }
    {
        let _notch = Running::start("through");
        println!("Click-Through mode");
        t.place(0, 0, w, work);
        t.check("visible but not clickable", !visible() && is_shown(notch(true)));
        t.check("clicks reach the window below", t.owns(w / 2, 10));
        t.hotkey();
        t.check("hotkey makes it clickable", visible());
    }

    t.check("focus never moved", unsafe { GetForegroundWindow() } == focus);
    unsafe { DestroyWindow(t.dummy)? };
    println!(
        "\n{}",
        if t.failures == 0 { "ALL PASSED".into() } else { format!("{} FAILED", t.failures) }
    );
    std::process::exit(t.failures.min(1) as i32);
}

impl Tester {
    fn check(&mut self, name: &str, ok: bool) {
        println!("  {} {name}", if ok { "ok  " } else { "FAIL" });
        self.failures += !ok as u32;
    }

    fn owns(&self, x: i32, y: i32) -> bool {
        let hit = unsafe { WindowFromPoint(POINT { x, y }) };
        unsafe { GetAncestor(hit, GA_ROOT) == self.dummy }
    }

    /// Every other pixel of all three buttons must belong to the dummy window.
    fn check_buttons(&mut self, name: &str) {
        let mut r = RECT::default();
        unsafe { GetWindowRect(self.dummy, &mut r).unwrap() };
        // Skip the invisible resize border at the sides.
        let (right, top) = (r.right - 9, r.top.max(0) + 1);
        let blocked = (right - 138..right)
            .step_by(2)
            .flat_map(|x| (top..top + 30).step_by(2).map(move |y| (x, y)))
            .filter(|&(x, y)| !self.owns(x, y))
            .count();
        self.check(&format!("{name}: all caption-button pixels clickable"), blocked == 0);
    }

    /// The pill takes clicks; its corners and shadow do not.
    fn check_shape(&mut self) {
        let mut r = RECT::default();
        let input = notch(false).unwrap();
        unsafe { GetWindowRect(input, &mut r).unwrap() };
        let hit = |x, y| unsafe { WindowFromPoint(POINT { x, y }) };
        self.check("pill centre is clickable", hit((r.left + r.right) / 2, 12) == input);
        self.check("pill edge is clickable", hit(r.left + 2, 3) == input);
        let outside = [
            (r.left, r.bottom - 1),
            (r.right - 1, r.bottom - 1),
            (r.left - 3, 5),
            (r.right + 3, 5),
            ((r.left + r.right) / 2, r.bottom + 3),
            (r.left - 14, r.bottom + 60),
        ];
        let through = outside.iter().all(|&(x, y)| self.owns(x, y));
        self.check("corners, shadow and margins pass clicks through", through);
    }

    fn event(&self, event: u32) {
        unsafe { NotifyWinEvent(event, self.dummy, OBJID_WINDOW.0, CHILDID_SELF as i32) };
        wait(250);
    }

    /// Moves the window, then reports it as active without taking real focus.
    fn place(&self, x: i32, y: i32, width: i32, height: i32) {
        self.place_quietly(x, y, width, height);
        self.event(EVENT_SYSTEM_FOREGROUND);
    }

    /// Positions the *visible* frame, allowing for the invisible border.
    fn place_quietly(&self, x: i32, y: i32, width: i32, height: i32) {
        let flags = SWP_NOACTIVATE | SWP_SHOWWINDOW;
        unsafe {
            SetWindowPos(self.dummy, Some(HWND_TOPMOST), x - 7, y, width + 14, height + 7, flags)
                .unwrap()
        };
        wait(250);
    }

    fn fullscreen(&self, width: i32, height: i32) {
        unsafe {
            SetWindowLongPtrW(
                self.dummy,
                GWL_STYLE,
                (WS_POPUP | WS_VISIBLE | WS_SYSMENU).0 as isize,
            )
        };
        let flags = SWP_NOACTIVATE | SWP_FRAMECHANGED;
        unsafe {
            SetWindowPos(self.dummy, Some(HWND_TOPMOST), 0, 0, width, height, flags).unwrap()
        };
        self.event(EVENT_SYSTEM_FOREGROUND);
    }

    fn windowed(&self) {
        unsafe {
            SetWindowLongPtrW(self.dummy, GWL_STYLE, (WS_OVERLAPPEDWINDOW | WS_VISIBLE).0 as isize)
        };
        wait(50);
    }

    fn post(&self, msg: u32, wp: usize, lp: isize) {
        let input = notch(false).unwrap();
        unsafe { PostMessageW(Some(input), msg, WPARAM(wp), LPARAM(lp)).unwrap() };
        wait(200);
    }

    fn hotkey(&self) {
        self.post(WM_HOTKEY, 1, 0);
    }

    fn click(&self, x: isize, y: isize) {
        self.post(WM_LBUTTONUP, 0, y << 16 | x);
    }
}

fn notch(visual: bool) -> Option<HWND> {
    let class = if visual { w!("LiteShellNotchVisual") } else { w!("LiteShellNotchInput") };
    unsafe { FindWindowW(class, None).ok() }
}

fn is_shown(hwnd: Option<HWND>) -> bool {
    hwnd.is_some_and(|h| unsafe { IsWindowVisible(h) }.as_bool())
}

fn visible() -> bool {
    is_shown(notch(false))
}

fn height() -> i32 {
    let mut r = RECT::default();
    let _ = unsafe { GetWindowRect(notch(false).unwrap(), &mut r) };
    r.bottom - r.top
}

/// Waits while keeping the dummy window responsive.
fn wait(ms: u64) {
    let end = Instant::now() + Duration::from_millis(ms);
    let mut msg = MSG::default();
    while Instant::now() < end {
        while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
            unsafe { DispatchMessageW(&msg) };
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn create_dummy() -> Result<HWND> {
    unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
    }
    unsafe {
        let instance: HINSTANCE = GetModuleHandleW(None)?.into();
        let class = w!("LiteShellDummy");
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: instance,
            lpszClassName: class,
            hbrBackground: HBRUSH((COLOR_WINDOW.0 + 1) as usize as _),
            ..Default::default()
        });
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_NOACTIVATE,
            class,
            w!("lite-shell notch test"),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            400,
            300,
            None,
            None,
            Some(instance),
            None,
        )?;
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        let _ = UpdateWindow(hwnd);
        Ok(hwnd)
    }
}
