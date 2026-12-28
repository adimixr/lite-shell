//! The dialog for choosing a wallpaper.

use std::path::PathBuf;

use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::*;
use windows::core::{HSTRING, Result, w};

/// `None` when the user cancels.
pub fn choose_file(hwnd: HWND) -> Result<Option<PathBuf>> {
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        dialog.SetTitle(w!("Choose a wallpaper"))?;
        dialog.SetFileTypes(&[
            COMDLG_FILTERSPEC {
                pszName: w!("Pictures and videos"),
                pszSpec: w!("*.mp4;*.mov;*.m4v;*.wmv;*.avi;*.mkv;*.webm;*.gif;*.jpg;*.jpeg;*.png;*.bmp;*.webp"),
            },
            COMDLG_FILTERSPEC { pszName: w!("All files"), pszSpec: w!("*.*") },
        ])?;
        dialog.SetOptions(dialog.GetOptions()? | FOS_FORCEFILESYSTEM | FOS_FILEMUSTEXIST)?;
        if dialog.Show(Some(hwnd)).is_err() {
            return Ok(None);
        }
        let name = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
        let path = HSTRING::from_wide(name.as_wide()).to_os_string();
        CoTaskMemFree(Some(name.0.cast()));
        Ok(Some(path.into()))
    }
}
