//! Connects settings, wallpaper, notch and taskbar.
//!
//! Everything here runs on the main thread. The window procedure only turns
//! system messages into posted ones or timers, so nothing is handled while
//! [`App`] is already in use, and the settings window and its dialogs never hold on to it.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use engine_notch::{Backdrop, Mode, Notch, Options};
use engine_wallpaper::{Bounds, Notice, Region, Source, Wallpaper};
use window_watch::{Rect, Watcher, is_covered, visible_windows};
use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{FOLDERID_System, ShellExecuteW};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Error, HSTRING, PCWSTR, Result, w};

use crate::conditions::Conditions;
use crate::config::{Config, Glass, NotchMode, TaskbarStyle};
use crate::monitors::{Monitor, monitors, taskbars};
use crate::{autostart, lockscreen, log, shortcut, taskbar, ui};

pub const CLASS: PCWSTR =
    if cfg!(feature = "test-instance") { w!("LiteShellAppTest") } else { w!("LiteShellApp") };
/// Sent by a second copy of the program: show the window.
pub const WM_OPEN: u32 = WM_APP + 1;
pub const WM_RELOAD: u32 = WM_APP + 2;
const WM_WINDOWS: u32 = WM_APP + 4;
const WM_CONDITION: u32 = WM_APP + 5;
const WM_MAIL: u32 = WM_APP + 6;
const WM_GLASS: u32 = WM_APP + 7;
const WM_EXPLORER: u32 = WM_APP + 8;
/// A drive or other device was connected.
const WM_DEVICE: u32 = WM_APP + 9;
const DEVICE_ARRIVED: usize = 0x8000; // DBT_DEVICEARRIVAL

/// One-shot timers that merge bursts of events. There are no periodic ones.
const TIMER_WINDOWS: usize = 1;
const TIMER_SCREENS: usize = 2;
const TIMER_TASKBAR: usize = 3;
const WINDOWS_MS: u32 = 250;
const SCREENS_MS: u32 = 500;

const RELEASE_AFTER: Duration = Duration::from_secs(30);
/// A new Explorer needs a moment before its taskbar can be changed.
const TASKBAR_RETRY_MS: u32 = 3000;
/// Explorer is creating the button of our window when we start. Attaching at the
/// same time may have crashed it once.
const TASKBAR_START_MS: u32 = 1500;
const TASKBAR_ATTEMPTS: u32 = 4;
/// If Explorer ends this soon after a change, we assume that we caused it.
const SUSPICIOUS: Duration = Duration::from_secs(30);

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

/// The number Windows chose for the "TaskbarCreated" message.
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);

/// News from other threads, collected here and announced with `WM_MAIL`.
enum Mail {
    /// The number identifies the wallpaper.
    Wallpaper(u32, Notice),
    Taskbar(Result<taskbar::Session>),
    LockScreen(Result<()>),
}

#[derive(Clone)]
struct Mailbox {
    hwnd: isize,
    mail: Arc<Mutex<Vec<Mail>>>,
}

impl Mailbox {
    fn send(&self, mail: Mail) {
        self.mail.lock().unwrap_or_else(PoisonError::into_inner).push(mail);
        post(HWND(self.hwnd as _), WM_MAIL, 0, 0);
    }

    fn take(&self) -> Vec<Mail> {
        std::mem::take(&mut self.mail.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

struct Screen {
    id: u32,
    monitor: Monitor,
    wallpaper: Wallpaper,
    showing: bool,
    paused: bool,
    /// The file could not be opened. The drive may not be ready yet.
    failed: bool,
}

/// The parts of the program that can have a problem, in the order of the
/// pages in the settings window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Topic {
    Wallpaper,
    Taskbar,
    Notch,
    General,
}

/// What the settings window shows.
#[derive(Clone, Default)]
pub struct State {
    pub config: Config,
    pub paused_by_user: bool,
    pub showing: bool,
    pub paused: bool,
    pub problems: [Option<String>; 4],
}

struct App {
    hwnd: HWND,
    data_dir: PathBuf,
    config: Config,
    /// When the settings file was last changed, as far as we know.
    saved_at: Option<SystemTime>,
    problems: [Option<String>; 4],
    mailbox: Mailbox,
    conditions: Conditions,
    paused_by_user: bool,

    screens: Vec<Screen>,
    source: Option<Source>,
    /// Top-left of all monitors together. Wallpaper windows are placed
    /// relative to it.
    origin: (i32, i32),
    /// The desktop refused a wallpaper, so do not keep trying.
    blocked: bool,
    next_id: u32,

    /// Only while it is needed.
    lock_screen: Option<lockscreen::Worker>,
    lock_screen_problem: Option<String>,

    notch: Option<Notch>,
    backdrop: Rc<Cell<Option<Backdrop>>>,

    explorer: u32,
    session: Option<taskbar::Session>,
    /// An attempt is under way. Never two at once: they would undo each other.
    applying: bool,
    attempts_left: u32,
    /// When styling last began, and in which Explorer process.
    styled: Option<(Instant, u32)>,

    _watcher: Watcher,
}

fn post(hwnd: HWND, msg: u32, wp: usize, lp: isize) {
    let _ = unsafe { PostMessageW(Some(hwnd), msg, WPARAM(wp), LPARAM(lp)) };
}

fn with_app<T>(f: impl FnOnce(&mut App) -> T) -> Option<T> {
    APP.with(|app| app.try_borrow_mut().ok()?.as_mut().map(f))
}

/// Runs until the user exits.
pub fn run(data_dir: PathBuf, show_window: bool) -> Result<()> {
    unsafe {
        let instance: HINSTANCE = GetModuleHandleW(None)?.into();
        TASKBAR_CREATED.store(RegisterWindowMessageW(w!("TaskbarCreated")), Ordering::Relaxed);
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            lpszClassName: CLASS,
            ..Default::default()
        });
        // Hidden, but top level: message-only windows get no broadcasts.
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            CLASS,
            w!("lite-shell"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance),
            None,
        )?;

        let (config, problem) = match Config::load(&data_dir.join("config.toml")) {
            Ok(config) => (config, None),
            Err(e) => (Config::default(), Some(e)),
        };
        let mut app = App {
            hwnd,
            data_dir,
            config,
            saved_at: None,
            problems: Default::default(),
            mailbox: Mailbox { hwnd: hwnd.0 as isize, mail: Arc::default() },
            conditions: Conditions::default(),
            paused_by_user: false,
            screens: Vec::new(),
            source: None,
            origin: (0, 0),
            blocked: false,
            next_id: 0,
            lock_screen: None,
            lock_screen_problem: None,
            notch: None,
            backdrop: Rc::default(),
            explorer: taskbar::explorer_process(),
            session: None,
            applying: false,
            attempts_left: 0,
            styled: None,
            _watcher: Watcher::new(hwnd, WM_WINDOWS),
        };
        app.saved_at = app.file_time();
        if let Some(problem) = problem {
            log::write("settings not loaded, using defaults");
            app.set_problem(Topic::General, Some(format!("{problem} Defaults are in use.")));
        }
        if autostart::exists() {
            let _ = autostart::set(true); // may belong to another version or folder
        }
        if app.problems[Topic::General as usize].is_none() {
            app.apply_start_menu();
        }
        app.start_all();
        APP.set(Some(app));
        // Reports the current state at once, so the app must exist by now.
        Conditions::watch(hwnd);
        if show_window {
            ui::open();
        }

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            if !ui::handles(&msg) {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }

        // If a driver hangs while closing, Windows can still clean up for us.
        std::thread::spawn(|| {
            std::thread::sleep(Duration::from_secs(5));
            std::process::exit(1);
        });
        ui::close();
        drop(APP.take());
        Ok(())
    }
}

impl App {
    fn config_path(&self) -> PathBuf {
        self.data_dir.join("config.toml")
    }

    fn start_timer(&self, id: usize, ms: u32) {
        unsafe { SetTimer(Some(self.hwnd), id, ms, None) };
    }

    fn start_all(&mut self) {
        self.apply_notch();
        self.apply_wallpaper();
        self.apply_lock_screen();
        if self.config.taskbar.style != TaskbarStyle::Normal {
            self.attempts_left = TASKBAR_ATTEMPTS;
            self.start_timer(TIMER_TASKBAR, TASKBAR_START_MS);
        }
    }

    // ---- settings

    /// Applies a change from the window on top of what is in the file, so that
    /// manual edits are kept.
    fn change(&mut self, edit: impl FnOnce(&mut Config)) {
        let path = self.config_path();
        let mut config = match Config::load(&path) {
            Ok(config) => config,
            Err(e) => {
                let text = format!("Nothing was changed. Fix the settings file first. {e}");
                return self.set_problem(Topic::General, Some(text));
            }
        };
        edit(&mut config);
        let saved = config.save(&path);
        if let Err(e) = &saved {
            log::write(&format!("settings not saved: {:?}", e.kind()));
        }
        self.set_problem(
            Topic::General,
            saved.err().map(|e| format!("The settings could not be saved. {e}")),
        );
        self.saved_at = self.file_time();
        self.use_config(config);
    }

    fn file_time(&self) -> Option<SystemTime> {
        self.config_path().metadata().and_then(|m| m.modified()).ok()
    }

    fn reload(&mut self) {
        self.saved_at = self.file_time();
        match Config::load(&self.config_path()) {
            Ok(config) => {
                self.set_problem(Topic::General, None);
                self.use_config(config);
                self.apply_start_menu();
            }
            Err(e) => self.set_problem(Topic::General, Some(e)),
        }
    }

    /// Also corrects the entry after the program has been moved.
    fn apply_start_menu(&mut self) {
        let wanted = self.config.general.start_menu;
        if wanted == shortcut::exists() {
            return;
        }
        if let Err(e) = shortcut::set(wanted) {
            log::write(&format!("Start menu not changed, {}", e.code()));
            let text = format!("The Start menu was not changed. {}", e.message());
            self.set_problem(Topic::General, Some(text));
        }
    }

    fn set_problem(&mut self, topic: Topic, problem: Option<String>) {
        self.problems[topic as usize] = problem;
        ui::refresh();
    }

    fn use_config(&mut self, config: Config) {
        let old = std::mem::replace(&mut self.config, config);
        if old.notch != self.config.notch {
            self.apply_notch();
        }
        self.blocked = false;
        self.apply_wallpaper();
        self.apply_lock_screen();
        self.retry_failed();
        // Two attempts: the previous style may still be on its way out.
        self.apply_taskbar(2);
        self.update_glass();
        self.update_pause();
        ui::refresh();
    }

    // ---- wallpaper

    /// Brings one wallpaper per monitor in line with the settings.
    fn apply_wallpaper(&mut self) {
        let source = self.config.wallpaper.file.clone().map(Source::File);
        let origin =
            unsafe { (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN)) };
        if std::mem::replace(&mut self.origin, origin) != origin {
            // The desktop window has moved and taken ours with it.
            for screen in &mut self.screens {
                screen.wallpaper.reattach();
            }
        }
        let monitors = if source.is_some() { monitors() } else { Vec::new() };
        self.screens.retain(|s| monitors.iter().any(|m| m.rect == s.monitor.rect));
        if let Some(source) = source.clone() {
            for monitor in monitors {
                if let Some(screen) =
                    self.screens.iter_mut().find(|s| s.monitor.rect == monitor.rect)
                {
                    screen.monitor = monitor;
                    if self.source.as_ref() != Some(&source) {
                        screen.failed = false;
                        screen.wallpaper.set_source(source.clone());
                    }
                } else if !self.blocked {
                    self.add_screen(monitor, source.clone());
                }
            }
        }
        if self.source != source {
            self.set_problem(Topic::Wallpaper, None);
        }
        self.source = source;
        self.update_glass();
        self.update_pause();
    }

    fn apply_lock_screen(&mut self) {
        let wanted =
            self.config.wallpaper.file.clone().filter(|_| self.config.wallpaper.lock_screen);
        if self.lock_screen.is_none() {
            if wanted.is_none() && !lockscreen::is_ours(&self.data_dir) {
                return;
            }
            let mailbox = self.mailbox.clone();
            self.lock_screen =
                Some(lockscreen::Worker::start(self.data_dir.clone(), move |result| {
                    mailbox.send(Mail::LockScreen(result));
                }));
        }
        if let Some(worker) = &self.lock_screen {
            worker.show(wanted);
        }
    }

    fn on_lock_screen(&mut self, result: Result<()>) {
        self.lock_screen_problem = result.err().map(|e| {
            log::write(&format!("lock screen not changed, {}", e.code()));
            format!("The lock screen was not changed. {}", e.message())
        });
        ui::refresh();
    }

    fn add_screen(&mut self, monitor: Monitor, source: Source) {
        self.next_id += 1;
        let (id, mailbox) = (self.next_id, self.mailbox.clone());
        let Rect { left, top, .. } = monitor.rect;
        let (width, height) = (monitor.rect.width() as u32, monitor.rect.height() as u32);
        let wallpaper = Wallpaper::start(
            source,
            Bounds { left, top, width, height },
            RELEASE_AFTER,
            move |notice| mailbox.send(Mail::Wallpaper(id, notice)),
        );
        self.screens.push(Screen {
            id,
            monitor,
            wallpaper,
            showing: false,
            paused: false,
            failed: false,
        });
    }

    fn retry_failed(&mut self) {
        let Some(source) = &self.source else { return };
        for screen in self.screens.iter_mut().filter(|s| s.failed) {
            screen.failed = false;
            screen.wallpaper.set_source(source.clone());
        }
    }

    fn on_notice(&mut self, id: u32, notice: Notice) {
        // It may come from a wallpaper that has been removed since.
        let Some(index) = self.screens.iter().position(|s| s.id == id) else { return };
        match notice {
            Notice::Showing { width, height } => {
                log::write(&format!("wallpaper {id}: showing {width}x{height}"));
                self.screens[index].showing = true;
                self.screens[index].failed = false;
                self.set_problem(Topic::Wallpaper, None);
                self.update_glass();
            }
            Notice::DecoderReleased => {}
            Notice::OpenFailed(e) => {
                log::write(&format!("wallpaper {id}: cannot open, {}", e.code()));
                self.screens[index].failed = true;
                let text = if e.code() == ERROR_FILE_NOT_FOUND.to_hresult() {
                    "The file is missing. lite-shell tries again when a drive is connected."
                } else {
                    "Windows cannot play this file. It may be damaged or need a codec. MP4 with H.264 always works."
                };
                self.set_problem(Topic::Wallpaper, Some(text.into()));
            }
            Notice::AttachFailed(e) => {
                log::write(&format!("wallpaper {id}: cannot attach, {}", e.code()));
                self.screens.remove(index);
                self.blocked = true;
                let text = "The desktop did not accept the wallpaper. Windows 11 version 24H2 or later is needed.";
                self.set_problem(Topic::Wallpaper, Some(text.into()));
                self.update_glass();
            }
            Notice::RenderFailed(e) => {
                log::write(&format!("wallpaper {id}: stopped, {}", e.code()));
                self.screens.remove(index);
                self.blocked = true;
                let text = "The wallpaper stopped because the graphics device is not responding.";
                self.set_problem(Topic::Wallpaper, Some(text.into()));
                self.update_glass();
            }
        }
    }

    fn update_pause(&mut self) {
        if self.screens.is_empty() {
            return;
        }
        let settings = &self.config.wallpaper;
        let all =
            self.paused_by_user || self.conditions.should_pause(settings.pause_on_battery_saver);
        let windows: Vec<Rect> = if all || !settings.pause_when_covered {
            Vec::new()
        } else {
            visible_windows().into_iter().filter(|w| w.opaque).map(|w| w.rect).collect()
        };
        let mut changed = false;
        for screen in &mut self.screens {
            let pause = all || is_covered(screen.monitor.work, &windows);
            if pause != screen.paused {
                screen.paused = pause;
                changed = true;
                if pause { screen.wallpaper.pause() } else { screen.wallpaper.resume() }
            }
        }
        if changed {
            ui::refresh();
        }
    }

    /// Tells each wallpaper where to draw glass, and the notch whether it can
    /// rely on it.
    fn update_glass(&mut self) {
        if let Some(notch) = &self.notch {
            let available = self.screens.iter().any(|s| s.monitor.primary && s.showing);
            // Only on a change: setting it makes the notch look again.
            if available != notch.has_backdrop() {
                self.backdrop.set(None);
                notch.set_backdrop(available.then(|| {
                    let (slot, hwnd) = (self.backdrop.clone(), self.hwnd);
                    let changed = move |backdrop| {
                        slot.set(backdrop);
                        post(hwnd, WM_GLASS, 0, 0);
                    };
                    Box::new(changed) as Box<dyn Fn(Option<Backdrop>)>
                }));
            }
        }
        let bars = if self.session.is_some() && self.config.taskbar.style == TaskbarStyle::Glass {
            taskbars()
        } else {
            Vec::new()
        };
        let backdrop = self.backdrop.get();
        for screen in &self.screens {
            let area = screen.monitor.rect;
            let bars = bars.iter().map(|bar| (*bar, 0.0));
            let notch = backdrop.filter(|_| screen.monitor.primary).map(|b| (b.pill, b.radius));
            let regions = bars
                .chain(notch)
                .filter(|(rect, _)| rect.intersects(&area))
                .map(|(rect, radius)| glass_region(rect, area, radius))
                .collect();
            screen.wallpaper.set_glass(regions, self.config.glass.style());
        }
    }

    // ---- notch

    fn apply_notch(&mut self) {
        self.notch = None;
        self.backdrop.set(None);
        self.set_problem(Topic::Notch, None);
        let mode = match self.config.notch.mode {
            NotchMode::Off => return,
            NotchMode::AutoHide => Mode::AutoHide,
            NotchMode::Slim => Mode::Slim,
            NotchMode::ClickThrough => Mode::ClickThrough,
        };
        let seconds = self.config.notch.hide_after_pause_seconds;
        let options = Options {
            mode,
            hotkey: self.config.hotkey(),
            hide_after_pause: Duration::from_secs(seconds as u64),
        };
        match Notch::with_media(options) {
            Ok(notch) => {
                if !notch.hotkey_available {
                    let key = &self.config.notch.hotkey;
                    let text =
                        format!("Another app already uses Ctrl+Alt+{key}. Choose another key.");
                    self.set_problem(Topic::Notch, Some(text));
                }
                self.notch = Some(notch);
            }
            Err(e) => {
                log::write(&format!("notch not started, {}", e.code()));
                self.set_problem(Topic::Notch, Some("The notch could not start.".into()));
            }
        }
    }

    // ---- taskbar

    /// `attempts` allows for an Explorer that is still starting.
    fn apply_taskbar(&mut self, attempts: u32) {
        let _ = unsafe { KillTimer(Some(self.hwnd), TIMER_TASKBAR) };
        if self.config.taskbar.style == TaskbarStyle::Normal {
            self.session = None; // makes the DLL restore the taskbar
            self.set_problem(Topic::Taskbar, None);
        } else if self.session.is_none() && !self.applying {
            self.applying = true;
            self.attempts_left = attempts - 1;
            self.styled = Some((Instant::now(), taskbar::explorer_process()));
            let mailbox = self.mailbox.clone();
            taskbar::apply(self.data_dir.clone(), move |result| {
                mailbox.send(Mail::Taskbar(result));
            });
        }
        self.update_glass();
    }

    fn on_taskbar(&mut self, result: Result<taskbar::Session>) {
        self.applying = false;
        if self.config.taskbar.style == TaskbarStyle::Normal {
            return; // not wanted any more: dropping it restores the taskbar
        }
        match result {
            Ok(session) if session.explorer != taskbar::explorer_process() => {
                // That Explorer has ended meanwhile.
                self.start_timer(TIMER_TASKBAR, TASKBAR_RETRY_MS);
            }
            Ok(session) => {
                log::write("taskbar: styled");
                self.session = Some(session);
                self.set_problem(Topic::Taskbar, None);
                self.update_glass();
            }
            Err(e) if self.attempts_left > 0 => {
                log::write(&format!("taskbar: not ready, {}", e.code()));
                self.start_timer(TIMER_TASKBAR, TASKBAR_RETRY_MS);
            }
            Err(e) => {
                log::write(&format!("taskbar: failed, {}", e.code()));
                let text = if e.code() == ERROR_FILE_NOT_FOUND.to_hresult() {
                    "taskbar_tap.dll is missing. Keep it next to lite-shell.exe."
                } else {
                    "Another app, such as TranslucentTB or Windhawk, may be styling it already."
                };
                self.set_problem(
                    Topic::Taskbar,
                    Some(format!("The taskbar could not be styled. {text}")),
                );
            }
        }
    }

    /// Explorer sends this when it starts, but also when the scaling changes.
    fn on_explorer(&mut self) {
        let explorer = taskbar::explorer_process();
        // Also brings back wallpapers that failed while Explorer was gone.
        self.start_timer(TIMER_SCREENS, SCREENS_MS);
        if std::mem::replace(&mut self.explorer, explorer) == explorer && explorer != 0 {
            return;
        }
        log::write("Explorer started");
        self.blocked = false;
        for screen in &mut self.screens {
            screen.wallpaper.reattach();
        }
        self.session = None;
        // This also covers an Explorer that ended while being styled.
        let suspicious = self
            .styled
            .take()
            .is_some_and(|(at, process)| process != explorer && at.elapsed() < SUSPICIOUS);
        if suspicious && self.config.taskbar.style != TaskbarStyle::Normal {
            log::write("taskbar: turned off, Explorer ended soon after styling");
            // Even if the settings file cannot be changed.
            self.config.taskbar.style = TaskbarStyle::Normal;
            self.change(|config| config.taskbar.style = TaskbarStyle::Normal);
            let text = "Turned off because Explorer restarted right after the change. You can turn it on again.";
            self.set_problem(Topic::Taskbar, Some(text.into()));
        } else if self.config.taskbar.style != TaskbarStyle::Normal {
            self.attempts_left = TASKBAR_ATTEMPTS;
            self.start_timer(TIMER_TASKBAR, TASKBAR_RETRY_MS);
        }
        self.update_glass();
    }

    // ---- messages

    fn on_message(&mut self, msg: u32, wp: WPARAM, lp: LPARAM) {
        match msg {
            WM_RELOAD => self.reload(),
            WM_CONDITION => {
                self.conditions.update(wp.0, lp.0 != 0);
                self.update_pause();
            }
            WM_DEVICE => self.retry_failed(),
            WM_GLASS => self.update_glass(),
            WM_EXPLORER => self.on_explorer(),
            WM_MAIL => {
                for mail in self.mailbox.take() {
                    match mail {
                        Mail::Wallpaper(id, notice) => self.on_notice(id, notice),
                        Mail::Taskbar(result) => self.on_taskbar(result),
                        Mail::LockScreen(result) => self.on_lock_screen(result),
                    }
                }
            }
            WM_TIMER => {
                let _ = unsafe { KillTimer(Some(self.hwnd), wp.0) };
                match wp.0 {
                    TIMER_WINDOWS => self.update_pause(),
                    TIMER_SCREENS => self.apply_wallpaper(),
                    TIMER_TASKBAR => self.apply_taskbar(self.attempts_left.max(1)),
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

/// Glass is part of the wallpaper: without one, the taskbar is only clear.
fn glass_problem(has_file: bool, failed: bool) -> Option<&'static str> {
    match (has_file, failed) {
        (false, _) => Some(
            "Glass needs a live wallpaper, so the taskbar is only clear for now. Choose one on the Wallpaper page.",
        ),
        (true, true) => Some(
            "Glass needs a live wallpaper, but yours is not showing. The Wallpaper page says why.",
        ),
        (true, false) => None,
    }
}

/// Relative to the monitor. A side that touches the screen edge continues past
/// it, because glass has a bright rim and round corners only where it ends.
fn glass_region(rect: Rect, monitor: Rect, radius: f32) -> Region {
    const BEYOND: i32 = 64;
    let before = |edge: i32, limit: i32| if edge <= limit { -BEYOND } else { edge - limit };
    let after = |edge: i32, limit: i32, start: i32| {
        if edge >= limit { limit - start + BEYOND } else { edge - start }
    };
    Region {
        left: before(rect.left, monitor.left),
        top: before(rect.top, monitor.top),
        right: after(rect.right, monitor.right, monitor.left),
        bottom: after(rect.bottom, monitor.bottom, monitor.top),
        radius,
    }
}

// ---- for the settings window. Nothing here keeps hold of the app while
// Windows is calling back.

pub fn state() -> State {
    with_app(|app| {
        // The one the user is most likely looking at.
        let screen = app.screens.iter().find(|s| s.monitor.primary).or(app.screens.first());
        let mut problems = app.problems.clone();
        let wallpaper = &mut problems[Topic::Wallpaper as usize];
        *wallpaper = wallpaper.take().or(app.lock_screen_problem.clone());
        let taskbar = &mut problems[Topic::Taskbar as usize];
        if taskbar.is_none() && app.config.taskbar.style == TaskbarStyle::Glass {
            let failed = app.problems[Topic::Wallpaper as usize].is_some();
            *taskbar = glass_problem(app.config.wallpaper.file.is_some(), failed).map(Into::into);
        }
        State {
            config: app.config.clone(),
            paused_by_user: app.paused_by_user,
            showing: screen.is_some_and(|s| s.showing),
            paused: screen.is_some_and(|s| s.paused),
            problems,
        }
    })
    .unwrap_or_default()
}

pub fn change(edit: impl FnOnce(&mut Config)) {
    with_app(|app| app.change(edit));
}

pub fn set_wallpaper(file: PathBuf) {
    with_app(|app| {
        app.paused_by_user = false;
        app.change(|c| c.wallpaper.file = Some(file));
    });
}

pub fn toggle_pause() {
    with_app(|app| {
        app.paused_by_user = !app.paused_by_user;
        app.update_pause();
        ui::refresh();
    });
}

/// Shows a glass setting while its slider is moving, without saving it.
pub fn try_glass(glass: Glass) {
    with_app(|app| {
        app.config.glass = glass;
        app.update_glass();
    });
}

/// Picks up what was edited by hand.
pub fn reload_if_changed() {
    with_app(|app| {
        if app.file_time() != app.saved_at {
            app.reload();
        }
    });
}

pub fn set_autostart(on: bool) {
    let result = autostart::set(on);
    with_app(|app| {
        let text =
            result.err().map(|e| format!("Start with Windows was not changed. {}", e.message()));
        app.set_problem(Topic::General, text);
    });
}

pub fn set_shortcut(on: bool) {
    with_app(|app| {
        app.change(|config| config.general.start_menu = on);
        if app.config.general.start_menu == on {
            app.apply_start_menu();
        }
    });
}

pub fn exit() {
    if let Some(hwnd) = with_app(|app| app.hwnd) {
        post(hwnd, WM_CLOSE, 0, 0);
    }
}

pub fn open_settings_file() {
    let Some((path, config)) = with_app(|app| (app.config_path(), app.config.clone())) else {
        return;
    };
    if !path.exists() {
        let _ = config.save(&path);
    }
    let opened = unsafe {
        crate::known_folder(&FOLDERID_System).and_then(|system| {
            // The full path, so that no other notepad.exe can be started.
            let editor = HSTRING::from(system.join("notepad.exe").as_path());
            let file = HSTRING::from(format!("\"{}\"", path.display()));
            let result = ShellExecuteW(None, w!("open"), &editor, &file, None, SW_SHOWNORMAL);
            // By tradition, values above 32 mean success.
            if result.0 as usize > 32 { Ok(()) } else { Err(Error::from_thread()) }
        })
    };
    if let Err(e) = opened {
        log::write(&format!("settings not opened, {}", e.code()));
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_OPEN => {
            reload_if_changed();
            ui::open();
        }
        WM_RELOAD | WM_CONDITION | WM_MAIL | WM_GLASS | WM_EXPLORER | WM_DEVICE | WM_TIMER => {
            with_app(|app| app.on_message(msg, wp, lp));
        }
        WM_WINDOWS => unsafe {
            SetTimer(Some(hwnd), TIMER_WINDOWS, WINDOWS_MS, None);
        },
        WM_DISPLAYCHANGE | WM_SETTINGCHANGE | WM_DPICHANGED => unsafe {
            SetTimer(Some(hwnd), TIMER_SCREENS, SCREENS_MS, None);
        },
        WM_POWERBROADCAST | WM_WTSSESSION_CHANGE => {
            if let Some((event, on)) = Conditions::translate(msg, wp, lp) {
                post(hwnd, WM_CONDITION, event as usize, on as isize);
            }
            return LRESULT(1);
        }
        WM_DEVICECHANGE => {
            if wp.0 == DEVICE_ARRIVED {
                post(hwnd, WM_DEVICE, 0, 0);
            }
            return LRESULT(1);
        }
        WM_DESTROY => unsafe { PostQuitMessage(0) },
        _ if msg == TASKBAR_CREATED.load(Ordering::Relaxed) => post(hwnd, WM_EXPLORER, 0, 0),
        _ => return unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
    LRESULT(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glass_without_a_wallpaper_is_explained() {
        assert!(glass_problem(false, false).unwrap().contains("Choose one"));
        assert!(glass_problem(true, true).unwrap().contains("not showing"));
        assert_eq!(glass_problem(true, false), None);
    }

    #[test]
    fn glass_continues_past_screen_edges_only() {
        // A second monitor to the left of the primary one.
        let monitor = Rect::new(-1920, 0, 0, 1200);
        let bar = glass_region(Rect::new(-1920, 1152, 0, 1200), monitor, 0.0);
        assert_eq!((bar.left, bar.top, bar.right, bar.bottom), (-64, 1152, 1984, 1264));
        let notch = glass_region(Rect::new(-1170, 0, -750, 36), monitor, 18.0);
        assert_eq!((notch.left, notch.top, notch.right, notch.bottom), (750, -64, 1170, 36));
    }
}
