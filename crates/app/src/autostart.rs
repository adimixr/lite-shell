//! "Start with Windows", stored where Windows and Task Manager expect it.

use windows::Win32::System::Registry::*;
use windows::core::{PCWSTR, Result, w};

const KEY: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
const NAME: PCWSTR =
    if cfg!(feature = "test-instance") { w!("lite-shell-test") } else { w!("lite-shell") };

/// Quoted, so a space in the path cannot start a different program.
fn program() -> Option<String> {
    Some(format!("\"{}\"", std::env::current_exe().ok()?.to_str()?))
}

/// Only true for this copy of the program.
pub fn is_enabled() -> bool {
    value().zip(program()).is_some_and(|(value, program)| value.starts_with(&program))
}

/// Also true if it starts another copy.
pub fn exists() -> bool {
    value().is_some()
}

fn value() -> Option<String> {
    let mut buffer = [0u16; 1024];
    let mut size = size_of_val(&buffer) as u32;
    let read = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            KEY,
            NAME,
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    let length = (size as usize / 2).saturating_sub(1).min(buffer.len());
    read.is_ok().then(|| String::from_utf16_lossy(&buffer[..length]))
}

pub fn set(enabled: bool) -> Result<()> {
    unsafe {
        if !enabled {
            return RegDeleteKeyValueW(HKEY_CURRENT_USER, KEY, NAME).ok();
        }
        let program = program().ok_or_else(windows::core::Error::from_thread)?;
        // Without its window: nobody wants that at every start.
        let command = format!("{program} {}", crate::BACKGROUND);
        let wide: Vec<u16> = command.encode_utf16().chain([0]).collect();
        let size = size_of_val(wide.as_slice()) as u32;
        let data = Some(wide.as_ptr().cast());
        RegSetKeyValueW(HKEY_CURRENT_USER, KEY, NAME, REG_SZ.0, data, size).ok()
    }
}
