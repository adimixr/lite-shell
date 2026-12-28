//! Tells a window when other apps' windows change, without polling.

use std::cell::RefCell;

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::WindowsAndMessaging::*;

/// Sent as the `WPARAM` of the notification message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum Change {
    Layout = 0,
    DragStarted = 1,
    DragEnded = 2,
    /// Another window is in front. This also ends any drag: an app that dies
    /// while being dragged never says so itself.
    Foreground = 3,
}

impl Change {
    pub fn from_wparam(value: WPARAM) -> Self {
        match value.0 {
            1 => Self::DragStarted,
            2 => Self::DragEnded,
            3 => Self::Foreground,
            _ => Self::Layout,
        }
    }
}

struct State {
    listeners: Vec<(HWND, u32)>,
    foreground: HWINEVENTHOOK,
    hooks: [HWINEVENTHOOK; 3],
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

/// Must be created and dropped on a thread that pumps messages. Watchers on the
/// same thread share their hooks.
pub struct Watcher {
    listener: (HWND, u32),
    _not_send: std::marker::PhantomData<*const ()>,
}

impl Watcher {
    /// Reports this program's own windows too: the settings window must not be
    /// covered by the notch either.
    pub fn new(notify: HWND, message: u32) -> Self {
        let listener = (notify, message);
        let watcher = Self { listener, _not_send: std::marker::PhantomData };
        let joined = STATE
            .with_borrow_mut(|state| state.as_mut().map(|s| s.listeners.push(listener)).is_some());
        if joined {
            return watcher;
        }
        let hook = |first, last| unsafe {
            let flags = WINEVENT_OUTOFCONTEXT;
            SetWinEventHook(first, last, None, Some(on_event), 0, 0, flags)
        };
        STATE.set(Some(State {
            listeners: vec![listener],
            foreground: HWINEVENTHOOK::default(),
            hooks: [
                hook(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
                hook(EVENT_SYSTEM_MOVESIZESTART, EVENT_SYSTEM_MOVESIZEEND),
                hook(EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND),
            ],
        }));
        follow(unsafe { GetForegroundWindow() });
        watcher
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        STATE.with_borrow_mut(|slot| {
            let Some(state) = slot else { return };
            if let Some(i) = state.listeners.iter().position(|l| *l == self.listener) {
                state.listeners.remove(i);
            }
            if state.listeners.is_empty() {
                for hook in state.hooks.iter().chain([&state.foreground]) {
                    let _ = unsafe { UnhookWinEvent(*hook) };
                }
                *slot = None;
            }
        });
    }
}

/// Location changes are very frequent, so only the foreground window's thread
/// is watched for them.
fn follow(hwnd: HWND) {
    STATE.with_borrow_mut(|state| unsafe {
        let Some(state) = state else { return };
        if !state.foreground.is_invalid() {
            let _ = UnhookWinEvent(state.foreground);
            state.foreground = HWINEVENTHOOK::default();
        }
        let mut process = 0;
        let thread = GetWindowThreadProcessId(hwnd, Some(&mut process));
        // Zero would mean "every thread", which is what we want to avoid.
        if thread != 0 {
            state.foreground = SetWinEventHook(
                EVENT_OBJECT_LOCATIONCHANGE,
                EVENT_OBJECT_LOCATIONCHANGE,
                None,
                Some(on_event),
                process,
                thread,
                WINEVENT_OUTOFCONTEXT,
            );
        }
    });
}

unsafe extern "system" fn on_event(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    object: i32,
    child: i32,
    _thread: u32,
    _time: u32,
) {
    if object != OBJID_WINDOW.0 || child != CHILDID_SELF as i32 {
        return; // carets, scroll bars and other parts of a window
    }
    let change = match event {
        EVENT_SYSTEM_FOREGROUND => {
            follow(hwnd);
            Change::Foreground
        }
        EVENT_SYSTEM_MOVESIZESTART => Change::DragStarted,
        EVENT_SYSTEM_MOVESIZEEND => Change::DragEnded,
        _ => Change::Layout,
    };
    STATE.with_borrow(|state| {
        for (notify, message) in state.iter().flat_map(|s| &s.listeners) {
            let change = WPARAM(change as usize);
            let _ = unsafe { PostMessageW(Some(*notify), *message, change, LPARAM(0)) };
        }
    });
}
