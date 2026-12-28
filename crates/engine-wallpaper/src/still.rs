//! Loads a photo, turned the right way up and scaled to the screen.

use std::path::Path;

use windows::Win32::Foundation::{E_INVALIDARG, GENERIC_READ};
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::core::{HSTRING, Interface, PCWSTR, Result, w};

use crate::gfx::Gfx;
use crate::picture::cover;

/// Above any camera. A damaged file can claim billions, which would take
/// minutes to scale.
const MAX_PIXELS: u64 = 256 << 20;

pub fn factory() -> Result<IWICImagingFactory> {
    unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
}

pub fn decoder(factory: &IWICImagingFactory, path: &Path) -> Result<IWICBitmapDecoder> {
    let path = HSTRING::from(path);
    unsafe {
        factory.CreateDecoderFromFilename(
            PCWSTR(path.as_ptr()),
            None,
            GENERIC_READ,
            WICDecodeMetadataCacheOnDemand,
        )
    }
}

pub fn load(gfx: &Gfx, screen: (u32, u32), path: &Path) -> Result<ID3D11Texture2D> {
    unsafe {
        let factory = factory()?;
        let frame = decoder(&factory, path)?.GetFrame(0)?;
        let size = size(&frame.cast()?)?;
        if size.0 as u64 * size.1 as u64 > MAX_PIXELS {
            return Err(E_INVALIDARG.into());
        }
        let orientation = orientation(&frame);
        // Values 5 to 8 swap width and height.
        let sideways = (5..=8).contains(&orientation);
        // Cut and scale before turning, so less has to be turned.
        let goal = if sideways { (screen.1, screen.0) } else { screen };
        let crop = cover(size, goal);

        let clipper = factory.CreateBitmapClipper()?;
        let area = WICRect {
            X: crop.x as i32,
            Y: crop.y as i32,
            Width: crop.width as i32,
            Height: crop.height as i32,
        };
        clipper.Initialize(&frame, &area)?;
        let scaler = factory.CreateBitmapScaler()?;
        scaler.Initialize(&clipper, goal.0, goal.1, WICBitmapInterpolationModeFant)?;
        let pixels = to_bgra(&factory, &scaler.cast()?)?;
        let pixels = turn(&factory, pixels, orientation)?;
        let mut data = vec![0; screen.0 as usize * screen.1 as usize * 4];
        pixels.CopyPixels(std::ptr::null(), screen.0 * 4, &mut data)?;
        gfx.upload(screen, &data)
    }
}

pub fn size(source: &IWICBitmapSource) -> Result<(u32, u32)> {
    let (mut width, mut height) = (0, 0);
    unsafe { source.GetSize(&mut width, &mut height)? };
    if width == 0 || height == 0 {
        return Err(E_INVALIDARG.into());
    }
    Ok((width, height))
}

pub fn to_bgra(
    factory: &IWICImagingFactory,
    source: &IWICBitmapSource,
) -> Result<IWICBitmapSource> {
    unsafe {
        let converter = factory.CreateFormatConverter()?;
        converter.Initialize(
            source,
            &GUID_WICPixelFormat32bppPBGRA,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeCustom,
        )?;
        converter.cast()
    }
}

pub fn number(reader: &IWICMetadataQueryReader, name: PCWSTR) -> Option<u16> {
    let mut value = PROPVARIANT::default();
    unsafe { reader.GetMetadataByName(name, &mut value).ok()? };
    u16::try_from(&value).ok()
}

/// Phones store photos sideways and note how to turn them (EXIF tag 274).
fn orientation(frame: &IWICBitmapFrameDecode) -> u16 {
    let Ok(reader) = (unsafe { frame.GetMetadataQueryReader() }) else { return 1 };
    number(&reader, w!("/app1/ifd/{ushort=274}"))
        .or_else(|| number(&reader, w!("/ifd/{ushort=274}")))
        .unwrap_or(1)
}

fn turn(
    factory: &IWICImagingFactory,
    pixels: IWICBitmapSource,
    orientation: u16,
) -> Result<IWICBitmapSource> {
    let (rotate, flip) = match orientation {
        2 => (WICBitmapTransformRotate0, true),
        3 => (WICBitmapTransformRotate180, false),
        4 => (WICBitmapTransformRotate180, true),
        5 => (WICBitmapTransformRotate90, true),
        6 => (WICBitmapTransformRotate90, false),
        7 => (WICBitmapTransformRotate270, true),
        8 => (WICBitmapTransformRotate270, false),
        _ => return Ok(pixels),
    };
    // Two steps, so the result does not depend on which one WIC does first.
    let pixels = transform(factory, &pixels, rotate)?;
    if flip { transform(factory, &pixels, WICBitmapTransformFlipHorizontal) } else { Ok(pixels) }
}

fn transform(
    factory: &IWICImagingFactory,
    pixels: &IWICBitmapSource,
    options: WICBitmapTransformOptions,
) -> Result<IWICBitmapSource> {
    unsafe {
        // Turning reads the picture out of order, so it must be in memory.
        let cached = factory.CreateBitmapFromSource(pixels, WICBitmapCacheOnLoad)?;
        let rotator = factory.CreateBitmapFlipRotator()?;
        rotator.Initialize(&cached, options)?;
        rotator.cast()
    }
}

#[cfg(test)]
mod tests {
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};

    use super::*;

    /// Each stored picture, once turned, must read a b / c d / e f.
    #[test]
    fn every_exif_orientation_ends_up_upright() {
        let stored: [(u16, u32, &[u8]); 8] = [
            (1, 2, b"abcdef"),
            (2, 2, b"badcfe"),
            (3, 2, b"fedcba"),
            (4, 2, b"efcdab"),
            (5, 3, b"acebdf"),
            (6, 3, b"bdface"),
            (7, 3, b"fdbeca"),
            (8, 3, b"ecafdb"),
        ];
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let factory = factory().unwrap();
        for (orientation, width, letters) in stored {
            let data: Vec<u8> = letters.iter().flat_map(|l| [*l; 4]).collect();
            let height = 6 / width;
            let source = unsafe {
                factory
                    .CreateBitmapFromMemory(
                        width,
                        height,
                        &GUID_WICPixelFormat32bppPBGRA,
                        width * 4,
                        &data,
                    )
                    .unwrap()
            };
            let upright = turn(&factory, source.cast().unwrap(), orientation).unwrap();
            assert_eq!(size(&upright).unwrap(), (2, 3), "orientation {orientation}");
            let mut out = [0; 24];
            unsafe { upright.CopyPixels(std::ptr::null(), 8, &mut out).unwrap() };
            let out: Vec<u8> = out.chunks(4).map(|p| p[0]).collect();
            assert_eq!(out, b"abcdef", "orientation {orientation}");
        }
    }
}
