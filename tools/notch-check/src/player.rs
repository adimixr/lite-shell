//! A muted media player with a real system media session, for testing.
//! Prints what it is told to do.

use std::time::Duration;

use windows::Foundation::TypedEventHandler;
use windows::Media::Core::MediaSource;
use windows::Media::MediaPlaybackType;
use windows::Media::Playback::*;
use windows::Storage::StorageFile;
use windows::Storage::Streams::RandomAccessStreamReference;
use windows::core::{HSTRING, Result};

pub const TITLE: &str = "lite-shell test tone";
pub const ARTIST: &str = "Test artist";

pub fn run(sound: &str, cover: &str, seconds: u64) -> Result<()> {
    let file = |path: &str| StorageFile::GetFileFromPathAsync(&HSTRING::from(path))?.join();
    let item = MediaPlaybackItem::Create(&MediaSource::CreateFromStorageFile(&file(sound)?)?)?;
    let display = item.GetDisplayProperties()?;
    display.SetType(MediaPlaybackType::Music)?;
    display.MusicProperties()?.SetTitle(&HSTRING::from(TITLE))?;
    display.MusicProperties()?.SetArtist(&HSTRING::from(ARTIST))?;
    display.SetThumbnail(&RandomAccessStreamReference::CreateFromFile(&file(cover)?)?)?;
    item.ApplyDisplayProperties(&display)?;

    let player = MediaPlayer::new()?;
    player.SetIsMuted(true)?;
    player.SetIsLoopingEnabled(true)?;
    let commands = player.CommandManager()?;
    commands.NextBehavior()?.SetEnablingRule(MediaCommandEnablingRule::Always)?;
    commands.PreviousBehavior()?.SetEnablingRule(MediaCommandEnablingRule::Always)?;
    commands.NextReceived(&TypedEventHandler::new(|_, _| {
        println!("next");
        Ok(())
    }))?;
    commands.PreviousReceived(&TypedEventHandler::new(|_, _| {
        println!("previous");
        Ok(())
    }))?;
    commands.PositionReceived(&TypedEventHandler::new(
        |_, e: windows::core::Ref<MediaPlaybackCommandManagerPositionReceivedEventArgs>| {
            println!("seek {}", e.ok()?.Position()?.duration / 10_000_000);
            Ok(())
        },
    ))?;
    player.SetSource(&item)?;
    player.Play()?;
    std::thread::sleep(Duration::from_secs(seconds));
    player.Close()
}
