//! A small log file for problem reports. It never contains file names, media
//! titles or anything else about the user.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::{Mutex, PoisonError};

use windows::Win32::System::SystemInformation::GetLocalTime;

const MAX_SIZE: u64 = 256 * 1024;

static FILE: Mutex<Option<File>> = Mutex::new(None);

/// Starts over when the old log has grown too large.
pub fn open(path: &Path) {
    let large = path.metadata().is_ok_and(|m| m.len() > MAX_SIZE);
    let file =
        OpenOptions::new().create(true).write(true).append(!large).truncate(large).open(path);
    *FILE.lock().unwrap_or_else(PoisonError::into_inner) = file.ok();
    std::panic::set_hook(Box::new(|info| {
        let place = info.location().map(|l| format!("{}:{}", l.file(), l.line()));
        write(&format!("crashed at {}", place.unwrap_or_default()));
    }));
}

pub fn write(text: &str) {
    // Never wait: a crash can happen while the file is in use.
    if let Ok(mut file) = FILE.try_lock()
        && let Some(file) = file.as_mut()
    {
        let t = unsafe { GetLocalTime() };
        let _ = writeln!(
            file,
            "{}-{:02}-{:02} {:02}:{:02}:{:02}  {text}",
            t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
        );
    }
}
