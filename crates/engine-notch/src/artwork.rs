//! Decodes album art into a small bitmap.

use std::sync::Arc;

use windows::Storage::Streams::IRandomAccessStreamReference;
use windows::Win32::Foundation::E_INVALIDARG;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, IStream};
use windows::Win32::System::WinRT::CreateStreamOverRandomAccessStream;
use windows::core::Result;

use crate::content::{Artwork, Pixels};

/// Longest side after scaling. The original is released straight away.
const MAX_SIDE: u32 = 256;
/// The picture comes from another app, so refuse absurd sizes.
const MAX_SOURCE_PIXELS: u64 = 64 << 20;

pub fn load(reference: &IRandomAccessStreamReference) -> Result<Artwork> {
    unsafe {
        let stream = reference.OpenReadAsync()?.join()?;
        let stream: IStream = CreateStreamOverRandomAccessStream(&stream)?;
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let frame = factory
            .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)?
            .GetFrame(0)?;

        let (mut width, mut height) = (0, 0);
        frame.GetSize(&mut width, &mut height)?;
        if width == 0 || height == 0 || width as u64 * height as u64 > MAX_SOURCE_PIXELS {
            return Err(E_INVALIDARG.into());
        }
        let (width, height) = fit(width, height);
        let scaler = factory.CreateBitmapScaler()?;
        scaler.Initialize(&frame, width, height, WICBitmapInterpolationModeFant)?;
        let converter = factory.CreateFormatConverter()?;
        converter.Initialize(
            &scaler,
            &GUID_WICPixelFormat32bppPBGRA,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeCustom,
        )?;
        let mut data = vec![0; (width * height * 4) as usize];
        converter.CopyPixels(std::ptr::null(), width * 4, &mut data)?;
        Ok(Artwork(Arc::new(Pixels { width, height, data })))
    }
}

fn fit(width: u32, height: u32) -> (u32, u32) {
    let longest = width.max(height);
    if longest <= MAX_SIDE {
        return (width, height);
    }
    ((width * MAX_SIDE / longest).max(1), (height * MAX_SIDE / longest).max(1))
}

#[cfg(test)]
mod tests {
    use super::fit;

    #[test]
    fn large_art_is_shrunk_and_small_art_is_kept() {
        assert_eq!(fit(1200, 900), (256, 192));
        assert_eq!(fit(100, 80), (100, 80));
        assert_eq!(fit(16384, 1), (256, 1));
    }
}
