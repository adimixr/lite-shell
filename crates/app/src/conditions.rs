//! Reasons to pause everything: nobody is looking, or power is short.

use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, WPARAM};
use windows::Win32::System::Power::*;
use windows::Win32::System::RemoteDesktop::*;
use windows::Win32::System::SystemServices::{
    GUID_CONSOLE_DISPLAY_STATE, GUID_POWER_SAVING_STATUS,
};
use windows::Win32::UI::WindowsAndMessaging::*;

#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(usize)]
pub enum Event {
    Locked = 1,
    DisplayOff = 2,
    BatterySaver = 3,
    Other = 4,
}

#[derive(Default)]
pub struct Conditions {
    locked: bool,
    display_off: bool,
    battery_saver: bool,
}

impl Conditions {
    /// Windows sends the current power values straight after this.
    pub fn watch(hwnd: HWND) {
        unsafe {
            let _ = WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION);
            for setting in [GUID_CONSOLE_DISPLAY_STATE, GUID_POWER_SAVING_STATUS] {
                let _ = RegisterPowerSettingNotification(
                    HANDLE(hwnd.0),
                    &setting,
                    DEVICE_NOTIFY_WINDOW_HANDLE,
                );
            }
        }
    }

    /// Reads a system message. The result can be sent as two plain numbers.
    pub fn translate(msg: u32, wp: WPARAM, lp: LPARAM) -> Option<(Event, bool)> {
        match (msg, wp.0 as u32) {
            (WM_WTSSESSION_CHANGE, WTS_SESSION_LOCK) => Some((Event::Locked, true)),
            (WM_WTSSESSION_CHANGE, WTS_SESSION_UNLOCK) => Some((Event::Locked, false)),
            (WM_WTSSESSION_CHANGE, _) => Some((Event::Other, false)),
            (WM_POWERBROADCAST, PBT_POWERSETTINGCHANGE) if lp.0 != 0 => {
                let setting = unsafe { &*(lp.0 as *const POWERBROADCAST_SETTING) };
                if (setting.DataLength as usize) < size_of::<u32>() {
                    return None;
                }
                let value = unsafe { setting.Data.as_ptr().cast::<u32>().read_unaligned() };
                match setting.PowerSetting {
                    GUID_CONSOLE_DISPLAY_STATE => Some((Event::DisplayOff, value == 0)),
                    GUID_POWER_SAVING_STATUS => Some((Event::BatterySaver, value != 0)),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    pub fn update(&mut self, event: usize, on: bool) {
        match event {
            e if e == Event::Locked as usize => self.locked = on,
            e if e == Event::DisplayOff as usize => self.display_off = on,
            e if e == Event::BatterySaver as usize => self.battery_saver = on,
            _ => {}
        }
    }

    pub fn should_pause(&self, pause_on_battery_saver: bool) -> bool {
        let remote = unsafe { GetSystemMetrics(SM_REMOTESESSION) } != 0;
        self.locked || self.display_off || remote || (self.battery_saver && pause_on_battery_saver)
    }
}
