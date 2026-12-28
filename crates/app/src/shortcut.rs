//! The entry in the Start menu.

use std::path::PathBuf;

use windows::Win32::Foundation::MAX_PATH;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CoCreateInstance, IPersistFile, STGM_READ,
};
use windows::Win32::UI::Shell::{FOLDERID_Programs, IShellLinkW, ShellLink};
use windows::core::{HSTRING, Interface, Result, w};

fn file() -> Result<PathBuf> {
    Ok(crate::known_folder(&FOLDERID_Programs)?.join(if cfg!(feature = "test-instance") {
        "lite-shell-test.lnk"
    } else {
        "lite-shell.lnk"
    }))
}

fn program() -> Result<PathBuf> {
    Ok(std::env::current_exe()?)
}

fn link() -> Result<IShellLinkW> {
    unsafe { CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER) }
}

/// Only true if it starts this copy of the program.
pub fn exists() -> bool {
    let target = || -> Result<PathBuf> {
        let link = link()?;
        let file = HSTRING::from(file()?.as_path());
        let mut path = [0; MAX_PATH as usize];
        unsafe {
            link.cast::<IPersistFile>()?.Load(&file, STGM_READ)?;
            link.GetPath(&mut path, std::ptr::null_mut(), 0)?;
        }
        let length = path.iter().position(|c| *c == 0).unwrap_or(path.len());
        Ok(HSTRING::from_wide(&path[..length]).to_os_string().into())
    };
    matches!((target(), program()), (Ok(a), Ok(b)) if a == b)
}

pub fn set(wanted: bool) -> Result<()> {
    let file = file()?;
    if !wanted {
        return Ok(std::fs::remove_file(file)?);
    }
    let link = link()?;
    unsafe {
        link.SetPath(&HSTRING::from(program()?.as_path()))?;
        link.SetDescription(w!("Live wallpaper, glass taskbar and media notch"))?;
        link.cast::<IPersistFile>()?.Save(&HSTRING::from(file.as_path()), true)
    }
}
