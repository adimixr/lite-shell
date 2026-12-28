//! Shows the wallpaper on the lock screen too.
//!
//! Windows only takes a still picture there. It keeps the picture when
//! lite-shell ends, because the lock screen is there before any app is.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Sender, channel};
use std::thread::JoinHandle;

use windows::Storage::StorageFile;
use windows::Storage::Streams::DataReader;
use windows::System::UserProfile::LockScreen;
use windows::Win32::Foundation::{E_FAIL, E_INVALIDARG, GENERIC_WRITE};
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};
use windows::core::{HSTRING, Result};

use crate::ui::preview::{self, Picture};

/// The picture we show. A copy, so that we can recognize it as ours.
const PICTURE: &str = "lock-screen";
/// The picture that was there before.
const BEFORE: &str = "lock-screen-before.png";
/// Exists while the lock screen is ours. Holds the wallpaper it was made from
/// and the file that was shown before.
const RECORD: &str = "lock-screen.txt";
const MAX_SIZE: u64 = 256 << 20;

/// Does the work on its own thread, because Windows can take a second.
pub struct Worker {
    sender: Option<Sender<Option<PathBuf>>>,
    thread: Option<JoinHandle<()>>,
}

impl Worker {
    pub fn start(folder: PathBuf, done: impl Fn(Result<()>) + Send + 'static) -> Self {
        let (sender, wishes) = channel::<Option<PathBuf>>();
        let thread = std::thread::spawn(move || {
            let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
            while let Ok(mut wish) = wishes.recv() {
                while let Ok(newer) = wishes.try_recv() {
                    wish = newer;
                }
                done(apply(&folder, wish.as_deref()));
            }
        });
        Self { sender: Some(sender), thread: Some(thread) }
    }

    /// `None` brings back what was there before.
    pub fn show(&self, wallpaper: Option<PathBuf>) {
        if let Some(sender) = &self.sender {
            let _ = sender.send(wallpaper);
        }
    }
}

impl Drop for Worker {
    /// Finishes what was asked for.
    fn drop(&mut self) {
        self.sender = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Whether there is something to bring back.
pub fn is_ours(folder: &Path) -> bool {
    folder.join(RECORD).exists()
}

fn apply(folder: &Path, wallpaper: Option<&Path>) -> Result<()> {
    let record = Record::read(folder);
    match (wallpaper, record) {
        (None, None) => Ok(()),
        (None, Some(record)) => restore(folder, &record),
        // Nothing new. If another picture was chosen in Windows since, that
        // was on purpose.
        (Some(path), Some(record)) if record.wallpaper == path => Ok(()),
        (Some(path), record) => show(folder, path, record),
    }
}

fn show(folder: &Path, wallpaper: &Path, record: Option<Record>) -> Result<()> {
    // Made first: if that fails, nothing has changed yet.
    let picture = make_picture(folder, wallpaper)?;
    let mut record = record.unwrap_or_default();
    if !shows_our_picture(folder) {
        record.before = current_file();
        save_current(&folder.join(BEFORE))?;
    }
    // Written before the change, so that it can be undone whatever happens.
    record.wallpaper = PathBuf::new();
    record.write(folder)?;
    set(&picture)?;
    record.wallpaper = wallpaper.into();
    record.write(folder)
}

fn restore(folder: &Path, record: &Record) -> Result<()> {
    if shows_our_picture(folder) {
        let original = record.before.as_ref().filter(|file| file.is_file());
        if original.is_none_or(|file| set(file).is_err()) {
            set(&folder.join(BEFORE))?;
        }
    }
    let _ = fs::remove_file(folder.join(RECORD));
    let _ = fs::remove_file(folder.join(BEFORE));
    remove_pictures(folder, None);
    Ok(())
}

#[derive(Debug, Default, PartialEq)]
struct Record {
    /// Empty while a change is under way.
    wallpaper: PathBuf,
    before: Option<PathBuf>,
}

impl Record {
    fn read(folder: &Path) -> Option<Self> {
        let text = fs::read_to_string(folder.join(RECORD)).ok()?;
        let mut lines = text.lines();
        let wallpaper = lines.next().unwrap_or_default().into();
        let before = lines.next().filter(|l| !l.is_empty()).map(Into::into);
        Some(Self { wallpaper, before })
    }

    fn write(&self, folder: &Path) -> Result<()> {
        let before = self.before.as_deref().unwrap_or(Path::new(""));
        let text = format!("{}\n{}\n", self.wallpaper.display(), before.display());
        Ok(fs::write(folder.join(RECORD), text)?)
    }
}

/// A copy of a photo, or a still of anything else.
fn make_picture(folder: &Path, wallpaper: &Path) -> Result<PathBuf> {
    let extension = wallpaper.extension().map(|e| e.to_string_lossy().to_ascii_lowercase());
    let copied =
        ["jpg", "jpeg", "png", "bmp"].into_iter().find(|e| extension.as_deref() == Some(e));
    let picture = folder.join(PICTURE).with_extension(copied.unwrap_or("png"));
    if copied.is_some() {
        if fs::metadata(wallpaper)?.len() > MAX_SIZE {
            return Err(E_INVALIDARG.into());
        }
        fs::copy(wallpaper, &picture)?;
    } else {
        let size = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
        save_png(&preview::still(wallpaper, size)?, &picture)?;
    }
    remove_pictures(folder, Some(&picture));
    Ok(picture)
}

fn remove_pictures(folder: &Path, except: Option<&Path>) {
    for extension in ["jpg", "jpeg", "png", "bmp"] {
        let file = folder.join(PICTURE).with_extension(extension);
        if Some(file.as_path()) != except {
            let _ = fs::remove_file(file);
        }
    }
}

fn save_png(picture: &Picture, path: &Path) -> Result<()> {
    unsafe {
        let wic: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        // Without alpha, which videos leave empty.
        let source = wic.CreateBitmapFromMemory(
            picture.width,
            picture.height,
            &GUID_WICPixelFormat32bppBGR,
            picture.width * 4,
            &picture.pixels,
        )?;
        let source = WICConvertBitmapSource(&GUID_WICPixelFormat24bppBGR, &source)?;
        let stream = wic.CreateStream()?;
        stream.InitializeFromFilename(&HSTRING::from(path), GENERIC_WRITE.0)?;
        let encoder = wic.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())?;
        encoder.Initialize(&stream, WICBitmapEncoderNoCache)?;
        let mut frame = None;
        encoder.CreateNewFrame(&mut frame, std::ptr::null_mut())?;
        let frame = frame.ok_or(E_FAIL)?;
        frame.Initialize(None)?;
        frame.WriteSource(&source, std::ptr::null())?;
        frame.Commit()?;
        encoder.Commit()
    }
}

fn set(picture: &Path) -> Result<()> {
    let file = StorageFile::GetFileFromPathAsync(&HSTRING::from(picture))?.join()?;
    LockScreen::SetImageFileAsync(&file)?.join()
}

/// The file the current picture came from, if Windows knows it.
fn current_file() -> Option<PathBuf> {
    let uri = LockScreen::OriginalImageFile().ok()?;
    let path = windows::Foundation::Uri::UnescapeComponent(&uri.Path().ok()?).ok()?;
    let path = path.to_string_lossy().trim_start_matches('/').replace('/', "\\");
    let path = PathBuf::from(path);
    path.is_absolute().then_some(path)
}

fn shows_our_picture(folder: &Path) -> bool {
    current_file().is_some_and(|file| {
        file.parent() == Some(folder) && file.file_stem().is_some_and(|name| name == PICTURE)
    })
}

fn save_current(path: &Path) -> Result<()> {
    let stream = LockScreen::GetImageStream()?;
    let size = stream.Size()?;
    if size == 0 || size > MAX_SIZE {
        return Err(E_INVALIDARG.into());
    }
    let reader = DataReader::CreateDataReader(&stream.GetInputStreamAt(0)?)?;
    let mut data = vec![0; reader.LoadAsync(size as u32)?.join()? as usize];
    reader.ReadBytes(&mut data)?;
    Ok(fs::write(path, data)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_survive_a_restart() {
        let folder = std::env::temp_dir().join(format!("lite-shell-lock-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        assert_eq!(Record::read(&folder), None);
        for before in [None, Some(PathBuf::from(r"C:\Bilder\größe 海.png"))] {
            let record = Record { wallpaper: r"D:\a b\sea.mp4".into(), before };
            record.write(&folder).unwrap();
            assert_eq!(Record::read(&folder), Some(record));
        }
        fs::remove_dir_all(&folder).unwrap();
    }
}
