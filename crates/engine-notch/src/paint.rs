//! Draws the pill with Direct2D into a click-through DirectComposition window.

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::{Interface, Result, w};
use windows_numerics::{Matrix3x2, Vector2};

use crate::Action;
use crate::content::{Artwork, Content, format_time};
use crate::equalizer::Equalizer;
use crate::layout::{self, Area, MARGIN};

/// Enough for white text to stay readable over a bright wallpaper.
const GLASS_DARKNESS: f32 = 0.45;

/// Everything that decides what the pill looks like.
pub struct Scene<'a> {
    pub content: &'a Content,
    pub expanded: bool,
    /// Someone else draws glass behind the pill, so only darken it.
    pub glass: bool,
    /// Position in 100 ns units, if the player reports one.
    pub position: Option<i64>,
    pub width: f32,
}

pub struct Painter {
    context: ID2D1DeviceContext,
    swap_chain: IDXGISwapChain1,
    title: IDWriteTextFormat,
    artist: IDWriteTextFormat,
    time: IDWriteTextFormat,
    /// The uploaded album art, kept until it changes.
    artwork: Option<(Artwork, ID2D1Bitmap1)>,
    equalizer: Equalizer,
    composition: IDCompositionDevice,
    root: IDCompositionVisual,
    _target: IDCompositionTarget,
}

impl Painter {
    /// `width` and `height` are the visual window's size in pixels.
    pub fn new(hwnd: HWND, width: u32, height: u32, notch_width: f32, scale: f32) -> Result<Self> {
        unsafe {
            let (device, _) = engine_glass::create_device(false)?;
            let dxgi: IDXGIDevice = device.cast()?;
            let factory: IDXGIFactory2 = dxgi.GetAdapter()?.GetParent()?;
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: width,
                Height: height,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                ..Default::default()
            };
            let swap_chain = factory.CreateSwapChainForComposition(&dxgi, &desc, None)?;

            let context = D2D1CreateDevice(&dxgi, None)?
                .CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            let properties = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0 * scale,
                dpiY: 96.0 * scale,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                ..Default::default()
            };
            let composition: IDCompositionDevice = DCompositionCreateDevice(&dxgi)?;
            let equalizer = Equalizer::new(&composition, &context, notch_width, scale)?;

            let surface: IDXGISurface = swap_chain.GetBuffer(0)?;
            context.SetTarget(&context.CreateBitmapFromDxgiSurface(&surface, Some(&properties))?);
            context.SetDpi(96.0 * scale, 96.0 * scale);
            // ClearType needs an opaque background.
            context.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);

            let write: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let text = |weight, size| -> Result<IDWriteTextFormat> {
                let format = write.CreateTextFormat(
                    w!("Segoe UI Variable Text"),
                    None,
                    weight,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    w!(""),
                )?;
                format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
                format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
                let trimming = DWRITE_TRIMMING {
                    granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                    ..Default::default()
                };
                format.SetTrimming(&trimming, &write.CreateEllipsisTrimmingSign(&format)?)?;
                Ok(format)
            };

            let target = composition.CreateTargetForHwnd(hwnd, true)?;
            let root = composition.CreateVisual()?;
            root.SetContent(&swap_chain)?;
            target.SetRoot(&root)?;
            composition.Commit()?;
            let time = text(DWRITE_FONT_WEIGHT_NORMAL, 10.5)?;
            time.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
            Ok(Self {
                time,
                artwork: None,
                equalizer,
                title: text(DWRITE_FONT_WEIGHT_SEMI_BOLD, 12.5)?,
                artist: text(DWRITE_FONT_WEIGHT_NORMAL, 12.0)?,
                context,
                swap_chain,
                composition,
                root,
                _target: target,
            })
        }
    }

    /// Stops the animation while the notch is hidden.
    pub fn hide(&mut self) {
        let _ = self.animate(false);
    }

    fn animate(&mut self, on: bool) -> Result<()> {
        if self.equalizer.show(&self.root, on)? {
            unsafe { self.composition.Commit()? };
        }
        Ok(())
    }

    pub fn draw(&mut self, scene: &Scene) -> Result<()> {
        let Scene { content, expanded, glass, width, .. } = *scene;
        self.update_artwork(content.artwork.as_ref());
        let (height, radius) = if expanded {
            (layout::EXPANDED_HEIGHT, layout::EXPANDED_RADIUS)
        } else {
            (layout::COMPACT_HEIGHT, layout::COMPACT_RADIUS)
        };
        let c = &self.context;
        unsafe {
            c.BeginDraw();
            c.Clear(None);
            // The top corners sit above the screen edge, so only the bottom is round.
            let pill = rect(MARGIN, -radius, width, height + radius);
            // It would show through glass, which has its own rim.
            let shadow: &[(f32, f32)] =
                if glass { &[] } else { &[(5.0, 0.05), (3.0, 0.08), (1.0, 0.12)] };
            for &(grow, alpha) in shadow {
                let shadow = D2D_RECT_F {
                    left: pill.left - grow,
                    top: pill.top,
                    right: pill.right + grow,
                    bottom: pill.bottom + grow,
                };
                c.FillRoundedRectangle(&rounded(shadow, radius + grow), &self.brush(0.0, alpha)?);
            }
            c.FillRoundedRectangle(
                &rounded(pill, radius),
                &self.brush(0.06, if glass { GLASS_DARKNESS } else { 1.0 })?,
            );

            let white = self.brush(1.0, 0.95)?;
            let gray = self.brush(1.0, 0.6)?;
            let faint = self.brush(1.0, 0.25)?;
            self.draw_artwork(expanded, &faint)?;
            self.text(&content.title, &self.title, layout::title(expanded, width), &white);
            if expanded {
                self.text(&content.artist, &self.artist, layout::artist(width), &gray);
                self.draw_timeline(scene, &white, &gray, &faint);
            }
            for (action, area) in layout::buttons(expanded, width) {
                let enabled = layout::is_enabled(action, content.controls);
                self.icon(action, area, content.playing, if enabled { &white } else { &faint })?;
            }
            c.EndDraw(None, None)?;
            self.swap_chain.Present(1, DXGI_PRESENT(0)).ok()?;
        }
        self.animate(content.playing && !expanded)
    }

    fn update_artwork(&mut self, artwork: Option<&Artwork>) {
        if self.artwork.as_ref().map(|(current, _)| current) == artwork {
            return;
        }
        self.artwork = artwork.and_then(|artwork| {
            let pixels = &artwork.0;
            let properties = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                ..Default::default()
            };
            let size = D2D_SIZE_U { width: pixels.width, height: pixels.height };
            let data = Some(pixels.data.as_ptr().cast());
            let bitmap =
                unsafe { self.context.CreateBitmap(size, data, pixels.width * 4, &properties) };
            Some((artwork.clone(), bitmap.ok()?))
        });
    }

    /// The centre square of the album art, or a plain tile without any.
    unsafe fn draw_artwork(&self, expanded: bool, empty: &ID2D1SolidColorBrush) -> Result<()> {
        let area = layout::artwork(expanded);
        let tile = rounded(place(area), if expanded { 8.0 } else { 4.0 });
        unsafe {
            let Some((artwork, bitmap)) = &self.artwork else {
                self.context.FillRoundedRectangle(&tile, empty);
                return Ok(());
            };
            let (w, h) = (artwork.0.width as f32, artwork.0.height as f32);
            let scale = area.width / w.min(h);
            let brush = self.context.CreateBitmapBrush(bitmap, None, None)?;
            brush.SetInterpolationMode1(D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC);
            brush.SetTransform(&Matrix3x2 {
                m11: scale,
                m12: 0.0,
                m21: 0.0,
                m22: scale,
                m31: tile.rect.left - (w * scale - area.width) / 2.0,
                m32: tile.rect.top - (h * scale - area.height) / 2.0,
            });
            self.context.FillRoundedRectangle(&tile, &brush);
        }
        Ok(())
    }

    unsafe fn draw_timeline(
        &self,
        scene: &Scene,
        done: &ID2D1SolidColorBrush,
        label: &ID2D1SolidColorBrush,
        rest: &ID2D1SolidColorBrush,
    ) {
        let (Some(position), Some(timeline)) = (scene.position, scene.content.timeline) else {
            return;
        };
        let bar = layout::seek_bar(scene.width);
        let fraction = (position as f32 / timeline.length as f32).clamp(0.0, 1.0);
        let filled = Area { width: bar.width * fraction, ..bar };
        let seconds = |ticks: i64| format_time(ticks / crate::TICKS_PER_SECOND);
        let label_area = |x| Area { x, y: bar.y - 8.0, width: 52.0, height: 20.0 };
        unsafe {
            self.context.FillRoundedRectangle(&rounded(place(bar), 2.0), rest);
            self.context.FillRoundedRectangle(&rounded(place(filled), 2.0), done);
            self.text(&seconds(position), &self.time, label_area(bar.x - 54.0), label);
            let end = bar.x + bar.width + 2.0;
            self.text(&seconds(timeline.length), &self.time, label_area(end), label);
        }
    }

    unsafe fn text(
        &self,
        text: &str,
        format: &IDWriteTextFormat,
        area: Area,
        brush: &ID2D1SolidColorBrush,
    ) {
        let text: Vec<u16> = text.encode_utf16().collect();
        unsafe {
            self.context.DrawText(
                &text,
                format,
                &place(area),
                brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP | D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        }
    }

    /// Icons are drawn as shapes, so they do not depend on an installed font.
    unsafe fn icon(
        &self,
        action: Action,
        area: Area,
        playing: bool,
        brush: &ID2D1SolidColorBrush,
    ) -> Result<()> {
        let s = area.width * 0.17;
        let cx = MARGIN + area.x + area.width / 2.0;
        let cy = area.y + area.height / 2.0;
        let bar = |x: f32, width: f32| unsafe {
            let shape = rect(x - width / 2.0, cy - s * 1.1, width, s * 2.2);
            self.context.FillRectangle(&shape, brush)
        };
        match action {
            Action::PlayPause if playing => {
                bar(cx - s * 0.55, s * 0.55);
                bar(cx + s * 0.55, s * 0.55);
            }
            Action::PlayPause => unsafe { self.triangle(cx, cy, s, brush)? },
            Action::Next => {
                unsafe { self.triangle(cx - s * 0.2, cy, s, brush)? };
                bar(cx + s, s * 0.35);
            }
            Action::Previous => {
                unsafe { self.triangle(cx + s * 0.2, cy, -s, brush)? };
                bar(cx - s, s * 0.35);
            }
            Action::Seek(_) => {}
        }
        Ok(())
    }

    /// Points right for a positive `size`, left for a negative one.
    unsafe fn triangle(
        &self,
        cx: f32,
        cy: f32,
        size: f32,
        brush: &ID2D1SolidColorBrush,
    ) -> Result<()> {
        let half = size.abs() * 1.15;
        unsafe {
            let geometry = self.context.GetFactory()?.CreatePathGeometry()?;
            let sink = geometry.Open()?;
            let start = Vector2 { x: cx - size, y: cy - half };
            sink.BeginFigure(start, D2D1_FIGURE_BEGIN_FILLED);
            sink.AddLine(Vector2 { x: cx + size, y: cy });
            sink.AddLine(Vector2 { x: cx - size, y: cy + half });
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            sink.Close()?;
            self.context.FillGeometry(&geometry, brush, None);
        }
        Ok(())
    }

    unsafe fn brush(&self, level: f32, alpha: f32) -> Result<ID2D1SolidColorBrush> {
        let color = D2D1_COLOR_F { r: level, g: level, b: level, a: alpha };
        unsafe { self.context.CreateSolidColorBrush(&color, None) }
    }
}

fn rect(x: f32, y: f32, width: f32, height: f32) -> D2D_RECT_F {
    D2D_RECT_F { left: x, top: y, right: x + width, bottom: y + height }
}

/// From pill coordinates to window coordinates.
fn place(area: Area) -> D2D_RECT_F {
    rect(MARGIN + area.x, area.y, area.width, area.height)
}

fn rounded(rect: D2D_RECT_F, radius: f32) -> D2D1_ROUNDED_RECT {
    D2D1_ROUNDED_RECT { rect, radiusX: radius, radiusY: radius }
}
