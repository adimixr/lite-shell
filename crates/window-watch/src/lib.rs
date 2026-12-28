//! Watches other apps' windows and decides where the notch may appear and
//! whether a monitor is covered.
//!
//! `geometry` and `placement` are pure arithmetic over rectangles in physical
//! pixels, so they can be tested without real windows.

mod desktop;
mod events;
mod geometry;
mod placement;

pub use desktop::{is_fullscreen, visible_windows};
pub use events::{Change, Watcher};
pub use geometry::{Rect, is_covered};
pub use placement::{Verdict, WindowInfo, caption_area, evaluate, nearest_free_x};
