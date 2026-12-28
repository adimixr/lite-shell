//! Drawing with Direct2D into the device contexts that Windows hands us.
//!
//! Rendered in software: the window is small and mostly still, and a graphics
//! device would cost more memory than everything else here.

use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Registry::*;
use windows::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
use windows::Win32::UI::WindowsAndMessaging::{SPI_GETHIGHCONTRAST, SystemParametersInfoW};
use windows::core::{PCWSTR, Result, w};
use windows_numerics::{Matrix3x2, Vector2};

pub type Color = D2D1_COLOR_F;

pub const fn rgb(hex: u32) -> Color {
    Color {
        r: (hex >> 16 & 0xFF) as f32 / 255.0,
        g: (hex >> 8 & 0xFF) as f32 / 255.0,
        b: (hex & 0xFF) as f32 / 255.0,
        a: 1.0,
    }
}

pub const fn fade(color: Color, alpha: f32) -> Color {
    Color { a: alpha, ..color }
}

fn mix(a: Color, b: Color, amount: f32) -> Color {
    let part = |a: f32, b: f32| a + (b - a) * amount;
    Color { r: part(a.r, b.r), g: part(a.g, b.g), b: part(a.b, b.b), a: 1.0 }
}

pub fn colorref(c: Color) -> windows::Win32::Foundation::COLORREF {
    let part = |v: f32| (v * 255.0).round() as u32;
    windows::Win32::Foundation::COLORREF(part(c.r) | part(c.g) << 8 | part(c.b) << 16)
}

/// Follows the light or dark mode, the accent colour and high contrast.
#[derive(Clone, Copy)]
pub struct Palette {
    pub dark: bool,
    pub back: Color,
    pub card: Color,
    pub line: Color,
    pub text: Color,
    pub dim: Color,
    pub control: Color,
    pub hot: Color,
    pub accent: Color,
    pub on_accent: Color,
    pub warning: Color,
}

impl Palette {
    pub fn current() -> Self {
        if high_contrast() {
            let system = |index| {
                let c = unsafe { GetSysColor(index) };
                rgb((c & 0xFF) << 16 | (c & 0xFF00) | (c >> 16 & 0xFF))
            };
            let (back, text) = (system(COLOR_WINDOW), system(COLOR_WINDOWTEXT));
            return Self {
                dark: back.g < 0.5,
                back,
                card: back,
                line: text,
                text,
                dim: text,
                control: back,
                hot: mix(back, text, 0.25),
                accent: system(COLOR_HIGHLIGHT),
                on_accent: system(COLOR_HIGHLIGHTTEXT),
                warning: back,
            };
        }
        let theme = w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
        let dark = match crate::test_setting("LITE_SHELL_TEST_THEME") {
            Some(theme) => theme == "dark",
            None => registry(theme, w!("AppsUseLightTheme")) == Some(0),
        };
        // Stored as blue, green, red.
        let accent = registry(w!(r"Software\Microsoft\Windows\DWM"), w!("AccentColor"))
            .map_or(rgb(0x0067C0), |c| rgb((c & 0xFF) << 16 | (c & 0xFF00) | (c >> 16 & 0xFF)));
        let accent = if dark { mix(accent, rgb(0xFFFFFF), 0.4) } else { accent };
        let bright = accent.r * 0.3 + accent.g * 0.59 + accent.b * 0.11 > 0.55;
        let on_accent = if bright { rgb(0x000000) } else { rgb(0xFFFFFF) };
        if dark {
            Self {
                dark,
                back: rgb(0x202020),
                card: rgb(0x2B2B2B),
                line: rgb(0x3A3A3A),
                text: rgb(0xFFFFFF),
                dim: rgb(0xB4B4B4),
                control: rgb(0x373737),
                hot: rgb(0x343434),
                accent,
                on_accent,
                warning: rgb(0x433519),
            }
        } else {
            Self {
                dark,
                back: rgb(0xF3F3F3),
                card: rgb(0xFCFCFC),
                line: rgb(0xE2E2E2),
                text: rgb(0x1A1A1A),
                dim: rgb(0x5C5C5C),
                control: rgb(0xFFFFFF),
                hot: rgb(0xEDEDED),
                accent,
                on_accent,
                warning: rgb(0xFFF4CE),
            }
        }
    }
}

fn high_contrast() -> bool {
    if crate::test_setting("LITE_SHELL_TEST_THEME").is_some_and(|t| t == "contrast") {
        return true;
    }
    let mut info =
        HIGHCONTRASTW { cbSize: size_of::<HIGHCONTRASTW>() as u32, ..Default::default() };
    unsafe {
        SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            info.cbSize,
            Some((&raw mut info).cast()),
            Default::default(),
        )
        .is_ok()
            && info.dwFlags.contains(HCF_HIGHCONTRASTON)
    }
}

fn registry(key: PCWSTR, name: PCWSTR) -> Option<u32> {
    let (mut value, mut size) = (0u32, 4);
    let data = Some((&raw mut value).cast());
    let result = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, key, name, RRF_RT_REG_DWORD, None, data, Some(&mut size))
    };
    result.is_ok().then_some(value)
}

/// Left, top, width and height in units of 1/96 inch.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Area(pub f32, pub f32, pub f32, pub f32);

impl Area {
    pub fn inset(self, by: f32) -> Self {
        Self(self.0 + by, self.1 + by, self.2 - by * 2.0, self.3 - by * 2.0)
    }

    pub fn contains(self, other: Self) -> bool {
        self.0 <= other.0
            && self.1 <= other.1
            && self.0 + self.2 >= other.0 + other.2
            && self.1 + self.3 >= other.1 + other.3
    }

    fn rect(self) -> D2D_RECT_F {
        D2D_RECT_F { left: self.0, top: self.1, right: self.0 + self.2, bottom: self.1 + self.3 }
    }
}

#[derive(Clone, Copy)]
pub enum Font {
    Title,
    Strong,
    Body,
    Small,
    Icon,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Align {
    Left,
    Center,
    Right,
}

/// Premultiplied BGRA.
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

pub struct Canvas {
    target: ID2D1DCRenderTarget,
    fonts: [IDWriteTextFormat; 5],
}

impl Canvas {
    pub fn new() -> Result<Self> {
        unsafe {
            let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let target = factory.CreateDCRenderTarget(&D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_IGNORE,
                },
                ..Default::default()
            })?;
            let write: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let font = |family, weight, size| -> Result<IDWriteTextFormat> {
                let font = write.CreateTextFormat(
                    family,
                    None,
                    weight,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    w!(""),
                )?;
                let trimming = DWRITE_TRIMMING {
                    granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                    ..Default::default()
                };
                font.SetTrimming(&trimming, &write.CreateEllipsisTrimmingSign(&font)?)?;
                Ok(font)
            };
            let text = w!("Segoe UI Variable Text");
            let fonts = [
                font(w!("Segoe UI Variable Display"), DWRITE_FONT_WEIGHT_SEMI_BOLD, 24.0)?,
                font(text, DWRITE_FONT_WEIGHT_SEMI_BOLD, 14.0)?,
                font(text, DWRITE_FONT_WEIGHT_NORMAL, 14.0)?,
                font(text, DWRITE_FONT_WEIGHT_NORMAL, 12.0)?,
                font(w!("Segoe Fluent Icons"), DWRITE_FONT_WEIGHT_NORMAL, 16.0)?,
            ];
            Ok(Self { target, fonts })
        }
    }

    /// Everything `draw` does appears at once, so nothing flickers.
    pub fn paint(&self, hdc: HDC, area: RECT, scale: f32, back: Color, draw: impl FnOnce(&Self)) {
        unsafe {
            if self.target.BindDC(hdc, &area).is_err() {
                return;
            }
            self.target.SetDpi(96.0 * scale, 96.0 * scale);
            self.target.BeginDraw();
            self.target.Clear(Some(&back));
            draw(self);
            let _ = self.target.EndDraw(None, None);
        }
    }

    fn with_brush(&self, color: Color, f: impl FnOnce(&ID2D1SolidColorBrush)) {
        if let Ok(brush) = unsafe { self.target.CreateSolidColorBrush(&color, None) } {
            f(&brush);
        }
    }

    pub fn fill(&self, area: Area, radius: f32, color: Color) {
        self.with_brush(color, |brush| unsafe {
            self.target.FillRoundedRectangle(&rounded(area, radius), brush);
        });
    }

    /// Draws just inside the area.
    pub fn outline(&self, area: Area, radius: f32, width: f32, color: Color) {
        let area = area.inset(width / 2.0);
        self.with_brush(color, |brush| unsafe {
            self.target.DrawRoundedRectangle(&rounded(area, radius), brush, width, None);
        });
    }

    pub fn circle(&self, x: f32, y: f32, radius: f32, color: Color) {
        self.with_brush(color, |brush| unsafe {
            let point = Vector2 { x, y };
            let ellipse = D2D1_ELLIPSE { point, radiusX: radius, radiusY: radius };
            self.target.FillEllipse(&ellipse, brush);
        });
    }

    pub fn text(&self, text: &str, font: Font, area: Area, align: Align, wrap: bool, color: Color) {
        let text: Vec<u16> = text.encode_utf16().collect();
        let font = &self.fonts[font as usize];
        self.with_brush(color, |brush| unsafe {
            let _ = font.SetTextAlignment(match align {
                Align::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
                Align::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
                Align::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
            });
            let _ = font.SetWordWrapping(if wrap {
                DWRITE_WORD_WRAPPING_WRAP
            } else {
                DWRITE_WORD_WRAPPING_NO_WRAP
            });
            let _ = font.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            self.target.DrawText(
                &text,
                font,
                &area.rect(),
                brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        });
    }

    /// Fills the area with the middle of the picture.
    pub fn picture(&self, picture: &Picture, area: Area, radius: f32) {
        let properties = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_IGNORE,
            },
            dpiX: 96.0,
            dpiY: 96.0,
        };
        let size = D2D_SIZE_U { width: picture.width, height: picture.height };
        let (width, height) = (picture.width as f32, picture.height as f32);
        let scale = (area.2 / width).max(area.3 / height);
        unsafe {
            let data = Some(picture.pixels.as_ptr().cast());
            let Ok(bitmap) = self.target.CreateBitmap(size, data, picture.width * 4, &properties)
            else {
                return;
            };
            let Ok(brush) = self.target.CreateBitmapBrush(&bitmap, None, None) else { return };
            brush.SetTransform(&Matrix3x2 {
                m11: scale,
                m12: 0.0,
                m21: 0.0,
                m22: scale,
                m31: area.0 + (area.2 - width * scale) / 2.0,
                m32: area.1 + (area.3 - height * scale) / 2.0,
            });
            self.target.FillRoundedRectangle(&rounded(area, radius), &brush);
        }
    }

    /// Draws only inside `area`.
    pub fn clipped(&self, area: Area, draw: impl FnOnce(&Self)) {
        unsafe {
            self.target.PushAxisAlignedClip(&area.rect(), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            draw(self);
            self.target.PopAxisAlignedClip();
        }
    }
}

fn rounded(area: Area, radius: f32) -> D2D1_ROUNDED_RECT {
    D2D1_ROUNDED_RECT { rect: area.rect(), radiusX: radius, radiusY: radius }
}
