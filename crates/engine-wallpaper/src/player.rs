//! Looping, silent, hardware-decoded video.
//!
//! Uses `IMFSourceReader` rather than `IMFMediaEngine`: the engine keeps long
//! queues of converted frames, which costs far more memory. Here at most three
//! decoded frames are held: the one on screen, the next one, and the one being
//! compared with it.

use std::path::Path;
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::core::{Error, GUID, HSTRING, Result};

use crate::gfx::Gfx;
use crate::video::VideoPipeline;

const VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
/// Frames that may be skipped in one tick when the video outpaces the screen.
const MAX_SKIP: usize = 4;
/// Further behind than this (after sleep, for example), playback just carries
/// on from where it is instead of racing to catch up.
const MAX_LAG: i64 = 1_000_000; // 100 ms

struct Frame {
    sample: IMFSample,
    /// Presentation time in 100 ns units, counted across loops.
    time: i64,
}

pub struct Player {
    // Dropped in order: samples go back before the reader that owns them.
    shown: Option<Frame>,
    next: Option<Frame>,
    reader: IMFSourceReader,
    pipeline: VideoPipeline,
    _manager: IMFDXGIDeviceManager,
    pub size: (u32, u32),
    clock: Clock,
    loop_start: i64,
    end: i64,
}

impl Player {
    pub fn open(gfx: &Gfx, screen: (u32, u32), path: &Path, position: i64) -> Result<Self> {
        unsafe {
            let (mut token, mut manager) = (0, None);
            MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
            let manager = manager.unwrap();
            manager.ResetDevice(&gfx.device, token)?;

            let mut attributes = None;
            MFCreateAttributes(&mut attributes, 2)?;
            let attributes = attributes.unwrap();
            attributes.SetUnknown(&MF_SOURCE_READER_D3D_MANAGER, &manager)?;
            attributes.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)?;

            let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path), &attributes)?;
            reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
            reader.SetStreamSelection(VIDEO, true)?;
            let native = reader.GetNativeMediaType(VIDEO, 0)?;
            let output = MFCreateMediaType()?;
            output.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            output.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
            reader.SetCurrentMediaType(VIDEO, None, &output)?;

            let packed = native.GetUINT64(&MF_MT_FRAME_SIZE)?;
            let size = ((packed >> 32) as u32, packed as u32);
            // Phones record sideways and note how to turn the picture.
            let rotation = native.GetUINT32(&MF_MT_VIDEO_ROTATION).unwrap_or(0);
            let sideways = rotation == 90 || rotation == 270;
            let mut player = Self {
                shown: None,
                next: None,
                reader,
                pipeline: VideoPipeline::new(gfx, &native, size, rotation, screen)?,
                _manager: manager,
                size: if sideways { (size.1, size.0) } else { size },
                clock: Clock::starting_at(0),
                loop_start: 0,
                end: 0,
            };
            if position > 0 {
                player.seek(position)?;
            }
            let first = player.read()?;
            player.clock = Clock::starting_at(first.time);
            player.next = Some(first);
            Ok(player)
        }
    }

    /// Draws the newest frame that is due. Returns false if there is none.
    pub fn draw(&mut self, target: &ID3D11Texture2D) -> Result<bool> {
        let now = self.clock.now();
        let mut due = None;
        for _ in 0..MAX_SKIP {
            if self.next.as_ref().is_some_and(|f| f.time > now) {
                break;
            }
            due = self.next.take();
            self.next = Some(self.read()?);
        }
        let Some(frame) = due else { return Ok(false) };
        if now - frame.time > MAX_LAG {
            self.clock = Clock::starting_at(frame.time);
        }
        self.pipeline.draw(&frame.sample, target)?;
        self.shown = Some(frame);
        Ok(true)
    }

    /// Draws the current frame again. Returns false if there is none yet.
    pub fn redraw(&self, target: &ID3D11Texture2D) -> Result<bool> {
        let Some(frame) = &self.shown else { return Ok(false) };
        self.pipeline.draw(&frame.sample, target)?;
        Ok(true)
    }

    pub fn pause(&mut self) {
        self.clock.pause();
    }

    pub fn play(&mut self) {
        self.clock.play();
    }

    /// Position within the file, for reopening it later.
    pub fn position(&self) -> i64 {
        self.shown.as_ref().map_or(0, |f| (f.time - self.loop_start).max(0))
    }

    fn seek(&self, position: i64) -> Result<()> {
        unsafe { self.reader.SetCurrentPosition(&GUID::zeroed(), &PROPVARIANT::from(position)) }
    }

    /// Decodes the next frame, wrapping to the start at the end of the file.
    fn read(&mut self) -> Result<Frame> {
        let mut wrapped = false;
        loop {
            let (mut flags, mut time, mut sample) = (0, 0, None);
            unsafe {
                self.reader.ReadSample(
                    VIDEO,
                    0,
                    None,
                    Some(&mut flags),
                    Some(&mut time),
                    Some(&mut sample),
                )?;
            }
            if let Some(sample) = sample {
                let time = self.loop_start + time;
                self.end = time + unsafe { sample.GetSampleDuration() }.unwrap_or(0);
                return Ok(Frame { sample, time });
            }
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                if wrapped {
                    return Err(Error::from_hresult(MF_E_END_OF_STREAM)); // no frames at all
                }
                wrapped = true;
                self.loop_start = self.end;
                self.seek(0)?;
            }
        }
    }
}

/// Playback time in 100 ns units.
struct Clock {
    base: i64,
    running_since: Option<Instant>,
}

impl Clock {
    fn starting_at(base: i64) -> Self {
        Self { base, running_since: Some(Instant::now()) }
    }

    fn now(&self) -> i64 {
        let ticks = |d: Duration| (d.as_nanos() / 100) as i64;
        self.base + self.running_since.map_or(0, |t| ticks(t.elapsed()))
    }

    fn pause(&mut self) {
        self.base = self.now();
        self.running_since = None;
    }

    fn play(&mut self) {
        self.running_since.get_or_insert_with(Instant::now);
    }
}
