//! What is being shown, and shared picture helpers.

use std::path::Path;

use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows::core::Result;

use crate::gfx::Gfx;
use crate::gif::Gif;
use crate::player::Player;
use crate::still;

pub enum Picture {
    Color([f32; 4]),
    /// Already the size of the screen: a photo, or the last frame of a video
    /// whose decoder has been released.
    Still(ID3D11Texture2D),
    Gif(Box<Gif>),
    Video(Box<Player>),
}

impl Picture {
    /// `position` continues a video where it was, in 100 ns units.
    pub fn open(gfx: &Gfx, screen: (u32, u32), path: &Path, position: i64) -> Result<Self> {
        // Media Foundation also accepts web addresses; we only want local files.
        if !path.is_absolute() || !path.is_file() {
            return Err(windows::Win32::Foundation::ERROR_FILE_NOT_FOUND.to_hresult().into());
        }
        if is_still(path) {
            return Ok(Self::Still(still::load(gfx, screen, path)?));
        }
        match extension(path).as_deref() {
            Some("gif") => Ok(Self::Gif(Box::new(Gif::open(gfx, screen, path)?))),
            _ => Ok(Self::Video(Box::new(Player::open(gfx, screen, path, position)?))),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Crop {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// The centred part of a picture that fills the screen without distortion.
pub fn cover(picture: (u32, u32), screen: (u32, u32)) -> Crop {
    let (pw, ph) = (picture.0 as u64, picture.1 as u64);
    let (sw, sh) = (screen.0.max(1) as u64, screen.1.max(1) as u64);
    let (width, height) =
        if pw * sh > ph * sw { ((ph * sw / sh).max(1), ph) } else { (pw, (pw * sh / sw).max(1)) };
    Crop {
        x: ((pw - width.min(pw)) / 2) as u32,
        y: ((ph - height.min(ph)) / 2) as u32,
        width: width as u32,
        height: height as u32,
    }
}

fn extension(path: &Path) -> Option<String> {
    Some(path.extension()?.to_string_lossy().to_ascii_lowercase())
}

/// Whether the file is a photo, which has nothing to pause.
pub fn is_still(path: &Path) -> bool {
    matches!(extension(path).as_deref(), Some("png" | "jpg" | "jpeg" | "bmp" | "webp"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edges(c: Crop) -> (u32, u32, u32, u32) {
        (c.x, c.y, c.width, c.height)
    }

    #[test]
    fn wide_pictures_are_cropped_at_the_sides() {
        assert_eq!(edges(cover((1920, 1080), (1920, 1200))), (96, 0, 1728, 1080));
    }

    #[test]
    fn tall_pictures_are_cropped_at_top_and_bottom() {
        assert_eq!(edges(cover((1080, 1920), (1920, 1080))), (0, 656, 1080, 607));
    }

    #[test]
    fn matching_shapes_are_not_cropped() {
        assert_eq!(edges(cover((3840, 2160), (1920, 1080))), (0, 0, 3840, 2160));
    }

    #[test]
    fn the_crop_is_never_empty_or_outside() {
        for picture in [(1, 1), (1, 9000), (9000, 1), (3, 2)] {
            let c = cover(picture, (1920, 1200));
            assert!(c.width >= 1 && c.height >= 1, "{picture:?}");
            assert!(c.x + c.width <= picture.0 && c.y + c.height <= picture.1, "{picture:?}");
        }
    }
}
