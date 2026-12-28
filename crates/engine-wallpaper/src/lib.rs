//! Live wallpaper behind the desktop icons (Windows 11 24H2 and later).
//!
//! Two threads per monitor: one owns the desktop child window and only pumps
//! messages, because its input queue is shared with Explorer's; the other does
//! all GPU and decoder work. No function here waits for either of them, except
//! when a [`Wallpaper`] is dropped.

mod desktop;
mod gfx;
mod gif;
mod picture;
mod player;
mod render;
mod still;
mod video;

use std::path::PathBuf;
use std::sync::mpsc::{Sender, channel};
use std::thread::JoinHandle;
use std::time::Duration;

pub use engine_glass::{Region, Style};
pub use picture::is_still;
use windows::core::Error;

use desktop::DesktopWindow;
use render::Command;

#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    /// Red, green, blue and alpha, each 0.0 to 1.0.
    Color([f32; 4]),
    /// A picture, GIF or video. The type is taken from the extension.
    File(PathBuf),
}

/// A monitor in screen pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bounds {
    pub left: i32,
    pub top: i32,
    pub width: u32,
    pub height: u32,
}

/// News for the owner. Sent from a background thread.
#[derive(Clone, Debug)]
pub enum Notice {
    Showing {
        width: u32,
        height: u32,
    },
    /// The file could not be opened or decoded, often because a codec is
    /// missing. The previous picture stays.
    OpenFailed(Error),
    /// This desktop does not support wallpapers of this kind.
    AttachFailed(Error),
    DecoderReleased,
    /// The graphics device could not be restored. The wallpaper has stopped.
    RenderFailed(Error),
}

/// A wallpaper on one monitor. Dropping it removes the window.
pub struct Wallpaper {
    bounds: Bounds,
    commands: Sender<Command>,
    render: Option<JoinHandle<()>>,
    window: Option<DesktopWindow>,
}

impl Wallpaper {
    /// `release_after` is how long a paused video keeps its decoder in memory.
    pub fn start(
        source: Source,
        bounds: Bounds,
        release_after: Duration,
        notify: impl Fn(Notice) + Send + 'static,
    ) -> Self {
        let (commands, receiver) = channel();
        let render = std::thread::Builder::new()
            .name("wallpaper-render".into())
            .spawn(move || render::run(source, release_after, receiver, Box::new(notify)))
            .ok();
        let mut wallpaper = Self { bounds, commands, render, window: None };
        wallpaper.reattach();
        wallpaper
    }

    pub fn set_source(&self, source: Source) {
        self.send(Command::SetSource(source));
    }

    pub fn pause(&self) {
        self.send(Command::Pause);
    }

    pub fn resume(&self) {
        self.send(Command::Resume);
    }

    /// Glass areas, in pixels relative to this monitor.
    pub fn set_glass(&self, regions: Vec<Region>, style: Style) {
        self.send(Command::SetGlass(regions, style));
    }

    /// Call after `TaskbarCreated`: Explorer destroyed the old window.
    pub fn reattach(&mut self) {
        self.window = None;
        let commands = self.commands.clone();
        self.window = DesktopWindow::create(self.bounds, move |target| {
            let _ = commands.send(Command::Retarget(target));
        });
    }

    /// Behaves as if the graphics driver had been reset. For tests.
    #[cfg(feature = "test-hooks")]
    pub fn simulate_device_loss(&self) {
        self.send(Command::LoseDevice);
    }

    fn send(&self, command: Command) {
        let _ = self.commands.send(command);
    }
}

impl Drop for Wallpaper {
    fn drop(&mut self) {
        self.send(Command::Stop);
        if let Some(render) = self.render.take() {
            let _ = render.join();
        }
        self.window = None;
    }
}
