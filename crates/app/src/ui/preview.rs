//! The small picture of the desktop on the wallpaper page.

use std::path::{Path, PathBuf};

use windows::Win32::Foundation::{E_FAIL, GENERIC_READ, MAX_PATH, SIZE};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoUninitialize,
};
use windows::Win32::UI::Shell::{
    IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_BIGGERSIZEOK, SIIGBF_THUMBNAILONLY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN, SPI_GETDESKWALLPAPER, SystemParametersInfoW,
};
use windows::core::{HSTRING, Result};

pub use super::canvas::Picture;
use super::canvas::{Align, Area, Canvas, Font, Palette, fade, rgb};
use crate::config::{Config, NotchMode, TaskbarStyle};

/// The picture that Windows itself shows.
pub fn windows_wallpaper() -> Option<PathBuf> {
    let mut path = [0u16; MAX_PATH as usize];
    unsafe {
        SystemParametersInfoW(
            SPI_GETDESKWALLPAPER,
            path.len() as u32,
            Some(path.as_mut_ptr().cast()),
            Default::default(),
        )
        .ok()?;
    }
    let length = path.iter().position(|c| *c == 0)?;
    (length > 0).then(|| HSTRING::from_wide(&path[..length]).to_os_string().into())
}

/// Asks Explorer's thumbnail service on another thread, which also covers
/// videos. `done` gets `None` if there is no thumbnail.
pub fn load(path: PathBuf, done: impl FnOnce(Option<Picture>) + Send + 'static) {
    std::thread::spawn(move || unsafe {
        let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        done(still(&path, (640, 400)).ok());
        if com.is_ok() {
            CoUninitialize();
        }
    });
}

/// A picture of the file that is at least about this large, if the file is.
pub fn still(path: &Path, size: (i32, i32)) -> Result<Picture> {
    unsafe { thumbnail(path, size).or_else(|_| decode(path, size)) }
}

unsafe fn thumbnail(path: &Path, size: (i32, i32)) -> Result<Picture> {
    unsafe {
        let item: IShellItemImageFactory = SHCreateItemFromParsingName(&HSTRING::from(path), None)?;
        let size = SIZE { cx: size.0, cy: size.1 };
        let bitmap = item.GetImage(size, SIIGBF_THUMBNAILONLY | SIIGBF_BIGGERSIZEOK)?;
        let result = read(bitmap);
        let _ = DeleteObject(bitmap.into());
        result
    }
}

/// For pictures that Explorer has no thumbnail for, such as the copy of the
/// wallpaper that Windows keeps, which has no file extension.
unsafe fn decode(path: &Path, size: (i32, i32)) -> Result<Picture> {
    unsafe {
        let wic: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let decoder = wic.CreateDecoderFromFilename(
            &HSTRING::from(path),
            None,
            GENERIC_READ,
            WICDecodeMetadataCacheOnDemand,
        )?;
        let frame = decoder.GetFrame(0)?;
        let (mut width, mut height) = (0, 0);
        frame.GetSize(&mut width, &mut height)?;
        if width == 0 || height == 0 {
            return Err(E_FAIL.into());
        }
        let scale = (size.0 as f32 / width as f32).max(size.1 as f32 / height as f32).min(1.0);
        let fit = |v: u32| ((v as f32 * scale) as u32).clamp(1, 4096);
        let (width, height) = (fit(width), fit(height));
        let scaler = wic.CreateBitmapScaler()?;
        scaler.Initialize(&frame, width, height, WICBitmapInterpolationModeFant)?;
        let picture = WICConvertBitmapSource(&GUID_WICPixelFormat32bppPBGRA, &scaler)?;
        let mut pixels = vec![0u8; width as usize * height as usize * 4];
        picture.CopyPixels(std::ptr::null(), width * 4, &mut pixels)?;
        Ok(Picture { width, height, pixels })
    }
}

unsafe fn read(bitmap: HBITMAP) -> Result<Picture> {
    unsafe {
        let mut info = BITMAP::default();
        let size = size_of::<BITMAP>() as i32;
        if GetObjectW(bitmap.into(), size, Some((&raw mut info).cast())) == 0
            || !(1..=4096).contains(&info.bmWidth)
            || !(1..=4096).contains(&info.bmHeight)
        {
            return Err(E_FAIL.into());
        }
        let (width, height) = (info.bmWidth, info.bmHeight);
        let mut header = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height, // first row on top
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut pixels = vec![0u8; width as usize * height as usize * 4];
        let dc = GetDC(None);
        let data = Some(pixels.as_mut_ptr().cast());
        let rows = GetDIBits(dc, bitmap, 0, height as u32, data, &mut header, DIB_RGB_COLORS);
        ReleaseDC(None, dc);
        if rows != height {
            return Err(E_FAIL.into());
        }
        Ok(Picture { width: width as u32, height: height as u32, pixels })
    }
}

/// The largest area with the shape of the primary monitor.
fn screen(area: Area) -> Area {
    let (width, height) =
        unsafe { (GetSystemMetrics(SM_CXSCREEN) as f32, GetSystemMetrics(SM_CYSCREEN) as f32) };
    let scale = (area.2 / width.max(1.0)).min(area.3 / height.max(1.0));
    let (width, height) = (width * scale, height * scale);
    Area(area.0 + (area.2 - width) / 2.0, area.1 + (area.3 - height) / 2.0, width, height)
}

pub fn draw(c: &Canvas, p: &Palette, area: Area, picture: Option<&Picture>, config: &Config) {
    const RADIUS: f32 = 8.0;
    let area = screen(area);
    match picture {
        Some(picture) => c.picture(picture, area, RADIUS),
        None => {
            c.fill(area, RADIUS, p.control);
            c.text("No preview", Font::Small, area, Align::Center, false, p.dim);
        }
    }

    let bar = Area(area.0, area.1 + area.3 - 14.0, area.2, 14.0);
    let (solid, edge) =
        if p.dark { (rgb(0x1C1C1C), rgb(0xFFFFFF)) } else { (rgb(0xEEEEEE), rgb(0xFFFFFF)) };
    let color = match config.taskbar.style {
        TaskbarStyle::Normal => Some(solid),
        TaskbarStyle::Clear => None,
        TaskbarStyle::Glass => Some(fade(solid, 0.45)),
    };
    if let Some(color) = color {
        // The whole shape, cut to the strip: this keeps the round corners.
        c.clipped(bar, |c| c.fill(area, RADIUS, color));
    }
    if config.taskbar.style == TaskbarStyle::Glass {
        c.fill(Area(bar.0, bar.1, bar.2, 1.0), 0.0, fade(edge, 0.5));
    }
    for i in 0..5 {
        let x = bar.0 + bar.2 / 2.0 - 29.0 + i as f32 * 12.0;
        let color = [0x4CC2FF, 0xF2C94C, 0xEB5757, 0x6FCF97, 0xBB86FC][i];
        c.fill(Area(x, bar.1 + 3.5, 7.0, 7.0), 2.0, rgb(color));
    }
    if config.notch.mode != NotchMode::Off {
        let pill = Area(area.0 + area.2 / 2.0 - 36.0, area.1 - 6.0, 72.0, 13.0);
        c.clipped(area, |c| c.fill(pill, 5.0, fade(rgb(0x101010), 0.9)));
    }
    c.outline(area, RADIUS, 1.0, fade(p.text, 0.12));
}
