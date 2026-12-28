//! Proves that the notch never blocks caption buttons.
//!
//! notch-check run autohide|slim|through [seconds]
//! notch-check media autohide|slim|through [seconds] [seconds until hidden after a pause]
//! notch-check test      opens dummy windows and checks who owns each point
//! notch-check test-media SOUND COVER    checks the notch with a silent player

mod player;
mod test;
mod test_media;

use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use engine_notch::{Action, Content, Controls, Mode, Notch, Options};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::Result;

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let text = |i: usize| args.get(i).map(String::as_str).unwrap_or_default();
    let number = |i: usize, default| text(i).parse().unwrap_or(default);
    let mode = match text(1) {
        "slim" => Mode::Slim,
        "through" => Mode::ClickThrough,
        _ => Mode::AutoHide,
    };
    match text(0) {
        "run" => run(mode, number(2, 20)),
        "media" => {
            let hide_after_pause = Duration::from_secs(number(3, 30));
            let notch =
                Notch::with_media(Options { mode, hide_after_pause, ..Options::default() })?;
            println!("hotkey Ctrl+Alt+M available: {}", notch.hotkey_available);
            pump(number(2, 60), || {});
            Ok(())
        }
        "player" => player::run(text(1), text(2), number(3, 30)),
        "test" => test::run(),
        "test-media" => test_media::run(text(1), text(2)),
        _ => {
            eprintln!("usage: notch-check media|run autohide|slim|through [seconds] | test");
            std::process::exit(2);
        }
    }
}

fn run(mode: Mode, seconds: u64) -> Result<()> {
    let (sender, actions) = channel();
    let on_action = move |action| {
        let _ = sender.send(action);
    };
    let notch = Notch::new(Options { mode, ..Options::default() }, on_action)?;
    println!("hotkey Ctrl+Alt+M available: {}", notch.hotkey_available);
    let mut content = Content {
        title: "Midnight City".into(),
        artist: "Sample artist".into(),
        playing: true,
        controls: Controls::ALL,
        ..Content::default()
    };
    notch.set_content(Some(content.clone()));

    pump(seconds, || {
        for action in actions.try_iter() {
            println!("pressed {action:?}");
            if action == Action::PlayPause {
                content.playing = !content.playing;
                notch.set_content(Some(content.clone()));
            }
        }
    });
    Ok(())
}

/// Handles messages until the time is up, waking only when there are any.
fn pump(seconds: u64, mut after_each: impl FnMut()) {
    let end = Instant::now() + Duration::from_secs(seconds);
    unsafe { SetTimer(None, 0, seconds as u32 * 1000, None) };
    let mut msg = MSG::default();
    while Instant::now() < end && unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {
        unsafe { DispatchMessageW(&msg) };
        after_each();
    }
}
