//! Three moving bars. Windows' compositor animates them, so our process does
//! not wake up for each frame.

use windows::Win32::Foundation::POINT;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::IDXGISurface;
use windows::core::Result;

use crate::layout::{self, MARGIN};

/// Lowest height, and seconds for one rise and fall, of each bar.
const BARS: [(f32, f64); 3] = [(0.35, 0.9), (0.2, 0.7), (0.45, 1.1)];
const BAR_WIDTH: f32 = 3.0;

pub struct Equalizer {
    visual: IDCompositionVisual,
    shown: bool,
}

impl Equalizer {
    /// Changes the target of `context`; the caller must set it back.
    pub fn new(
        device: &IDCompositionDevice,
        context: &ID2D1DeviceContext,
        notch_width: f32,
        scale: f32,
    ) -> Result<Self> {
        let area = layout::equalizer(notch_width);
        let bar_width = (BAR_WIDTH * scale).round().max(1.0);
        let bar_height = (area.height * scale).round();
        let step = (area.width * scale - bar_width) / (BARS.len() - 1) as f32;
        unsafe {
            let surface = white_surface(device, context, bar_width as u32, bar_height as u32)?;
            let visual = device.CreateVisual()?;
            visual.SetOffsetX2(((MARGIN + area.x) * scale).round())?;
            visual.SetOffsetY2((area.y * scale).round())?;
            for (i, (low, period)) in BARS.into_iter().enumerate() {
                let half = period / 2.0;
                let slope = (1.0 - low) / half as f32;
                let wave = device.CreateAnimation()?;
                wave.AddCubic(0.0, low, slope, 0.0, 0.0)?;
                wave.AddCubic(half, 1.0, -slope, 0.0, 0.0)?;
                wave.AddRepeat(period, period)?;
                let transform = device.CreateScaleTransform()?;
                transform.SetScaleX2(1.0)?;
                transform.SetCenterY2(bar_height)?;
                transform.SetScaleY(&wave)?;

                let bar = device.CreateVisual()?;
                bar.SetContent(&surface)?;
                bar.SetOffsetX2((step * i as f32).round())?;
                bar.SetTransform(&transform)?;
                visual.AddVisual(&bar, true, None)?;
            }
            Ok(Self { visual, shown: false })
        }
    }

    /// Returns true if the composition needs a commit.
    pub fn show(&mut self, root: &IDCompositionVisual, show: bool) -> Result<bool> {
        if self.shown == show {
            return Ok(false);
        }
        unsafe {
            if show {
                root.AddVisual(&self.visual, true, None)?;
            } else {
                root.RemoveVisual(&self.visual)?;
            }
        }
        self.shown = show;
        Ok(true)
    }
}

unsafe fn white_surface(
    device: &IDCompositionDevice,
    context: &ID2D1DeviceContext,
    width: u32,
    height: u32,
) -> Result<IDCompositionSurface> {
    unsafe {
        let format = DXGI_FORMAT_B8G8R8A8_UNORM;
        let surface = device.CreateSurface(width, height, format, DXGI_ALPHA_MODE_PREMULTIPLIED)?;
        // The surface may be part of a larger texture, hence the offset.
        let mut offset = POINT::default();
        let texture: IDXGISurface = surface.BeginDraw(None, &mut offset)?;
        let properties = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT { format, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
            ..Default::default()
        };
        context.SetTarget(&context.CreateBitmapFromDxgiSurface(&texture, Some(&properties))?);
        context.SetDpi(96.0, 96.0);
        context.BeginDraw();
        let area = D2D_RECT_F {
            left: offset.x as f32,
            top: offset.y as f32,
            right: offset.x as f32 + width as f32,
            bottom: offset.y as f32 + height as f32,
        };
        context.PushAxisAlignedClip(&area, D2D1_ANTIALIAS_MODE_ALIASED);
        context.Clear(Some(&D2D1_COLOR_F { r: 0.9, g: 0.9, b: 0.9, a: 1.0 }));
        context.PopAxisAlignedClip();
        let drawn = context.EndDraw(None, None);
        context.SetTarget(None);
        surface.EndDraw()?;
        drawn?;
        Ok(surface)
    }
}
