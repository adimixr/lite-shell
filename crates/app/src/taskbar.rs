//! Loads `taskbar_tap.dll` into Explorer to make the taskbar transparent.
//!
//! This uses XAML diagnostics, the documented way for a debugger to look into
//! a XAML app. The DLL puts everything back when the [`Session`] is dropped or
//! this process ends, for whatever reason.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::channel;
use std::time::Duration;

use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows::Win32::System::Threading::{CreateEventW, SetEvent, WaitForSingleObject};
use windows::Win32::UI::WindowsAndMessaging::{GetShellWindow, GetWindowThreadProcessId};
use windows::core::{Error, GUID, HRESULT, HSTRING, PCWSTR, Result, s, w};

/// Must match the DLL.
const CLSID_TAP: GUID = GUID::from_u128(0x7d5e1c52_6b0f_4c39_9a57_2f0e8c4b9d13);
const DLL: &str = "taskbar_tap.dll";
const COPY_PREFIX: &str = "taskbar-tap-";
/// Each diagnostics session needs an unused, numbered endpoint name.
const MAX_ENDPOINTS: u32 = 50;
const INJECT_TIMEOUT: Duration = Duration::from_secs(10);
const READY_TIMEOUT_MS: u32 = 5000;

/// The taskbar is transparent while this exists.
pub struct Session {
    pub explorer: u32,
    stop: Event,
}

struct Event(HANDLE);
unsafe impl Send for Event {}

impl Event {
    fn new(name: &str) -> Result<Self> {
        unsafe { CreateEventW(None, true, false, &HSTRING::from(name)).map(Self) }
    }
}

impl Drop for Event {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = unsafe { SetEvent(self.stop.0) };
    }
}

/// The process that owns the desktop, or 0 while Explorer is not running.
pub fn explorer_process() -> u32 {
    let mut process = 0;
    unsafe { GetWindowThreadProcessId(GetShellWindow(), Some(&mut process)) };
    process
}

/// Works on its own thread, because the call hangs when Explorer does.
pub fn apply(data_dir: PathBuf, done: impl FnOnce(Result<Session>) + Send + 'static) {
    std::thread::spawn(move || done(start(&data_dir)));
}

fn start(data_dir: &Path) -> Result<Session> {
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let explorer = explorer_process();
    if explorer == 0 {
        return Err(ERROR_NOT_FOUND.to_hresult().into());
    }
    let id = std::process::id();
    let name = format!("Local\\LiteShellTap-{id}-{}", COUNT.fetch_add(1, Ordering::Relaxed));
    let (ready_name, stop_name) = (format!("{name}-ready"), format!("{name}-stop"));
    let ready = Event::new(&ready_name)?;
    // From here on, leaving early for any reason tells the DLL to restore.
    let session = Session { explorer, stop: Event::new(&stop_name)? };

    let dll = private_copy(data_dir)?;
    let data = format!("{id};{ready_name};{stop_name}");
    let (sender, result) = channel();
    std::thread::spawn(move || {
        let _ = sender.send(unsafe { inject(explorer, &dll, &data) });
    });
    result
        .recv_timeout(INJECT_TIMEOUT)
        .map_err(|_| Error::from_hresult(ERROR_TIMEOUT.to_hresult()))??;

    // Set only after the DLL has found and changed the background.
    match unsafe { WaitForSingleObject(ready.0, READY_TIMEOUT_MS) } {
        WAIT_OBJECT_0 => Ok(session),
        _ => Err(ERROR_TIMEOUT.to_hresult().into()),
    }
}

unsafe fn inject(explorer: u32, dll: &Path, data: &str) -> Result<()> {
    type InitializeXamlDiagnosticsEx = unsafe extern "system" fn(
        endpoint: PCWSTR,
        process: u32,
        diagnostics_dll: PCWSTR,
        tap_dll: PCWSTR,
        tap_class: GUID,
        data: PCWSTR,
    ) -> HRESULT;
    unsafe {
        let xaml = LoadLibraryExW(w!("Windows.UI.Xaml.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32)?;
        let initialize = GetProcAddress(xaml, s!("InitializeXamlDiagnosticsEx"))
            .ok_or_else(Error::from_thread)?;
        let initialize: InitializeXamlDiagnosticsEx = std::mem::transmute(initialize);
        let (dll, data) = (HSTRING::from(dll), HSTRING::from(data));
        for i in 1..=MAX_ENDPOINTS {
            let endpoint = HSTRING::from(format!("VisualDiagConnection{i}"));
            let result = initialize(
                PCWSTR(endpoint.as_ptr()),
                explorer,
                PCWSTR::null(),
                PCWSTR(dll.as_ptr()),
                CLSID_TAP,
                PCWSTR(data.as_ptr()),
            );
            // "Not found" means this endpoint is taken or gone: try the next.
            if result != ERROR_NOT_FOUND.to_hresult() {
                return result.ok();
            }
        }
        Err(ERROR_NOT_FOUND.to_hresult().into())
    }
}

/// Explorer keeps the file open until it restarts. Loading a copy leaves the
/// installed file free for updates.
fn private_copy(data_dir: &Path) -> Result<PathBuf> {
    let failed = |e: std::io::Error| Error::from(e);
    let source = std::env::current_exe().map_err(failed)?.with_file_name(DLL);
    let wanted = fs::read(source).map_err(failed)?;
    let copy = data_dir.join(format!("{COPY_PREFIX}{:016x}.dll", hash(&wanted)));
    // Compare everything: the name alone does not prove what is inside.
    if fs::read(&copy).ok().as_deref() != Some(&wanted) {
        fs::write(&copy, &wanted).map_err(failed)?;
    }
    // Copies from older versions. Those still in use cannot be deleted yet.
    for entry in fs::read_dir(data_dir).into_iter().flatten().flatten() {
        let name = entry.file_name();
        if name.to_string_lossy().starts_with(COPY_PREFIX) && entry.path() != copy {
            let _ = fs::remove_file(entry.path());
        }
    }
    Ok(copy)
}

/// FNV-1a. Only tells versions apart.
fn hash(data: &[u8]) -> u64 {
    data.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ *b as u64).wrapping_mul(0x100_0000_01b3))
}
