//! The render thread. It blocks on its command channel whenever nothing is
//! moving, so a paused or still wallpaper causes no wake-ups.

use std::collections::VecDeque;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use engine_glass::{Glass, Region, Style};
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows::Win32::Graphics::DirectComposition::DCompositionWaitForCompositorClock;
use windows::Win32::Media::MediaFoundation::{MF_VERSION, MFSTARTUP_LITE, MFShutdown, MFStartup};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::core::{Error, Result};

use crate::desktop::Target;
use crate::gfx::{Gfx, Surface};
use crate::picture::Picture;
use crate::{Notice, Source};

/// A driver update can take a while before a new device can be created.
const RECOVERY_ATTEMPTS: u32 = 20;
const RECOVERY_DELAY: Duration = Duration::from_millis(500);

pub enum Command {
    SetSource(Source),
    SetGlass(Vec<Region>, Style),
    Pause,
    Resume,
    Retarget(Result<Target>),
    #[cfg(feature = "test-hooks")]
    LoseDevice,
    Stop,
}

type Notify = Box<dyn Fn(Notice)>;

pub fn run(source: Source, release_after: Duration, commands: Receiver<Command>, notify: Notify) {
    unsafe {
        let com = CoInitializeEx(None, COINIT_MULTITHREADED);
        let result = MFStartup(MF_VERSION, MFSTARTUP_LITE).and_then(|_| {
            let result =
                Renderer::new(source, release_after, &notify).and_then(|mut r| r.run(&commands));
            let _ = MFShutdown();
            result
        });
        if let Err(e) = result {
            notify(Notice::RenderFailed(e));
        }
        if com.is_ok() {
            CoUninitialize();
        }
    }
}

struct Renderer<'a> {
    // Field order is drop order: everything goes before the device.
    picture: Option<Picture>,
    surface: Option<Surface>,
    /// Made when first needed: shaders make the graphics driver load its
    /// compiler, which costs tens of megabytes.
    glass: Option<Glass>,
    gfx: Gfx,

    source: Source,
    target: Option<Target>,
    regions: Vec<Region>,
    style: Style,
    notify: &'a Notify,
    /// How long a paused decoder is kept before its memory is released.
    release_after: Duration,
    /// Where to continue the video after its decoder was released.
    position: i64,
    paused_at: Option<Instant>,
    /// The picture is the last frame of a video whose decoder was closed.
    released: bool,
    #[cfg(feature = "frame-stats")]
    stats: FrameStats,
}

impl<'a> Renderer<'a> {
    fn new(source: Source, release_after: Duration, notify: &'a Notify) -> Result<Self> {
        let gfx = Gfx::new()?;
        Ok(Self {
            picture: None,
            surface: None,
            glass: None,
            gfx,
            source,
            target: None,
            regions: Vec::new(),
            style: Style::default(),
            notify,
            release_after,
            position: 0,
            paused_at: None,
            released: false,
            #[cfg(feature = "frame-stats")]
            stats: FrameStats::default(),
        })
    }

    fn run(&mut self, commands: &Receiver<Command>) -> Result<()> {
        // Commands that arrived while the device was being restored.
        let mut waiting = VecDeque::new();
        loop {
            let command = match (waiting.pop_front(), self.wait()) {
                (Some(command), _) => Ok(command),
                (None, None) => commands.recv().map_err(|_| RecvTimeoutError::Disconnected),
                (None, Some(time)) => commands.recv_timeout(time),
            };
            let result = match command {
                Ok(Command::Stop) | Err(RecvTimeoutError::Disconnected) => return Ok(()),
                Ok(command) => self.handle(command),
                Err(RecvTimeoutError::Timeout) => self.tick(),
            };
            match result {
                Err(e) if self.gfx.is_lost(&e) => {
                    if !self.recover(commands, &mut waiting)? {
                        return Ok(());
                    }
                }
                other => other?,
            }
        }
    }

    /// How long to sleep if no command arrives. `None` means indefinitely.
    fn wait(&self) -> Option<Duration> {
        match (&self.picture, self.paused_at) {
            (Some(Picture::Video(_)), None) => Some(Duration::ZERO),
            (Some(Picture::Video(_)), Some(since)) => {
                Some(self.release_after.saturating_sub(since.elapsed()))
            }
            (Some(Picture::Gif(gif)), None) => gif.wait(),
            _ => None,
        }
    }

    fn tick(&mut self) -> Result<()> {
        if self.paused_at.is_some() {
            return self.release_decoder();
        }
        let Some(surface) = &self.surface else { return Ok(()) };
        let back = surface.back_buffer()?;
        let result = match &mut self.picture {
            Some(Picture::Video(player)) => {
                unsafe { DCompositionWaitForCompositorClock(None, 100) };
                match player.draw(&back) {
                    Ok(false) => return Ok(()),
                    result => result.map(drop),
                }
            }
            Some(Picture::Gif(gif)) => match gif.advance(&self.gfx) {
                Ok(()) => return self.show(),
                result => result,
            },
            _ => return Ok(()),
        };
        match result {
            Ok(()) => self.finish(&back),
            Err(e) if self.gfx.is_lost(&e) => Err(e),
            Err(e) => {
                // A damaged file: keep the last good picture on screen.
                self.picture = None;
                (self.notify)(Notice::OpenFailed(e));
                Ok(())
            }
        }
    }

    fn release_decoder(&mut self) -> Result<()> {
        if self.close_video()? {
            self.released = true;
            (self.notify)(Notice::DecoderReleased);
        }
        Ok(())
    }

    /// Replaces a video with its last frame, so that glass can still be
    /// redrawn over it. Returns false if no video is open.
    ///
    /// The driver returns the memory of a decoder, hundreds of megabytes for a
    /// 4K video, only together with the device. So that is replaced as well.
    fn close_video(&mut self) -> Result<bool> {
        let (Some(Picture::Video(player)), Some(surface), Some(target)) =
            (&self.picture, &self.surface, self.target)
        else {
            return Ok(false);
        };
        self.position = player.position();
        let size = surface.size;
        let last = self.gfx.texture(size)?;
        player.redraw(&last)?;
        let pixels = self.gfx.download(&last, size)?;
        let replacement = Gfx::new().and_then(|gfx| {
            let last = gfx.upload(size, &pixels)?;
            let surface = Surface::new(&gfx, target, !surface.in_front)?;
            Ok((gfx, last, surface))
        });
        let Ok((gfx, last, surface)) = replacement else {
            // Not worth failing for: only the memory stays in use.
            self.picture = Some(Picture::Still(last));
            self.gfx.release_memory();
            return Ok(true);
        };
        self.picture = Some(Picture::Still(last));
        self.glass = None;
        let old_surface = self.surface.replace(surface);
        let old_gfx = std::mem::replace(&mut self.gfx, gfx);
        self.show()?;
        // The new surface must be on screen before the old one goes.
        for _ in 0..2 {
            unsafe { DCompositionWaitForCompositorClock(None, 100) };
        }
        drop(old_surface);
        old_gfx.release_memory();
        drop(old_gfx);
        self.gfx.release_memory();
        Ok(true)
    }

    fn handle(&mut self, command: Command) -> Result<()> {
        match command {
            Command::SetSource(source) => {
                // Two decoders at once would need twice the memory.
                self.close_video()?;
                self.source = source;
                self.position = 0;
                self.open()
            }
            Command::SetGlass(regions, style) => {
                if (&self.regions, self.style) == (&regions, style) {
                    return Ok(());
                }
                (self.regions, self.style) = (regions, style);
                // A playing video picks this up with its next frame.
                if self.wait() == Some(Duration::ZERO) { Ok(()) } else { self.show() }
            }
            Command::Pause => {
                if self.paused_at.is_none() {
                    self.paused_at = Some(Instant::now());
                    if let Some(Picture::Video(player)) = &mut self.picture {
                        player.pause();
                    }
                }
                Ok(())
            }
            Command::Resume => {
                if self.paused_at.take().is_none() {
                    return Ok(());
                }
                if self.released {
                    return self.open();
                }
                if let Some(Picture::Video(player)) = &mut self.picture {
                    player.play();
                }
                Ok(())
            }
            Command::Retarget(Ok(target)) => {
                let resized = self
                    .target
                    .is_none_or(|t| (t.width, t.height) != (target.width, target.height));
                self.target = Some(target);
                self.surface = None;
                self.surface = match Surface::new(&self.gfx, target, true) {
                    Err(e) if self.gfx.is_lost(&e) => return Err(e),
                    // Explorer has gone again. A new target will follow.
                    result => result.ok(),
                };
                if resized || self.picture.is_none() { self.open() } else { self.show() }
            }
            Command::Retarget(Err(e)) => {
                (self.notify)(Notice::AttachFailed(e));
                Ok(())
            }
            #[cfg(feature = "test-hooks")]
            Command::LoseDevice => {
                Err(windows::Win32::Graphics::Dxgi::DXGI_ERROR_DEVICE_REMOVED.into())
            }
            Command::Stop => Ok(()),
        }
    }

    /// Opens the source. If that fails, the previous picture stays.
    fn open(&mut self) -> Result<()> {
        let Some(size) = self.surface.as_ref().map(|s| s.size) else {
            self.picture = None; // opened once there is a window again
            return Ok(());
        };
        let opened = match &self.source {
            Source::Color(color) => Ok(Picture::Color(*color)),
            Source::File(path) => Picture::open(&self.gfx, size, path, self.position),
        };
        match opened {
            Ok(mut picture) => {
                let (mut width, mut height) = size;
                if let Picture::Video(player) = &mut picture {
                    (width, height) = player.size;
                    if self.paused_at.is_some() {
                        // Show the first frame, then stay paused.
                        self.paused_at = Some(Instant::now());
                        player.pause();
                    }
                }
                let still = matches!(picture, Picture::Still(_));
                let previous = self.picture.replace(picture);
                // Some problems only show up when drawing, such as a video that
                // the GPU cannot decode.
                if let Err(e) = self.show() {
                    self.picture = previous;
                    return self.open_failed(e);
                }
                self.released = false;
                drop(previous);
                if still {
                    // Loading a photo needs far more memory than showing it.
                    self.gfx.release_memory();
                }
                (self.notify)(Notice::Showing { width, height });
                Ok(())
            }
            Err(e) => self.open_failed(e),
        }
    }

    fn open_failed(&mut self, error: Error) -> Result<()> {
        if self.gfx.is_lost(&error) {
            return Err(error);
        }
        (self.notify)(Notice::OpenFailed(error));
        Ok(())
    }

    /// Draws the current picture again.
    fn show(&mut self) -> Result<()> {
        let (Some(surface), Some(picture)) = (&self.surface, &mut self.picture) else {
            return Ok(());
        };
        let back = surface.back_buffer()?;
        match picture {
            Picture::Color(color) => unsafe {
                let mut view = None;
                self.gfx.device.CreateRenderTargetView(&back, None, Some(&mut view))?;
                if let Some(view) = &view {
                    self.gfx.context.ClearRenderTargetView(view, color);
                }
            },
            Picture::Still(picture) => unsafe { self.gfx.context.CopyResource(&back, &*picture) },
            Picture::Gif(gif) => {
                let glass = glass(&mut self.glass, &self.gfx)?;
                glass.copy(&gif.view, gif.crop, &back, surface.size)?
            }
            Picture::Video(player) => {
                // Nothing was shown yet: take the first frame.
                if !player.redraw(&back)? && !player.draw(&back)? {
                    return Ok(());
                }
            }
        }
        self.finish(&back)
    }

    fn finish(&mut self, back: &ID3D11Texture2D) -> Result<()> {
        let Some(surface) = &self.surface else { return Ok(()) };
        if !self.regions.is_empty() {
            let glass = glass(&mut self.glass, &self.gfx)?;
            glass.draw(back, surface.size, &self.regions, self.style)?;
        }
        #[cfg(feature = "frame-stats")]
        self.stats.frame();
        surface.present()
    }

    /// Builds everything again after the graphics driver went away. Returns
    /// false when told to stop meanwhile.
    fn recover(
        &mut self,
        commands: &Receiver<Command>,
        waiting: &mut VecDeque<Command>,
    ) -> Result<bool> {
        if let Some(Picture::Video(player)) = &self.picture {
            self.position = player.position();
        }
        self.picture = None;
        self.surface = None;
        let mut attempt = 1;
        loop {
            match self.rebuild() {
                Err(e) if attempt == RECOVERY_ATTEMPTS => return Err(e),
                Err(_) => {}
                Ok(()) => return Ok(true),
            }
            attempt += 1;
            let retry = Instant::now() + RECOVERY_DELAY;
            loop {
                match commands.recv_timeout(retry.saturating_duration_since(Instant::now())) {
                    Ok(Command::Stop) | Err(RecvTimeoutError::Disconnected) => return Ok(false),
                    Ok(command) => waiting.push_back(command),
                    Err(RecvTimeoutError::Timeout) => break,
                }
            }
        }
    }

    fn rebuild(&mut self) -> Result<()> {
        let gfx = Gfx::new()?;
        self.glass = None;
        self.gfx = gfx;
        if let Some(target) = self.target {
            // Fails if Explorer went away too; `reattach` then sends a new one.
            self.surface = Surface::new(&self.gfx, target, true).ok();
        }
        self.open()
    }
}

fn glass<'g>(slot: &'g mut Option<Glass>, gfx: &Gfx) -> Result<&'g mut Glass> {
    if slot.is_none() {
        *slot = Some(Glass::new(&gfx.device, &gfx.context)?);
    }
    Ok(slot.as_mut().expect("just created"))
}

/// Prints how evenly frames are shown. For measuring only.
#[cfg(feature = "frame-stats")]
#[derive(Default)]
struct FrameStats {
    last: Option<Instant>,
    gaps_ms: Vec<f64>,
}

#[cfg(feature = "frame-stats")]
impl FrameStats {
    fn frame(&mut self) {
        if let Some(last) = self.last.replace(Instant::now()) {
            self.gaps_ms.push(last.elapsed().as_secs_f64() * 1000.0);
        }
        if self.gaps_ms.len() == 540 {
            self.gaps_ms.sort_by(f64::total_cmp);
            let (p50, p99, max) = (self.gaps_ms[270], self.gaps_ms[534], self.gaps_ms[539]);
            println!(
                "  frame gaps over 540 frames: median {p50:.1} ms, p99 {p99:.1}, longest {max:.1}"
            );
            self.gaps_ms.clear();
        }
    }
}
