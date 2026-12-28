//! The two notch windows and their behaviour.
//!
//! *Visual* draws everything and lets all clicks through. *Input* is almost
//! invisible, exactly the pill's shape, and receives the clicks. One window
//! cannot do both: `HTTRANSPARENT` never passes a click to another process.

use std::cell::RefCell;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use window_watch::{Change, Rect, Verdict, Watcher, WindowInfo};
use window_watch::{evaluate, is_fullscreen, nearest_free_x, visible_windows};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, Result, w};

use crate::layout::{self, COMPACT_HEIGHT, EXPANDED_HEIGHT, MARGIN};
use crate::media::Media;
use crate::paint::{Painter, Scene};
use crate::state::{Inputs, Presence, presence};
use crate::{Action, Content, Options, TICKS_PER_SECOND};

const INPUT_CLASS: PCWSTR = w!("LiteShellNotchInput");
const VISUAL_CLASS: PCWSTR = w!("LiteShellNotchVisual");
const WM_LAYOUT: u32 = WM_APP + 1;
const WM_MEDIA: u32 = WM_APP + 2;

/// One-shot timers. There are no periodic ones.
const TIMER_DWELL: usize = 1;
const TIMER_LAYOUT: usize = 2;
const TIMER_REVEAL: usize = 3;
const TIMER_PAUSED: usize = 4;
/// Re-armed each second, but only while the seek bar is visible and moving.
const TIMER_SECOND: usize = 5;
const DWELL_MS: u32 = 180;
const LAYOUT_MS: u32 = 50;
const REVEAL_MS: u32 = 5000;

const HOTKEY: i32 = 1;

thread_local! {
    static INNER: RefCell<Option<Inner>> = const { RefCell::new(None) };
}

type Latest = Arc<Mutex<Option<Content>>>;

/// The visible part of the notch, in screen pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Backdrop {
    pub pill: Rect,
    pub radius: f32,
}

type OnBackdrop = Box<dyn Fn(Option<Backdrop>)>;

/// Lives on a thread that pumps messages. One per thread.
pub struct Notch {
    /// False when another app already uses the hotkey.
    pub hotkey_available: bool,
    // Tied to the creating thread.
    _not_send: std::marker::PhantomData<*const ()>,
}

struct Inner {
    options: Options,
    on_action: Box<dyn Fn(Action)>,
    /// Present while someone draws glass behind the notch.
    on_backdrop: Option<OnBackdrop>,
    backdrop: Option<Backdrop>,
    content: Option<Content>,
    /// Paused for so long that the notch has gone away.
    dormant: bool,
    input: HWND,
    visual: HWND,
    /// Made when first needed, and again after the graphics driver was reset.
    painter: Option<Painter>,
    monitor: Rect,
    scale: f32,
    dragging: bool,
    revealed: bool,
    wants_expanded: bool,
    tracking: bool,
    shown: Option<Shown>,
    latest: Option<Latest>,
    _watcher: Watcher,
}

/// What is on screen now, to avoid repeating work.
#[derive(Clone, PartialEq)]
struct Shown {
    pill: Rect,
    expanded: bool,
    clickable: bool,
    glass: bool,
    /// Without the timeline: `second` covers what is visible of it.
    content: Content,
    second: Option<i64>,
}

impl Notch {
    /// Follows whatever the system is playing.
    pub fn with_media(options: Options) -> Result<Self> {
        let latest = Latest::default();
        let target = Arc::new(Mutex::new(0isize));
        let (slot, hwnd) = (latest.clone(), target.clone());
        // Runs on the media thread: leave the news and ring the doorbell.
        let media = Media::start(move |content| {
            *slot.lock().unwrap_or_else(PoisonError::into_inner) = content;
            let hwnd = HWND(*hwnd.lock().unwrap_or_else(PoisonError::into_inner) as _);
            if !hwnd.is_invalid() {
                let _ = unsafe { PostMessageW(Some(hwnd), WM_MEDIA, WPARAM(0), LPARAM(0)) };
            }
        });
        let notch = Self::new(options, move |action| media.send(action))?;
        with_inner(|inner| {
            *target.lock().unwrap_or_else(PoisonError::into_inner) = inner.input.0 as isize;
            inner.latest = Some(latest);
            // In case the first news arrived before the window existed.
            let _ = unsafe { PostMessageW(Some(inner.input), WM_MEDIA, WPARAM(0), LPARAM(0)) };
        });
        Ok(notch)
    }

    pub fn new(options: Options, on_action: impl Fn(Action) + 'static) -> Result<Self> {
        unsafe {
            let instance: HINSTANCE = GetModuleHandleW(None)?.into();
            for (class, proc) in [
                (INPUT_CLASS, input_proc as unsafe extern "system" fn(_, _, _, _) -> _),
                (VISUAL_CLASS, visual_proc),
            ] {
                RegisterClassW(&WNDCLASSW {
                    lpfnWndProc: Some(proc),
                    hInstance: instance,
                    lpszClassName: class,
                    hCursor: LoadCursorW(None, IDC_ARROW)?,
                    ..Default::default()
                });
            }
            let common = WS_EX_LAYERED | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST;
            let create = |ex_style, class| {
                CreateWindowExW(
                    ex_style,
                    class,
                    None,
                    WS_POPUP,
                    0,
                    0,
                    1,
                    1,
                    None,
                    None,
                    Some(instance),
                    None,
                )
            };
            let visual =
                create(common | WS_EX_TRANSPARENT | WS_EX_NOREDIRECTIONBITMAP, VISUAL_CLASS)?;
            let input = create(common, INPUT_CLASS)?;
            SetLayeredWindowAttributes(visual, COLORREF(0), 255, LWA_ALPHA)?;
            // Alpha 0 would let clicks through; 1 is invisible but clickable.
            SetLayeredWindowAttributes(input, COLORREF(0), 1, LWA_ALPHA)?;

            let (monitor, scale) = primary_monitor(input)?;
            let keys = MOD_CONTROL | MOD_ALT | MOD_NOREPEAT;
            let hotkey_available =
                RegisterHotKey(Some(input), HOTKEY, keys, options.hotkey).is_ok();
            INNER.set(Some(Inner {
                options,
                on_action: Box::new(on_action),
                on_backdrop: None,
                backdrop: None,
                content: None,
                dormant: false,
                latest: None,
                input,
                visual,
                painter: None,
                monitor,
                scale,
                dragging: false,
                revealed: false,
                wants_expanded: false,
                tracking: false,
                shown: None,
                _watcher: Watcher::new(input, WM_LAYOUT),
            }));
            Ok(Self { hotkey_available, _not_send: std::marker::PhantomData })
        }
    }

    /// Makes the notch translucent wherever only the desktop is behind it.
    /// The callback must then draw glass there, below all windows. It must not
    /// call back into the notch.
    pub fn set_backdrop(&self, on_backdrop: Option<OnBackdrop>) {
        with_inner(|inner| {
            inner.on_backdrop = on_backdrop;
            inner.backdrop = None;
            inner.refresh();
        });
    }

    pub fn has_backdrop(&self) -> bool {
        let mut result = false;
        with_inner(|inner| result = inner.on_backdrop.is_some());
        result
    }

    /// `None` means no media session, which hides the notch.
    pub fn set_content(&self, content: Option<Content>) {
        with_inner(|inner| {
            inner.set_content(content);
            inner.refresh();
        });
    }
}

impl Drop for Notch {
    fn drop(&mut self) {
        if let Some(inner) = INNER.take() {
            unsafe {
                let _ = UnregisterHotKey(Some(inner.input), HOTKEY);
                let _ = DestroyWindow(inner.input);
                let _ = DestroyWindow(inner.visual);
            }
        }
    }
}

/// Skips the call if we are already inside one: window functions can call back
/// into the window procedure.
fn with_inner(f: impl FnOnce(&mut Inner)) {
    INNER.with(|cell| {
        if let Ok(mut inner) = cell.try_borrow_mut()
            && let Some(inner) = inner.as_mut()
        {
            f(inner);
        }
    });
}

impl Inner {
    fn px(&self, dips: f32) -> i32 {
        (dips * self.scale).round() as i32
    }

    fn width(&self) -> f32 {
        layout::width(self.monitor.width() as f32 / self.scale)
    }

    fn pill(&self, x: i32, y: i32, height: f32) -> Rect {
        Rect::new(x, y, x + self.px(self.width()), y + self.px(height))
    }

    fn set_content(&mut self, content: Option<Content>) {
        let playing = |c: &Option<Content>| c.as_ref().map(|c| c.playing);
        let before = playing(&self.content);
        self.content = content;
        match playing(&self.content) {
            Some(false) if before != Some(false) => {
                let ms = self.options.hide_after_pause.as_millis() as u32;
                self.start_timer(TIMER_PAUSED, ms);
            }
            Some(false) => {}
            _ => {
                self.dormant = false;
                self.stop_timer(TIMER_PAUSED);
            }
        }
    }

    /// Where the notch goes and what it may do there.
    fn place(&self, windows: &[WindowInfo]) -> (Rect, Rect, Verdict) {
        let top = self.monitor.top;
        let centre = self.monitor.left + (self.monitor.width() - self.px(self.width())) / 2;
        let at = |x, y| {
            let (compact, expanded) =
                (self.pill(x, y, COMPACT_HEIGHT), self.pill(x, y, EXPANDED_HEIGHT));
            (compact, expanded, evaluate(compact, expanded, windows))
        };
        if !self.revealed {
            return at(centre, top);
        }
        match nearest_free_x(self.pill(centre, top, EXPANDED_HEIGHT), self.monitor, windows) {
            Some(x) => at(x, top),
            None => at(centre, top + self.px(layout::BELOW_TITLE_BARS)),
        }
    }

    /// Looks at the current windows and shows, moves or hides the notch.
    fn refresh(&mut self) {
        let windows = visible_windows();
        let (compact, expanded_pill, verdict) = self.place(&windows);
        let result = presence(Inputs {
            mode: self.options.mode,
            has_media: self.content.is_some() && (!self.dormant || self.revealed),
            dragging: self.dragging,
            fullscreen: is_fullscreen(self.monitor, &windows),
            verdict,
            revealed: self.revealed,
        });
        let (Presence::Visible { can_expand, clickable }, Some(content)) = (result, &self.content)
        else {
            return self.hide();
        };
        let expanded = self.wants_expanded && can_expand;
        let position = content
            .timeline
            .filter(|_| expanded)
            .map(|t| t.position_at(Instant::now(), content.playing));
        let ticking = position.is_some() && content.playing;
        let pill = if expanded { expanded_pill } else { compact };
        let next = Shown {
            pill,
            expanded,
            clickable,
            // Glass is drawn into the wallpaper, so a window would hide it.
            glass: self.on_backdrop.is_some() && !windows.iter().any(|w| w.rect.intersects(&pill)),
            content: Content { timeline: None, ..content.clone() },
            second: position.map(|p| p / TICKS_PER_SECOND),
        };
        if self.shown.as_ref() != Some(&next) {
            let radius = self.px(radius(expanded)) as f32;
            self.set_backdrop(next.glass.then_some(Backdrop { pill, radius }));
            let mut result = self.show(&next, position);
            if result.is_err() {
                // The graphics driver was reset: start over with a new device.
                // The old painter must go first, as a window can only have one.
                self.shown = None;
                self.painter = None;
                result = self.show(&next, position);
            }
            if result.is_err() {
                return self.hide();
            }
            self.shown = Some(next);
        }
        if ticking {
            self.start_timer(TIMER_SECOND, 1000);
        }
    }

    fn set_backdrop(&mut self, backdrop: Option<Backdrop>) {
        if self.backdrop != backdrop {
            self.backdrop = backdrop;
            if let Some(changed) = &self.on_backdrop {
                changed(backdrop);
            }
        }
    }

    fn show(&mut self, next: &Shown, position: Option<i64>) -> Result<()> {
        let width = self.width();
        let Some(content) = &self.content else { return Ok(()) };
        let (expanded, glass) = (next.expanded, next.glass);
        let painter = match &mut self.painter {
            Some(painter) => painter,
            empty => empty.insert(make_painter(self.visual, self.monitor, self.scale)?),
        };
        painter.draw(&Scene { content, expanded, glass, position, width })?;
        // Only the picture changed: leave the windows alone.
        if self.shown.as_ref().is_some_and(|s| {
            (s.pill, s.expanded, s.clickable) == (next.pill, next.expanded, next.clickable)
        }) {
            return Ok(());
        }
        let Rect { left, top, .. } = next.pill;
        let (width, height) = (next.pill.width(), next.pill.height());
        let radius = self.px(radius(expanded));
        unsafe {
            let flags = SWP_NOACTIVATE | SWP_SHOWWINDOW;
            let (visual_width, visual_height) = visual_size(self.monitor, self.scale);
            SetWindowPos(
                self.visual,
                Some(HWND_TOPMOST),
                left - self.px(MARGIN),
                top,
                visual_width as i32,
                visual_height as i32,
                flags,
            )?;
            if !next.clickable {
                let _ = ShowWindow(self.input, SW_HIDE);
                return Ok(());
            }
            // The system takes ownership of the region. GDI excludes the last
            // row and column of a rounded region, hence the +1.
            let region =
                CreateRoundRectRgn(0, -radius * 2, width + 1, height + 1, radius * 2, radius * 2);
            SetWindowRgn(self.input, Some(region), false);
            SetWindowPos(self.input, Some(HWND_TOPMOST), left, top, width, height, flags)
        }
    }

    fn hide(&mut self) {
        self.wants_expanded = false;
        self.tracking = false;
        self.stop_timer(TIMER_SECOND);
        self.set_backdrop(None);
        if self.shown.take().is_some() {
            if let Some(painter) = &mut self.painter {
                painter.hide();
            }
            unsafe {
                let _ = ShowWindow(self.input, SW_HIDE);
                let _ = ShowWindow(self.visual, SW_HIDE);
            }
        }
    }

    fn stop_revealing(&mut self) {
        self.revealed = false;
        self.wants_expanded = false;
        self.stop_timer(TIMER_REVEAL);
    }

    fn start_timer(&self, id: usize, ms: u32) {
        unsafe { SetTimer(Some(self.input), id, ms, None) };
    }

    fn stop_timer(&self, id: usize) {
        let _ = unsafe { KillTimer(Some(self.input), id) };
    }

    fn on_message(&mut self, msg: u32, wp: WPARAM, lp: LPARAM) {
        match msg {
            WM_LAYOUT => {
                match Change::from_wparam(wp) {
                    Change::DragStarted => {
                        self.dragging = true;
                        return self.hide();
                    }
                    Change::DragEnded | Change::Foreground => self.dragging = false,
                    Change::Layout => {}
                }
                // Restarting the timer merges bursts into one refresh.
                self.start_timer(TIMER_LAYOUT, LAYOUT_MS);
            }
            WM_TIMER => {
                self.stop_timer(wp.0);
                match wp.0 {
                    TIMER_DWELL => self.wants_expanded = true,
                    TIMER_REVEAL => self.stop_revealing(),
                    TIMER_PAUSED => self.dormant = true,
                    _ => {}
                }
                self.refresh();
            }
            WM_MEDIA => {
                let content = self
                    .latest
                    .as_ref()
                    .and_then(|l| l.lock().unwrap_or_else(PoisonError::into_inner).clone());
                self.set_content(content);
                self.refresh();
            }
            WM_MOUSEMOVE => {
                if !self.tracking {
                    self.tracking = true;
                    let mut track = TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: self.input,
                        dwHoverTime: 0,
                    };
                    let _ = unsafe { TrackMouseEvent(&mut track) };
                    self.start_timer(TIMER_DWELL, DWELL_MS);
                }
                self.stop_timer(TIMER_REVEAL);
            }
            WM_MOUSELEAVE => {
                self.tracking = false;
                self.stop_timer(TIMER_DWELL);
                self.stop_revealing();
                self.refresh();
            }
            WM_LBUTTONUP => {
                let x = (lp.0 & 0xFFFF) as i16 as f32 / self.scale;
                let y = (lp.0 >> 16 & 0xFFFF) as i16 as f32 / self.scale;
                let expanded = self.shown.as_ref().is_some_and(|s| s.expanded);
                match layout::hit(expanded, self.width(), x, y) {
                    Some(action) => {
                        let controls = self.content.as_ref().map(|c| c.controls);
                        if controls.is_some_and(|c| layout::is_enabled(action, c)) {
                            (self.on_action)(action);
                        }
                    }
                    None => {
                        self.wants_expanded = true;
                        self.refresh();
                    }
                }
            }
            WM_HOTKEY => {
                if self.revealed {
                    self.stop_revealing();
                } else {
                    self.revealed = true;
                    self.wants_expanded = true;
                    self.start_timer(TIMER_REVEAL, REVEAL_MS);
                }
                self.refresh();
            }
            WM_DISPLAYCHANGE | WM_DPICHANGED => {
                self.hide();
                self.painter = None;
                if let Ok((monitor, scale)) = primary_monitor(self.input) {
                    (self.monitor, self.scale) = (monitor, scale);
                }
                self.start_timer(TIMER_LAYOUT, LAYOUT_MS);
            }
            _ => {}
        }
    }
}

fn radius(expanded: bool) -> f32 {
    if expanded { layout::EXPANDED_RADIUS } else { layout::COMPACT_RADIUS }
}

fn primary_monitor(input: HWND) -> Result<(Rect, f32)> {
    unsafe {
        let monitor = MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY);
        let mut info =
            MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        GetMonitorInfoW(monitor, &mut info).ok()?;
        let r = info.rcMonitor;
        // The window must be on the monitor before its DPI can be read.
        SetWindowPos(input, None, r.left, r.top, 1, 1, SWP_NOACTIVATE | SWP_NOZORDER)?;
        Ok((r.into(), GetDpiForWindow(input).max(96) as f32 / 96.0))
    }
}

/// Large enough for the expanded pill, so the swap chain never needs resizing.
fn visual_size(monitor: Rect, scale: f32) -> (u32, u32) {
    let width = layout::width(monitor.width() as f32 / scale) + MARGIN * 2.0;
    let height = EXPANDED_HEIGHT + MARGIN;
    ((width * scale).round() as u32, (height * scale).round() as u32)
}

fn make_painter(visual: HWND, monitor: Rect, scale: f32) -> Result<Painter> {
    let (width, height) = visual_size(monitor, scale);
    let notch_width = layout::width(monitor.width() as f32 / scale);
    Painter::new(visual, width, height, notch_width, scale)
}

unsafe extern "system" fn input_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        // Clicking the notch must not take focus from the app being used.
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_LAYOUT | WM_MEDIA | WM_TIMER | WM_MOUSEMOVE | WM_MOUSELEAVE | WM_LBUTTONUP
        | WM_HOTKEY | WM_DISPLAYCHANGE | WM_DPICHANGED => {
            with_inner(|inner| inner.on_message(msg, wp, lp));
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

unsafe extern "system" fn visual_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}
