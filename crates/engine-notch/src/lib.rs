//! The media notch: a small pill at the top centre of the primary monitor
//! that never covers another window's caption buttons.

mod artwork;
mod content;
mod equalizer;
mod layout;
mod media;
mod paint;
mod state;
mod window;

use std::time::Duration;

pub use content::{Artwork, Content, Controls, TICKS_PER_SECOND, Timeline};
pub use media::Media;
pub use state::Mode;
pub use window::{Backdrop, Notch};

/// What the user pressed on the notch.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    Previous,
    PlayPause,
    Next,
    /// A position from 0.0 (start) to 1.0 (end).
    Seek(f32),
}

#[derive(Clone, Copy, Debug)]
pub struct Options {
    /// Behaviour when a window touches the top edge under the notch.
    pub mode: Mode,
    /// Virtual-key code combined with Ctrl+Alt to bring back a hidden notch.
    pub hotkey: u32,
    /// How long the notch stays after the media is paused.
    pub hide_after_pause: Duration,
}

impl Default for Options {
    fn default() -> Self {
        Self { mode: Mode::AutoHide, hotkey: 'M' as u32, hide_after_pause: Duration::from_secs(30) }
    }
}
