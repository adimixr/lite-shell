//! lite-shell: live wallpaper, glass taskbar and media notch for Windows 11.

#![windows_subsystem = "windows"]

mod app;
mod autostart;
mod conditions;
mod config;
mod dialog;
mod lockscreen;
mod log;
mod monitors;
mod shortcut;
mod taskbar;
mod ui;

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;

use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError, LPARAM, WPARAM};
use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoTaskMemFree,
};
use windows::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole, FreeConsole};
use windows::Win32::System::LibraryLoader::{
    LOAD_LIBRARY_SEARCH_SYSTEM32, SetDefaultDllDirectories,
};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Shell::{FOLDERID_LocalAppData, KF_FLAG_DEFAULT, SHGetKnownFolderPath};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, FindWindowW, GetWindowThreadProcessId, PostMessageW, WM_CLOSE,
};
use windows::core::{GUID, HSTRING, Result, w};

const USAGE: &str = "\
usage: lite-shell [option]

Without an option, opens the settings window. Closing the window leaves
lite-shell running; start it again to bring the window back.

  --background  start without the window
  --reload      make the running copy read its settings again
  --quit        close the running copy
  --version     print the version
  --help        print this text";

pub const BACKGROUND: &str = "--background";

fn main() -> ExitCode {
    unsafe {
        // Never load a DLL from the program's folder or the current one.
        let _ = SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32);
        // Shows text when started from a terminal; fails harmlessly otherwise.
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
    let argument = std::env::args_os().nth(1).map(|a| a.to_string_lossy().into_owned());
    match argument.as_deref() {
        None => start(true),
        Some(BACKGROUND) => start(false),
        Some("--reload") => tell_running(app::WM_RELOAD),
        Some("--quit") => tell_running(WM_CLOSE),
        Some("--version") => {
            println!("lite-shell {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Some("--help") => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        Some(_) => {
            eprintln!("{USAGE}");
            ExitCode::from(2)
        }
    }
}

fn start(show_window: bool) -> ExitCode {
    unsafe {
        // Otherwise closing the terminal we were started from would end us.
        let _ = FreeConsole();
        // Kept until the process ends. "Local" means one copy per session.
        let mutex = CreateMutexW(
            None,
            false,
            if cfg!(feature = "test-instance") {
                w!("Local\\LiteShellTest")
            } else {
                w!("Local\\LiteShellRunning")
            },
        );
        if mutex.is_ok() && GetLastError() == ERROR_ALREADY_EXISTS {
            return if show_window { tell_running(app::WM_OPEN) } else { ExitCode::SUCCESS };
        }
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
    }
    let Ok(data_dir) = data_dir() else { return ExitCode::FAILURE };
    if std::fs::create_dir_all(&data_dir).is_err() {
        return ExitCode::FAILURE;
    }
    log::open(&data_dir.join("lite-shell.log"));
    log::write(concat!("lite-shell ", env!("CARGO_PKG_VERSION"), " started"));
    match app::run(data_dir, show_window) {
        Ok(()) => {
            log::write("ended");
            ExitCode::SUCCESS
        }
        Err(e) => {
            log::write(&format!("could not start, {}", e.code()));
            ExitCode::FAILURE
        }
    }
}

/// Lets a test copy run next to the real one and look different. Ordinary
/// builds never read these.
pub fn test_setting(name: &str) -> Option<OsString> {
    if cfg!(feature = "test-instance") { std::env::var_os(name) } else { None }
}

fn data_dir() -> Result<PathBuf> {
    if let Some(folder) = test_setting("LITE_SHELL_TEST_FOLDER") {
        return Ok(folder.into());
    }
    Ok(known_folder(&FOLDERID_LocalAppData)?.join("lite-shell"))
}

pub fn known_folder(id: &GUID) -> Result<PathBuf> {
    unsafe {
        let path = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None)?;
        let text = HSTRING::from_wide(path.as_wide()).to_os_string();
        CoTaskMemFree(Some(path.0.cast()));
        Ok(text.into())
    }
}

fn tell_running(message: u32) -> ExitCode {
    let sent = unsafe {
        FindWindowW(app::CLASS, None).and_then(|hwnd| {
            // We were just started by the user, so we may pass on the right to
            // come to the front.
            let mut process = 0;
            GetWindowThreadProcessId(hwnd, Some(&mut process));
            let _ = AllowSetForegroundWindow(process);
            PostMessageW(Some(hwnd), message, WPARAM(0), LPARAM(0))
        })
    };
    match sent {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => {
            eprintln!("lite-shell is not running");
            ExitCode::FAILURE
        }
    }
}
