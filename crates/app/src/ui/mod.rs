//! The settings window.
//!
//! It consists of ordinary Windows controls that we only draw ourselves, so
//! the keyboard and screen readers work as in any other program. It exists
//! only while it is open and takes everything it shows from [`app::state`].

mod canvas;
pub mod preview;

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    EnableWindow, GetFocus, IsWindowEnabled, SetFocus,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, HSTRING, PCWSTR, Result, w};

use crate::app::{self, State};
use crate::config::{NotchMode, TaskbarStyle};
use crate::{autostart, dialog, log, shortcut};
use canvas::{Align, Area, Canvas, Font, Palette, Picture, colorref};

const CLASS: PCWSTR = w!("LiteShellSettings");
const WM_REFRESH: u32 = WM_APP + 1;
const WM_PREVIEW: u32 = WM_APP + 2;
const TBM_GETPOS: u32 = WM_USER;
/// Missing from the `windows` crate.
const SS_OWNERDRAW: u32 = 13;
const STYLE: WINDOW_STYLE = WINDOW_STYLE(
    WS_OVERLAPPED.0 | WS_CAPTION.0 | WS_SYSMENU.0 | WS_MINIMIZEBOX.0 | WS_CLIPCHILDREN.0,
);

const WIDTH: f32 = 760.0;
const HEIGHT: f32 = 540.0;
/// Where the pages start, and how wide they are.
const X: f32 = 220.0;
const W: f32 = 516.0;

// Control numbers. 1 and 2 are taken: Windows sends them for Enter and Esc.
const NAV: u16 = 100; // to 103
const EXIT: u16 = 110;
const PREVIEW: u16 = 200;
const FILE: u16 = 201;
const STATUS: u16 = 202;
const CHOOSE: u16 = 203;
const PAUSE: u16 = 204;
const REMOVE: u16 = 205;
const WHEN_COVERED: u16 = 206;
const ON_SAVER: u16 = 207;
const LOCK_SCREEN: u16 = 208;
const TASKBAR: u16 = 300; // to 302
const SLIDER: u16 = 310; // to 313
const VALUE: u16 = 320; // to 323
const NOTCH: u16 = 400; // to 403
const HOTKEY: u16 = 410;
const SECONDS: u16 = 411;
const AUTOSTART: u16 = 500;
const SHORTCUT: u16 = 501;
const SETTINGS_FILE: u16 = 502;
const PROBLEM: u16 = 600;
const LABEL: u16 = 700;

const PAGES: [(&str, &str); 4] = [
    ("Wallpaper", "\u{E91B}"),
    ("Taskbar", "\u{E75B}"),
    ("Notch", "\u{E8D6}"),
    ("General", "\u{E713}"),
];
const STYLES: [TaskbarStyle; 3] = [TaskbarStyle::Normal, TaskbarStyle::Clear, TaskbarStyle::Glass];
const MODES: [NotchMode; 4] =
    [NotchMode::Off, NotchMode::AutoHide, NotchMode::Slim, NotchMode::ClickThrough];

/// Cards behind the controls of each page.
const CARDS: [&[Area]; 4] = [
    &[Area(X, 292.0, W, 168.0)],
    &[Area(X, 72.0, W, 156.0), Area(X, 272.0, W, 176.0)],
    &[Area(X, 72.0, W, 208.0), Area(X, 292.0, W, 104.0)],
    &[Area(X, 72.0, W, 112.0), Area(X, 196.0, W, 60.0)],
];
/// Frames around the text boxes of the notch page.
const FIELDS: [Area; 2] = [Area(652.0, 302.0, 68.0, 32.0), Area(652.0, 354.0, 68.0, 32.0)];

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Nav,
    Button {
        accent: bool,
    },
    /// A full row with a switch on the right.
    Switch,
    /// A full row with a round mark on the left.
    Choice,
    Slider,
    Text {
        font: Font2,
        right: bool,
    },
    Field,
    Preview,
    Problem,
}

#[derive(Clone, Copy, PartialEq)]
enum Font2 {
    Strong,
    Body,
    Small,
}

struct Item {
    id: u16,
    hwnd: HWND,
    /// `None` on every page.
    page: Option<usize>,
    kind: Kind,
    area: Area,
}

type Slot = Arc<Mutex<Option<(PathBuf, Option<Picture>)>>>;

struct Ui {
    hwnd: HWND,
    items: Vec<Item>,
    canvas: Canvas,
    palette: Cell<Palette>,
    scale: Cell<f32>,
    page: Cell<usize>,
    state: RefCell<State>,
    /// The control to return to when the window becomes active again.
    focus: Cell<HWND>,
    field_font: Cell<HFONT>,
    field_back: Cell<HBRUSH>,
    preview_of: RefCell<Option<PathBuf>>,
    picture: RefCell<Option<Picture>>,
    arriving: Slot,
    dialog_open: Cell<bool>,
}

thread_local! {
    static UI: RefCell<Option<Rc<Ui>>> = const { RefCell::new(None) };
}
/// For [`refresh`], which must work while the app is in use.
static WINDOW: AtomicIsize = AtomicIsize::new(0);

fn current() -> Option<Rc<Ui>> {
    UI.with(|ui| ui.try_borrow().ok()?.clone())
}

/// Shows the window, creating it if necessary.
pub fn open() {
    if current().is_none() {
        match Ui::new() {
            Ok(ui) => {
                WINDOW.store(ui.hwnd.0 as isize, Ordering::Relaxed);
                let ui = Rc::new(ui);
                UI.set(Some(ui.clone()));
                ui.layout();
                ui.refresh();
                ui.show_page(0);
            }
            Err(e) => return log::write(&format!("window not opened, {}", e.code())),
        }
    }
    if let Some(ui) = current() {
        unsafe {
            let show = if IsIconic(ui.hwnd).as_bool() { SW_RESTORE } else { SW_SHOW };
            let _ = ShowWindow(ui.hwnd, show);
            let _ = SetForegroundWindow(ui.hwnd);
        }
    }
}

pub fn close() {
    if let Some(ui) = current() {
        unsafe {
            let _ = SetFocus(None); // saves a text box that is being edited
            WINDOW.store(0, Ordering::Relaxed);
            UI.set(None);
            let _ = DestroyWindow(ui.hwnd);
        }
    }
}

/// Tells the window that something has changed. Returns at once.
pub fn refresh() {
    let hwnd = HWND(WINDOW.load(Ordering::Relaxed) as _);
    if !hwnd.is_invalid() {
        let _ = unsafe { PostMessageW(Some(hwnd), WM_REFRESH, WPARAM(0), LPARAM(0)) };
    }
}

/// Tab, arrow keys, Enter and Esc.
pub fn handles(msg: &MSG) -> bool {
    let hwnd = HWND(WINDOW.load(Ordering::Relaxed) as _);
    !hwnd.is_invalid() && unsafe { IsDialogMessageW(hwnd, msg) }.as_bool()
}

impl Ui {
    fn new() -> Result<Self> {
        unsafe {
            let instance: HINSTANCE = GetModuleHandleW(None)?.into();
            let icon =
                |size| LoadIconMetric(Some(instance), PCWSTR(1 as _), size).unwrap_or_default();
            RegisterClassExW(&WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(window_proc),
                hInstance: instance,
                hIcon: icon(LIM_LARGE),
                hIconSm: icon(LIM_SMALL),
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                lpszClassName: CLASS,
                ..Default::default()
            });
            let canvas = Canvas::new()?;

            // On the monitor with the pointer. Its scaling is known only once
            // the window is there.
            let mut pointer = POINT::default();
            let _ = GetCursorPos(&mut pointer);
            let mut monitor =
                MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ =
                GetMonitorInfoW(MonitorFromPoint(pointer, MONITOR_DEFAULTTONEAREST), &mut monitor);
            let work = monitor.rcWork;
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                CLASS,
                w!("lite-shell"),
                STYLE,
                work.left,
                work.top,
                100,
                100,
                None,
                None,
                Some(instance),
                None,
            )?;
            let dpi = crate::test_setting("LITE_SHELL_TEST_DPI")
                .and_then(|dpi| dpi.to_str()?.parse().ok())
                .unwrap_or(GetDpiForWindow(hwnd))
                .max(96);
            let scale = dpi as f32 / 96.0;
            let mut frame = RECT {
                left: 0,
                top: 0,
                right: (WIDTH * scale).round() as i32,
                bottom: (HEIGHT * scale).round() as i32,
            };
            let _ = AdjustWindowRectExForDpi(&mut frame, STYLE, false, Default::default(), dpi);
            let (width, height) = (frame.right - frame.left, frame.bottom - frame.top);
            let _ = SetWindowPos(
                hwnd,
                None,
                // The title bar stays reachable even on a very small screen.
                (work.left + work.right - width) / 2,
                ((work.top + work.bottom - height) / 2).max(work.top),
                width,
                height,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            let items = match create_items(hwnd, instance) {
                Ok(items) => items,
                Err(e) => {
                    let _ = DestroyWindow(hwnd);
                    return Err(e);
                }
            };
            Ok(Self {
                hwnd,
                items,
                canvas,
                palette: Cell::new(Palette::current()),
                scale: Cell::new(scale),
                page: Cell::new(0),
                state: RefCell::default(),
                focus: Cell::default(),
                field_font: Cell::default(),
                field_back: Cell::default(),
                preview_of: RefCell::default(),
                picture: RefCell::default(),
                arriving: Slot::default(),
                dialog_open: Cell::new(false),
            })
        }
    }

    fn item(&self, id: u16) -> &Item {
        self.items.iter().find(|i| i.id == id).expect("every number is in create_items")
    }

    fn send(&self, id: u16, msg: u32, wp: usize, lp: isize) -> isize {
        unsafe { SendMessageW(self.item(id).hwnd, msg, Some(WPARAM(wp)), Some(LPARAM(lp))) }.0
    }

    fn pixels(&self, area: Area) -> RECT {
        let px = |v: f32| (v * self.scale.get()).round() as i32;
        RECT {
            left: px(area.0),
            top: px(area.1),
            right: px(area.0 + area.2),
            bottom: px(area.1 + area.3),
        }
    }

    /// Places everything for the current scaling and colours.
    fn layout(&self) {
        let palette = Palette::current();
        self.palette.set(palette);
        unsafe {
            let dark = BOOL::from(palette.dark);
            let back = colorref(palette.back);
            let size = size_of::<u32>() as u32;
            let _ = DwmSetWindowAttribute(
                self.hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                (&raw const dark).cast(),
                size,
            );
            let _ = DwmSetWindowAttribute(
                self.hwnd,
                DWMWA_CAPTION_COLOR,
                (&raw const back).cast(),
                size,
            );
            for item in &self.items {
                let r = self.pixels(item.area);
                let flags = SWP_NOZORDER | SWP_NOACTIVATE;
                let (width, height) = (r.right - r.left, r.bottom - r.top);
                let _ = SetWindowPos(item.hwnd, None, r.left, r.top, width, height, flags);
            }
            let font = CreateFontW(
                -(14.0 * self.scale.get()).round() as i32,
                0,
                0,
                0,
                FW_NORMAL.0 as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                CLEARTYPE_QUALITY,
                0,
                w!("Segoe UI Variable Text"),
            );
            for id in [HOTKEY, SECONDS] {
                self.send(id, WM_SETFONT, font.0 as usize, 0);
            }
            let _ = DeleteObject(self.field_font.replace(font).into());
            let brush = CreateSolidBrush(colorref(palette.control));
            let _ = DeleteObject(self.field_back.replace(brush).into());
            self.redraw();
        }
    }

    fn redraw(&self) {
        let all = RDW_INVALIDATE | RDW_ALLCHILDREN;
        let _ = unsafe { RedrawWindow(Some(self.hwnd), None, None, all) };
    }

    fn show_page(&self, page: usize) {
        self.page.set(page);
        for item in &self.items {
            if let Some(on) = item.page {
                let _ =
                    unsafe { ShowWindow(item.hwnd, if on == page { SW_SHOW } else { SW_HIDE }) };
            }
        }
        self.show_problem();
        self.redraw();
    }

    fn show_problem(&self) {
        let problem = self.state.borrow().problems[self.page.get()].clone();
        let shown = if problem.is_some() { SW_SHOW } else { SW_HIDE };
        self.set_text(PROBLEM, problem.as_deref().unwrap_or_default());
        let _ = unsafe { ShowWindow(self.item(PROBLEM).hwnd, shown) };
    }

    fn set_text(&self, id: u16, text: &str) {
        let hwnd = self.item(id).hwnd;
        if window_text(hwnd) != text {
            unsafe {
                let _ = SetWindowTextW(hwnd, &HSTRING::from(text));
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
        }
    }

    fn check(&self, id: u16, on: bool) {
        self.send(id, BM_SETCHECK, on as usize, 0);
    }

    fn is_checked(&self, id: u16) -> bool {
        self.send(id, BM_GETCHECK, 0, 0) == BST_CHECKED.0 as isize
    }

    /// Brings every control in line with the app.
    fn refresh(&self) {
        let state = app::state();
        let config = state.config.clone();
        let file = config.wallpaper.file.clone();
        *self.state.borrow_mut() = state.clone();

        let name = file.as_ref().and_then(|f| f.file_name()).map(|n| n.to_string_lossy());
        self.set_text(FILE, name.as_deref().unwrap_or("No live wallpaper"));
        let still = file.as_ref().is_some_and(|f| engine_wallpaper::is_still(f));
        self.set_text(
            STATUS,
            match () {
                _ if file.is_none() => "Windows shows its own picture",
                _ if state.problems[0].is_some() && !state.showing => "Not shown",
                _ if !state.showing => "Opening",
                _ if still => "On your desktop",
                _ if state.paused_by_user => "Paused",
                _ if state.paused => "Paused while not needed",
                _ => "On your desktop",
            },
        );
        self.set_text(PAUSE, if state.paused_by_user { "Resume" } else { "Pause" });
        for (id, usable) in [(PAUSE, file.is_some() && !still), (REMOVE, file.is_some())] {
            let _ = unsafe { EnableWindow(self.item(id).hwnd, usable) };
        }
        self.check(WHEN_COVERED, config.wallpaper.pause_when_covered);
        self.check(ON_SAVER, config.wallpaper.pause_on_battery_saver);
        self.check(LOCK_SCREEN, config.wallpaper.lock_screen);
        for (i, style) in STYLES.iter().enumerate() {
            self.check(TASKBAR + i as u16, config.taskbar.style == *style);
        }
        let glass = &config.glass;
        for (i, value) in [glass.blur, glass.tint, glass.rim, glass.refraction].iter().enumerate() {
            let percent = (value * 100.0).round() as isize;
            if self.send(SLIDER + i as u16, TBM_GETPOS, 0, 0) != percent {
                self.send(SLIDER + i as u16, TBM_SETPOS, 1, percent);
            }
            self.set_text(VALUE + i as u16, &format!("{percent}%"));
        }
        for (i, mode) in MODES.iter().enumerate() {
            self.check(NOTCH + i as u16, config.notch.mode == *mode);
        }
        for (id, text) in [
            (HOTKEY, config.notch.hotkey.clone()),
            (SECONDS, config.notch.hide_after_pause_seconds.to_string()),
        ] {
            if unsafe { GetFocus() } != self.item(id).hwnd {
                self.set_text(id, &text);
            }
        }
        self.check(AUTOSTART, autostart::is_enabled());
        self.check(SHORTCUT, shortcut::exists());
        self.show_problem();
        for i in 0..PAGES.len() {
            self.check(NAV + i as u16, i == self.page.get());
            let _ = unsafe { InvalidateRect(Some(self.item(NAV + i as u16).hwnd), None, false) };
        }
        self.load_preview(file.or_else(preview::windows_wallpaper));
        let _ = unsafe { InvalidateRect(Some(self.item(PREVIEW).hwnd), None, false) };
    }

    fn load_preview(&self, path: Option<PathBuf>) {
        if *self.preview_of.borrow() == path {
            return;
        }
        *self.preview_of.borrow_mut() = path.clone();
        self.picture.take();
        if let Some(path) = path {
            let (slot, hwnd) = (self.arriving.clone(), self.hwnd.0 as isize);
            preview::load(path.clone(), move |picture| {
                *slot.lock().unwrap_or_else(PoisonError::into_inner) = Some((path, picture));
                let hwnd = HWND(hwnd as _);
                let _ = unsafe { PostMessageW(Some(hwnd), WM_PREVIEW, WPARAM(0), LPARAM(0)) };
            });
        }
    }

    fn on_preview(&self) {
        let arrived = self.arriving.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some((path, picture)) = arrived
            && Some(&path) == self.preview_of.borrow().as_ref()
        {
            *self.picture.borrow_mut() = picture;
            let _ = unsafe { InvalidateRect(Some(self.item(PREVIEW).hwnd), None, false) };
        }
    }

    // ---- what the user does

    fn on_command(&self, id: u16, code: u32) {
        match (id, code) {
            (1, _) => self.save_seconds(),
            (2, _) => close(),
            (HOTKEY, EN_CHANGE) => self.save_hotkey(),
            (HOTKEY | SECONDS, EN_SETFOCUS) => {
                // Selected, so that typing replaces it. Posted, because the
                // mouse click that brought us here would undo it.
                let (all, hwnd) = (LPARAM(-1), self.item(id).hwnd);
                let _ = unsafe { PostMessageW(Some(hwnd), EM_SETSEL, WPARAM(0), all) };
                self.redraw_fields();
            }
            (HOTKEY | SECONDS, EN_KILLFOCUS) => {
                self.save_seconds();
                self.redraw_fields();
                refresh();
            }
            (_, BN_CLICKED) => self.on_click(id),
            _ => {}
        }
    }

    fn redraw_fields(&self) {
        for field in FIELDS {
            let _ = unsafe { InvalidateRect(Some(self.hwnd), Some(&self.pixels(field)), false) };
        }
    }

    fn on_click(&self, id: u16) {
        match id {
            _ if (NAV..NAV + 4).contains(&id) => self.show_page((id - NAV) as usize),
            EXIT => app::exit(),
            CHOOSE => self.choose(),
            PAUSE => app::toggle_pause(),
            REMOVE => app::change(|c| c.wallpaper.file = None),
            WHEN_COVERED => {
                let on = self.is_checked(id);
                app::change(|c| c.wallpaper.pause_when_covered = on);
            }
            ON_SAVER => {
                let on = self.is_checked(id);
                app::change(|c| c.wallpaper.pause_on_battery_saver = on);
            }
            LOCK_SCREEN => {
                let on = self.is_checked(id);
                app::change(|c| c.wallpaper.lock_screen = on);
            }
            _ if (TASKBAR..TASKBAR + 3).contains(&id) => {
                app::change(|c| c.taskbar.style = STYLES[(id - TASKBAR) as usize]);
            }
            _ if (NOTCH..NOTCH + 4).contains(&id) => {
                app::change(|c| c.notch.mode = MODES[(id - NOTCH) as usize]);
            }
            AUTOSTART => app::set_autostart(self.is_checked(id)),
            SHORTCUT => app::set_shortcut(self.is_checked(id)),
            SETTINGS_FILE => app::open_settings_file(),
            _ => {}
        }
        refresh();
    }

    fn choose(&self) {
        if self.dialog_open.replace(true) {
            return;
        }
        match dialog::choose_file(self.hwnd) {
            Ok(Some(path)) => app::set_wallpaper(path),
            Ok(None) => {}
            Err(e) => log::write(&format!("file dialog failed, {}", e.code())),
        }
        self.dialog_open.set(false);
    }

    fn save_hotkey(&self) {
        let text = window_text(self.item(HOTKEY).hwnd).to_ascii_uppercase();
        let usable = text.len() == 1 && text.as_bytes()[0].is_ascii_alphanumeric();
        if usable && text != self.state.borrow().config.notch.hotkey {
            app::change(|c| c.notch.hotkey = text);
        }
    }

    fn save_seconds(&self) {
        let old = self.state.borrow().config.notch.hide_after_pause_seconds;
        if let Ok(seconds) = window_text(self.item(SECONDS).hwnd).parse::<u32>() {
            let seconds = seconds.clamp(1, 24 * 3600);
            if seconds != old {
                app::change(|c| c.notch.hide_after_pause_seconds = seconds);
            }
        }
    }

    fn on_slider(&self, finished: bool) {
        let value = |i: u16| self.send(SLIDER + i, TBM_GETPOS, 0, 0) as f32 / 100.0;
        let glass = crate::config::Glass {
            blur: value(0),
            tint: value(1),
            rim: value(2),
            refraction: value(3),
        };
        for i in 0..4 {
            self.set_text(VALUE + i, &format!("{:.0}%", value(i) * 100.0));
        }
        if finished {
            app::change(|c| c.glass = glass);
        } else {
            app::try_glass(glass);
        }
    }

    // ---- drawing

    fn paint(&self) {
        let mut paint = PAINTSTRUCT::default();
        let hdc = unsafe { BeginPaint(self.hwnd, &mut paint) };
        let (p, page) = (self.palette.get(), self.page.get());
        let mut area = RECT::default();
        let _ = unsafe { GetClientRect(self.hwnd, &mut area) };
        self.canvas.paint(hdc, area, self.scale.get(), p.back, |c| {
            c.text(
                "lite-shell",
                Font::Strong,
                Area(22.0, 18.0, 160.0, 28.0),
                Align::Left,
                false,
                p.text,
            );
            c.text(PAGES[page].0, Font::Title, Area(X, 20.0, W, 36.0), Align::Left, false, p.text);
            for card in CARDS[page] {
                c.fill(*card, 8.0, p.card);
                c.outline(*card, 8.0, 1.0, p.line);
            }
            if page == 2 {
                for (field, id) in FIELDS.iter().zip([HOTKEY, SECONDS]) {
                    let active = unsafe { GetFocus() } == self.item(id).hwnd;
                    let (width, color) = if active { (2.0, p.accent) } else { (1.0, p.line) };
                    c.fill(*field, 4.0, p.control);
                    c.outline(*field, 4.0, width, color);
                }
            }
        });
        let _ = unsafe { EndPaint(self.hwnd, &paint) };
    }

    /// What is behind a control.
    fn back(&self, item: &Item) -> canvas::Color {
        let p = self.palette.get();
        let on_card =
            item.page.is_some_and(|page| CARDS[page].iter().any(|c| c.contains(item.area)));
        if on_card { p.card } else { p.back }
    }

    fn draw_item(&self, item: &Item, hdc: HDC, hot: bool, pressed: bool) {
        let mut client = RECT::default();
        let hidden_cues = unsafe {
            let _ = GetClientRect(item.hwnd, &mut client);
            SendMessageW(item.hwnd, WM_QUERYUISTATE, None, None).0 as u32 & UISF_HIDEFOCUS != 0
        };
        let focused = unsafe { GetFocus() } == item.hwnd && !hidden_cues;
        let enabled = unsafe { IsWindowEnabled(item.hwnd) }.as_bool();
        let p = self.palette.get();
        let text = window_text(item.hwnd);
        let (title, detail) = text.split_once('\n').unwrap_or((&text, ""));
        let ink = if enabled { p.text } else { canvas::fade(p.text, 0.4) };
        let all = Area(0.0, 0.0, item.area.2, item.area.3);
        let checked = || self.is_checked(item.id);
        let highlight = if pressed { p.line } else { p.hot };
        self.canvas.paint(hdc, client, self.scale.get(), self.back(item), |c| {
            match item.kind {
                Kind::Nav => {
                    let (index, on) = ((item.id - NAV) as usize, checked());
                    if on || hot {
                        c.fill(all, 5.0, if on { p.control } else { highlight });
                    }
                    if on {
                        c.fill(Area(0.0, 12.0, 3.0, 16.0), 1.5, p.accent);
                    }
                    let icon = Area(10.0, 0.0, 24.0, all.3);
                    c.text(PAGES[index].1, Font::Icon, icon, Align::Center, false, ink);
                    let label = Area(44.0, 0.0, all.2 - 64.0, all.3);
                    c.text(title, Font::Body, label, Align::Left, false, ink);
                    if self.state.borrow().problems[index].is_some() {
                        c.circle(all.2 - 14.0, all.3 / 2.0, 4.0, canvas::rgb(0xF7A823));
                    }
                }
                Kind::Button { accent } => {
                    let accent = accent && enabled;
                    let color = match (accent, pressed || hot) {
                        (true, false) => p.accent,
                        (true, true) => canvas::fade(p.accent, 0.85),
                        (false, false) => p.control,
                        (false, true) => highlight,
                    };
                    c.fill(all, 5.0, color);
                    if !accent {
                        c.outline(all, 5.0, 1.0, p.line);
                    }
                    let ink = if accent { p.on_accent } else { ink };
                    c.text(title, Font::Body, all, Align::Center, false, ink);
                }
                Kind::Switch | Kind::Choice => {
                    if hot {
                        c.fill(all, 5.0, highlight);
                    }
                    let (on, middle) = (checked(), all.3 / 2.0);
                    let left = if item.kind == Kind::Switch {
                        let track = Area(all.2 - 54.0, middle - 10.0, 40.0, 20.0);
                        if on {
                            c.fill(track, 10.0, p.accent);
                            c.circle(track.0 + 30.0, middle, 6.5, p.on_accent);
                        } else {
                            c.outline(track, 10.0, 1.0, p.dim);
                            c.circle(track.0 + 10.0, middle, 6.0, p.dim);
                        }
                        12.0
                    } else {
                        if on {
                            c.circle(22.0, middle, 10.0, p.accent);
                            c.circle(22.0, middle, 4.5, p.on_accent);
                        } else {
                            c.outline(Area(12.0, middle - 10.0, 20.0, 20.0), 10.0, 1.0, p.dim);
                        }
                        46.0
                    };
                    let width = all.2 - left - if item.kind == Kind::Switch { 66.0 } else { 8.0 };
                    let line = |y| Area(left, y, width, 20.0);
                    c.text(title, Font::Body, line(middle - 19.0), Align::Left, false, ink);
                    c.text(detail, Font::Small, line(middle), Align::Left, false, p.dim);
                }
                Kind::Slider => {
                    let mut thumb = RECT::default();
                    let lp = LPARAM(&raw mut thumb as isize);
                    unsafe { SendMessageW(item.hwnd, TBM_GETTHUMBRECT, None, Some(lp)) };
                    let x = (thumb.left + thumb.right) as f32 / 2.0 / self.scale.get();
                    let middle = all.3 / 2.0;
                    c.fill(
                        Area(8.0, middle - 2.0, all.2 - 16.0, 4.0),
                        2.0,
                        canvas::fade(p.dim, 0.6),
                    );
                    c.fill(Area(8.0, middle - 2.0, (x - 8.0).max(0.0), 4.0), 2.0, p.accent);
                    c.circle(
                        x,
                        middle,
                        9.0,
                        if p.dark { canvas::rgb(0x454545) } else { p.control },
                    );
                    c.outline(Area(x - 9.0, middle - 9.0, 18.0, 18.0), 9.0, 1.0, p.line);
                    c.circle(x, middle, if hot || pressed { 6.5 } else { 5.0 }, p.accent);
                }
                Kind::Text { font, right } => {
                    let (font, color) = match font {
                        Font2::Strong => (Font::Strong, p.text),
                        Font2::Body => (Font::Body, p.text),
                        Font2::Small => (Font::Small, p.dim),
                    };
                    let align = if right { Align::Right } else { Align::Left };
                    c.text(&text, font, all, align, all.3 > 24.0, color);
                }
                Kind::Preview => {
                    let picture = self.picture.borrow();
                    let config = &self.state.borrow().config;
                    preview::draw(c, &p, all, picture.as_ref(), config);
                }
                Kind::Problem => {
                    c.fill(all, 6.0, p.warning);
                    c.outline(all, 6.0, 1.0, p.line);
                    let icon = Area(8.0, 0.0, 28.0, all.3);
                    c.text("\u{E7BA}", Font::Icon, icon, Align::Center, false, p.text);
                    let label = Area(44.0, 2.0, all.2 - 56.0, all.3 - 4.0);
                    c.text(&text, Font::Small, label, Align::Left, true, p.text);
                }
                Kind::Field => {}
            }
            if focused {
                c.outline(all, 5.0, 2.0, p.text);
            }
        });
    }
}

impl Drop for Ui {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.field_font.get().into());
            let _ = DeleteObject(self.field_back.get().into());
        }
    }
}

fn window_text(hwnd: HWND) -> String {
    let mut buffer = vec![0u16; unsafe { GetWindowTextLengthW(hwnd) } as usize + 1];
    let length = unsafe { GetWindowTextW(hwnd, &mut buffer) } as usize;
    String::from_utf16_lossy(&buffer[..length])
}

/// The order here is the order of the Tab key. A text just before a slider or
/// text box is its name for screen readers. After a line break follows the
/// description.
fn create_items(parent: HWND, instance: HINSTANCE) -> Result<Vec<Item>> {
    const TEXT: Kind = Kind::Text { font: Font2::Body, right: false };
    const SMALL: Kind = Kind::Text { font: Font2::Small, right: false };
    const PERCENT: Kind = Kind::Text { font: Font2::Body, right: true };
    let mut items: Vec<Item> = Vec::new();
    let mut add =
        |page: Option<usize>, id: u16, kind: Kind, area: Area, text: &str| -> Result<()> {
            let (class, style, stop) = match kind {
                Kind::Nav | Kind::Choice => (w!("BUTTON"), BS_AUTORADIOBUTTON as u32, true),
                Kind::Button { .. } => (w!("BUTTON"), BS_PUSHBUTTON as u32, true),
                Kind::Switch => (w!("BUTTON"), BS_AUTOCHECKBOX as u32, true),
                Kind::Slider => (TRACKBAR_CLASSW, TBS_NOTICKS | TBS_BOTH, true),
                Kind::Field if id == SECONDS => (w!("EDIT"), (ES_CENTER | ES_NUMBER) as u32, true),
                Kind::Field => (w!("EDIT"), (ES_CENTER | ES_UPPERCASE) as u32, true),
                _ => (w!("STATIC"), SS_OWNERDRAW, false),
            };
            // The arrow keys move within a group. Only its first member may start one.
            let continues = matches!(kind, Kind::Nav | Kind::Choice)
                && items.last().is_some_and(|last| last.kind == kind);
            let mut style = WS_CHILD | WINDOW_STYLE(style);
            if !continues {
                style |= WS_GROUP;
            }
            if stop && !continues {
                style |= WS_TABSTOP;
            }
            if page.is_none() && kind != Kind::Problem {
                style |= WS_VISIBLE;
            }
            let hwnd = unsafe {
                CreateWindowExW(
                    Default::default(),
                    class,
                    &HSTRING::from(text),
                    style,
                    0,
                    0,
                    10,
                    10,
                    Some(parent),
                    Some(HMENU(id as usize as _)),
                    Some(instance),
                    None,
                )?
            };
            items.push(Item { id, hwnd, page, kind, area });
            Ok(())
        };

    for (i, (name, _)) in PAGES.iter().enumerate() {
        let area = Area(8.0, 60.0 + 44.0 * i as f32, 184.0, 40.0);
        add(None, NAV + i as u16, Kind::Nav, area, name)?;
    }

    let page = Some(0);
    let (x, width) = (560.0, 176.0);
    add(page, PREVIEW, Kind::Preview, Area(X, 72.0, 320.0, 200.0), "Preview of the desktop")?;
    let strong = Kind::Text { font: Font2::Strong, right: false };
    add(page, FILE, strong, Area(x, 72.0, width, 40.0), "")?;
    add(page, STATUS, SMALL, Area(x, 114.0, width, 20.0), "")?;
    let accent = Kind::Button { accent: true };
    let plain = Kind::Button { accent: false };
    add(page, CHOOSE, accent, Area(x, 152.0, width, 34.0), "Choose wallpaper...")?;
    add(page, PAUSE, plain, Area(x, 194.0, width, 34.0), "Pause")?;
    add(page, REMOVE, plain, Area(x, 236.0, width, 34.0), "Remove")?;
    let row = |y| Area(X + 4.0, y, W - 8.0, 52.0);
    add(
        page,
        WHEN_COVERED,
        Kind::Switch,
        row(294.0),
        "Pause while covered\nSaves power when windows hide the whole desktop",
    )?;
    add(
        page,
        ON_SAVER,
        Kind::Switch,
        row(350.0),
        "Pause on battery saver\nUntil Windows turns battery saver off again",
    )?;
    add(
        page,
        LOCK_SCREEN,
        Kind::Switch,
        row(406.0),
        "Use on the lock screen too\nA still picture. Turning this off brings back the previous one.",
    )?;

    let page = Some(1);
    for (i, text) in [
        "Normal\nThe taskbar as Windows draws it",
        "Clear\nNo background at all",
        "Glass\nBlurs the wallpaper beneath it. Needs a live wallpaper.",
    ]
    .iter()
    .enumerate()
    {
        add(
            page,
            TASKBAR + i as u16,
            Kind::Choice,
            Area(X + 4.0, 76.0 + 50.0 * i as f32, W - 8.0, 48.0),
            text,
        )?;
    }
    add(page, LABEL, strong, Area(X, 240.0, W, 24.0), "Glass of the taskbar and notch")?;
    for (i, name) in ["Blur", "Darkness", "Bright edge", "Refraction"].iter().enumerate() {
        let (n, y) = (i as u16, 277.0 + 42.0 * i as f32);
        add(page, LABEL + 1 + n, TEXT, Area(X + 16.0, y + 8.0, 110.0, 24.0), name)?;
        add(page, SLIDER + n, Kind::Slider, Area(X + 130.0, y + 4.0, 310.0, 32.0), name)?;
        add(page, VALUE + n, PERCENT, Area(X + 446.0, y + 8.0, 54.0, 24.0), "")?;
    }

    let page = Some(2);
    for (i, text) in [
        "Off\nNo notch",
        "Hide behind windows\nAppears on the desktop, or when you press the shortcut",
        "Always visible\nMay cover browser tabs, but never a window's buttons",
        "Visible, clicks pass through\nPress the shortcut to use its buttons",
    ]
    .iter()
    .enumerate()
    {
        add(
            page,
            NOTCH + i as u16,
            Kind::Choice,
            Area(X + 4.0, 76.0 + 50.0 * i as f32, W - 8.0, 48.0),
            text,
        )?;
    }
    let field = |area: Area| Area(area.0 + 6.0, area.1 + 6.0, area.2 - 12.0, 20.0);
    let label = |y| Area(X + 16.0, y, 400.0, 24.0);
    add(page, LABEL + 5, TEXT, label(306.0), "Shortcut that shows the notch: Ctrl + Alt +")?;
    add(page, HOTKEY, Kind::Field, field(FIELDS[0]), "")?;
    add(page, LABEL + 6, TEXT, label(358.0), "Seconds until it hides after you pause")?;
    add(page, SECONDS, Kind::Field, field(FIELDS[1]), "")?;

    let page = Some(3);
    add(
        page,
        AUTOSTART,
        Kind::Switch,
        row(74.0),
        "Start with Windows\nIn the background, without this window",
    )?;
    add(
        page,
        SHORTCUT,
        Kind::Switch,
        row(130.0),
        "Show in the Start menu\nSo you can open this window again by searching",
    )?;
    add(
        page,
        LABEL + 7,
        TEXT,
        Area(X + 16.0, 214.0, 300.0, 24.0),
        "All settings are kept in one file",
    )?;
    add(page, SETTINGS_FILE, plain, Area(X + W - 136.0, 209.0, 124.0, 34.0), "Open file")?;
    let version = concat!("lite-shell ", env!("CARGO_PKG_VERSION"));
    add(page, LABEL + 8, SMALL, Area(X, 266.0, W, 20.0), version)?;

    add(None, PROBLEM, Kind::Problem, Area(X, 474.0, W, 46.0), "")?;
    add(
        None,
        LABEL + 9,
        SMALL,
        Area(22.0, 424.0, 164.0, 52.0),
        "Closing this window leaves lite-shell running.",
    )?;
    add(None, EXIT, plain, Area(16.0, 486.0, 168.0, 34.0), "Exit lite-shell")?;

    unsafe {
        for item in &items {
            let send =
                |msg, wp, lp| SendMessageW(item.hwnd, msg, Some(WPARAM(wp)), Some(LPARAM(lp)));
            match item.id {
                HOTKEY => send(EM_LIMITTEXT, 1, 0),
                SECONDS => send(EM_LIMITTEXT, 5, 0),
                _ if item.kind == Kind::Slider => {
                    send(TBM_SETRANGE, 0, 100 << 16);
                    send(TBM_SETPAGESIZE, 0, 10)
                }
                _ => continue,
            };
        }
    }
    Ok(items)
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let default = || unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
    // Messages also arrive before the window is ready and after it has closed.
    let Some(ui) = current().filter(|ui| ui.hwnd == hwnd) else { return default() };
    match msg {
        WM_PAINT => ui.paint(),
        WM_ERASEBKGND => return LRESULT(1),
        WM_REFRESH => ui.refresh(),
        WM_PREVIEW => ui.on_preview(),
        WM_CLOSE => close(),
        WM_COMMAND => ui.on_command(wp.0 as u16, (wp.0 >> 16) as u32 & 0xFFFF),
        WM_HSCROLL => ui.on_slider(wp.0 as u32 & 0xFFFF == TB_ENDTRACK),
        WM_ACTIVATE => {
            if wp.0 & 0xFFFF == 0 {
                ui.focus.set(unsafe { GetFocus() });
            } else {
                app::reload_if_changed();
            }
            return default();
        }
        WM_SETFOCUS => {
            let last = ui.focus.get();
            let first = ui.item(NAV + ui.page.get() as u16).hwnd;
            let _ = unsafe { SetFocus(Some(if last.is_invalid() { first } else { last })) };
        }
        WM_NOTIFY => {
            let header = unsafe { &*(lp.0 as *const NMHDR) };
            if header.code == NM_CUSTOMDRAW
                && let Some(item) = ui.items.iter().find(|i| i.hwnd == header.hwndFrom)
            {
                let draw = unsafe { &*(lp.0 as *const NMCUSTOMDRAW) };
                // Buttons ask before erasing, sliders only before painting.
                if draw.dwDrawStage == CDDS_PREERASE || draw.dwDrawStage == CDDS_PREPAINT {
                    let is = |flag: NMCUSTOMDRAW_DRAW_STATE_FLAGS| draw.uItemState.0 & flag.0 != 0;
                    ui.draw_item(item, draw.hdc, is(CDIS_HOT), is(CDIS_SELECTED));
                }
                return LRESULT(CDRF_SKIPDEFAULT as isize);
            }
        }
        WM_DRAWITEM => {
            let draw = unsafe { &*(lp.0 as *const DRAWITEMSTRUCT) };
            if let Some(item) = ui.items.iter().find(|i| i.hwnd == draw.hwndItem) {
                ui.draw_item(item, draw.hDC, false, false);
            }
            return LRESULT(1);
        }
        WM_CTLCOLOREDIT => {
            let (p, hdc) = (ui.palette.get(), HDC(wp.0 as _));
            unsafe {
                SetTextColor(hdc, colorref(p.text));
                SetBkColor(hdc, colorref(p.control));
            }
            return LRESULT(ui.field_back.get().0 as isize);
        }
        WM_DPICHANGED => {
            ui.scale.set((wp.0 as u32 & 0xFFFF).max(96) as f32 / 96.0);
            let r = unsafe { *(lp.0 as *const RECT) };
            let (width, height) = (r.right - r.left, r.bottom - r.top);
            let flags = SWP_NOZORDER | SWP_NOACTIVATE;
            let _ = unsafe { SetWindowPos(hwnd, None, r.left, r.top, width, height, flags) };
            ui.layout();
        }
        WM_SETTINGCHANGE | WM_SYSCOLORCHANGE | WM_DWMCOLORIZATIONCOLORCHANGED => {
            ui.layout();
            refresh();
        }
        _ => return default(),
    }
    LRESULT(0)
}
