//! Plays a GIF one frame at a time. Only the current picture is in memory:
//! keeping every decoded frame could take gigabytes.

use std::path::Path;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::E_INVALIDARG;
use windows::Win32::Graphics::Direct3D11::{ID3D11ShaderResourceView, ID3D11Texture2D};
use windows::Win32::Graphics::Imaging::*;
use windows::core::{Interface, Result, w};

use crate::gfx::Gfx;
use crate::picture::cover;
use crate::still;

/// 32 megapixels, or 128 MB. Anything larger is damaged or hostile.
const MAX_PIXELS: u64 = 32 << 20;
/// GIFs with no delay, or an absurdly short one, get the usual 0.1 s.
const DEFAULT_DELAY: u16 = 10;

pub struct Gif {
    factory: IWICImagingFactory,
    decoder: IWICBitmapDecoder,
    frames: u32,
    next: u32,
    canvas: Canvas,
    /// What to do with the last frame before drawing the next.
    disposal: Option<Disposal>,
    texture: ID3D11Texture2D,
    pub view: ID3D11ShaderResourceView,
    /// The visible part: x, y, width, height from 0.0 to 1.0.
    pub crop: [f32; 4],
    due: Instant,
}

enum Disposal {
    Clear(Area),
    Restore(Vec<u8>),
}

impl Gif {
    pub fn open(gfx: &Gfx, screen: (u32, u32), path: &Path) -> Result<Self> {
        let factory = still::factory()?;
        let decoder = still::decoder(&factory, path)?;
        let frames = unsafe { decoder.GetFrameCount()? };
        let first: IWICBitmapSource = unsafe { decoder.GetFrame(0)?.cast()? };
        let header = unsafe { decoder.GetMetadataQueryReader() }.ok();
        let read = |name| header.as_ref().and_then(|h| still::number(h, name)).unwrap_or(0) as u32;
        let (width, height) = (read(w!("/logscrdesc/Width")), read(w!("/logscrdesc/Height")));
        let (width, height) =
            if width == 0 || height == 0 { still::size(&first)? } else { (width, height) };
        if width as u64 * height as u64 > MAX_PIXELS {
            return Err(E_INVALIDARG.into());
        }
        let canvas = Canvas::new(width, height);
        let crop = cover((width, height), screen);
        let texture = gfx.upload((width, height), &canvas.pixels)?;
        let mut gif = Self {
            view: gfx.view(&texture)?,
            texture,
            crop: [
                crop.x as f32 / width as f32,
                crop.y as f32 / height as f32,
                crop.width as f32 / width as f32,
                crop.height as f32 / height as f32,
            ],
            factory,
            decoder,
            frames,
            next: 0,
            canvas,
            disposal: None,
            due: Instant::now(),
        };
        gif.advance(gfx)?;
        Ok(gif)
    }

    /// Time until the next frame, or `None` if there is only one.
    pub fn wait(&self) -> Option<Duration> {
        (self.frames > 1).then(|| self.due.saturating_duration_since(Instant::now()))
    }

    pub fn advance(&mut self, gfx: &Gfx) -> Result<()> {
        if self.next == 0 {
            self.disposal = None;
            self.canvas.pixels.fill(0);
        }
        match self.disposal.take() {
            Some(Disposal::Clear(area)) => self.canvas.clear(area),
            Some(Disposal::Restore(pixels)) => self.canvas.pixels = pixels,
            None => {}
        }

        let frame = unsafe { self.decoder.GetFrame(self.next)? };
        let info = unsafe { frame.GetMetadataQueryReader() }.ok();
        let read = |name| info.as_ref().and_then(|i| still::number(i, name)).unwrap_or(0);
        let (width, height) = still::size(&frame.cast()?)?;
        let area = Area {
            x: read(w!("/imgdesc/Left")) as u32,
            y: read(w!("/imgdesc/Top")) as u32,
            width,
            height,
        };
        if width as u64 * height as u64 > MAX_PIXELS {
            return Err(E_INVALIDARG.into());
        }
        let mut pixels = vec![0; width as usize * height as usize * 4];
        unsafe {
            still::to_bgra(&self.factory, &frame.cast()?)?.CopyPixels(
                std::ptr::null(),
                width * 4,
                &mut pixels,
            )?;
        }
        self.disposal = match read(w!("/grctlext/Disposal")) {
            2 => Some(Disposal::Clear(area)),
            3 => Some(Disposal::Restore(self.canvas.pixels.clone())),
            _ => None,
        };
        self.canvas.draw(area, &pixels);
        let size = (self.canvas.width, self.canvas.height);
        gfx.update(&self.texture, size, &self.canvas.pixels);

        let delay = match read(w!("/grctlext/Delay")) {
            0 | 1 => DEFAULT_DELAY,
            delay => delay,
        };
        self.due = Instant::now() + Duration::from_millis(delay as u64 * 10);
        self.next = (self.next + 1) % self.frames;
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct Area {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}

/// Premultiplied BGRA. Frames may lie partly or fully outside.
struct Canvas {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
}

impl Canvas {
    fn new(width: u32, height: u32) -> Self {
        Self { width, height, pixels: vec![0; width as usize * height as usize * 4] }
    }

    /// Calls `f` with each visible row and where it starts within the area.
    fn rows(&mut self, area: Area, mut f: impl FnMut(&mut [u8], usize)) {
        let columns = area.width.min(self.width.saturating_sub(area.x)) as usize * 4;
        let rows = area.height.min(self.height.saturating_sub(area.y));
        if columns == 0 {
            return;
        }
        for row in 0..rows {
            let start = ((area.y + row) as usize * self.width as usize + area.x as usize) * 4;
            f(&mut self.pixels[start..start + columns], row as usize * area.width as usize * 4);
        }
    }

    fn clear(&mut self, area: Area) {
        self.rows(area, |row, _| row.fill(0));
    }

    fn draw(&mut self, area: Area, frame: &[u8]) {
        self.rows(area, |row, start| {
            let (to, _) = row.as_chunks_mut::<4>();
            let (from, _) = frame[start..].as_chunks::<4>();
            for (to, from) in to.iter_mut().zip(from) {
                if from[3] != 0 {
                    *to = *from;
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RED: [u8; 4] = [0, 0, 255, 255];

    fn painted(canvas: &Canvas) -> usize {
        canvas.pixels.as_chunks::<4>().0.iter().filter(|p| **p == RED).count()
    }

    #[test]
    fn frames_outside_the_canvas_are_cut_off() {
        let area = |x, y| Area { x, y, width: 4, height: 4 };
        let frame = RED.repeat(16);
        for (x, y, expected) in [(0, 0, 16), (6, 6, 4), (8, 0, 0), (0, 60000, 0), (65535, 65535, 0)]
        {
            let mut canvas = Canvas::new(8, 8);
            canvas.draw(area(x, y), &frame);
            assert_eq!(painted(&canvas), expected, "at {x},{y}");
            canvas.clear(area(x, y));
            assert_eq!(painted(&canvas), 0);
        }
    }

    #[test]
    fn transparent_pixels_keep_what_is_below() {
        let mut canvas = Canvas::new(2, 1);
        let area = Area { x: 0, y: 0, width: 2, height: 1 };
        canvas.draw(area, &RED.repeat(2));
        canvas.draw(area, &[0, 0, 0, 0, 9, 9, 9, 255]);
        assert_eq!(canvas.pixels, [0, 0, 255, 255, 9, 9, 9, 255]);
    }
}
