//! Drives the real notch with a real media session.

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use engine_notch::{Content, Media, TICKS_PER_SECOND};
use windows::Win32::Foundation::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Result, w};

use crate::player::{ARTIST, TITLE};

const WIDTH: isize = 420;

struct Test {
    news: Receiver<Option<Content>>,
    latest: Option<Content>,
    failures: u32,
}

struct Process(Child);

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn spawn(args: &[&str]) -> Process {
    let exe = std::env::current_exe().unwrap();
    Process(Command::new(exe).args(args).stdout(Stdio::piped()).spawn().unwrap())
}

pub fn run(sound: &str, cover: &str) -> Result<()> {
    let (sender, news) = channel();
    let _media = Media::start(move |content| {
        let _ = sender.send(content);
    });
    let mut t = Test { news, latest: None, failures: 0 };

    let mut player = spawn(&["player", sound, cover, "50"]);
    let (said, heard) = channel();
    let output = player.0.stdout.take().unwrap();
    std::thread::spawn(move || {
        for line in BufReader::new(output).lines().map_while(|l| l.ok()) {
            let _ = said.send(line);
        }
    });
    if !t.wait(8, |c| c.is_some_and(|c| c.title == TITLE && c.playing && c.artwork.is_some())) {
        println!("the test player is not the active session: {:?}", t.latest.is_some());
        println!("close other players and try again");
        std::process::exit(1);
    }

    let content = t.latest.clone().unwrap();
    println!("Reading the session");
    t.check("artist", content.artist == ARTIST);
    let art = content.artwork.as_ref().map(|a| (a.0.width, a.0.height));
    t.check(&format!("album art scaled down: {art:?}"), art == Some((256, 192)));
    let c = content.controls;
    t.check("all controls offered", c.previous && c.play_pause && c.next && c.seek);
    let length = content.timeline.map(|t| t.length / TICKS_PER_SECOND);
    t.check(&format!("length {length:?} s"), length == Some(120));

    println!("Using the notch");
    let notch_process = spawn(&["media", "slim", "45", "2"]);
    let start = Instant::now();
    while !shown() && start.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(50));
    }
    t.check("notch appears", shown());

    t.click(WIDTH - 20, 12);
    t.expect("compact pause button pauses the player", |c| !c.playing);
    t.click(WIDTH - 20, 12);
    t.expect("compact play button resumes it", |c| c.playing);

    t.click(200, 12);
    t.check("click expands", height() > 100);
    // Previous, play and next are 32 wide and 18 apart, centred.
    let middle = WIDTH / 2;
    t.click(middle + 50, 98);
    let next = heard.recv_timeout(Duration::from_secs(2)).ok();
    t.check("next button reaches the player", next.as_deref() == Some("next"));
    t.click(middle - 50, 98);
    let previous = heard.recv_timeout(Duration::from_secs(2)).ok();
    t.check("previous button reaches the player", previous.as_deref() == Some("previous"));
    t.click(middle, 72);
    let seek = heard.recv_timeout(Duration::from_secs(2)).ok();
    t.check("seek bar reaches the player at 60 s", seek.as_deref() == Some("seek 60"));
    if let Ok(path) = std::env::var("NOTCH_PAUSE_FOR_PHOTO") {
        std::fs::write(&path, "expanded").unwrap();
        std::thread::sleep(Duration::from_secs(3));
    }

    println!("Hiding");
    t.click(middle, 98);
    t.expect("expanded pause button works", |c| !c.playing);
    std::thread::sleep(Duration::from_millis(1200));
    t.check("still there 1.2 s after pausing (limit set to 2 s)", shown());
    std::thread::sleep(Duration::from_millis(1500));
    t.check("hidden once the limit has passed", !shown());
    t.post(WM_HOTKEY, 1, 0);
    t.check("hotkey brings it back while paused", shown());
    t.click(middle, 98);
    t.expect("and it can resume", |c| c.playing);
    t.post(WM_HOTKEY, 1, 0);
    t.check("still visible while playing", shown());
    drop(player);
    let gone = t.wait(5, |c| c.is_none_or(|c| c.title != TITLE));
    std::thread::sleep(Duration::from_millis(300));
    if t.latest.is_none() {
        t.check("player closed: notch hides", gone && !shown());
    } else {
        println!("  skip another app is playing, so the notch stays");
    }

    drop(notch_process); // exit() would skip this
    println!(
        "\n{}",
        if t.failures == 0 { "ALL PASSED".into() } else { format!("{} FAILED", t.failures) }
    );
    std::process::exit(t.failures.min(1) as i32);
}

impl Test {
    fn check(&mut self, name: &str, ok: bool) {
        println!("  {} {name}", if ok { "ok  " } else { "FAIL" });
        self.failures += !ok as u32;
    }

    /// Checks that the session reaches a state within four seconds.
    fn expect(&mut self, name: &str, ok: impl Fn(&Content) -> bool) {
        let reached = self.wait(4, |c| c.is_some_and(&ok));
        self.check(name, reached);
    }

    fn wait(&mut self, seconds: u64, ok: impl Fn(Option<&Content>) -> bool) -> bool {
        let end = Instant::now() + Duration::from_secs(seconds);
        loop {
            for content in self.news.try_iter() {
                self.latest = content;
            }
            if ok(self.latest.as_ref()) {
                return true;
            }
            if Instant::now() > end {
                return false;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Refuses to press anything while another app's media is shown.
    fn click(&mut self, x: isize, y: isize) {
        self.wait(0, |_| true);
        if self.latest.as_ref().is_none_or(|c| c.title != TITLE) {
            println!("another app started playing: stopping here");
            std::process::exit(1);
        }
        self.post(WM_LBUTTONUP, 0, y << 16 | x);
    }

    fn post(&self, msg: u32, wp: usize, lp: isize) {
        unsafe { PostMessageW(notch(), msg, WPARAM(wp), LPARAM(lp)).unwrap() };
        std::thread::sleep(Duration::from_millis(250));
    }
}

fn notch() -> Option<HWND> {
    unsafe { FindWindowW(w!("LiteShellNotchInput"), None).ok() }
}

fn shown() -> bool {
    notch().is_some_and(|h| unsafe { IsWindowVisible(h) }.as_bool())
}

fn height() -> i32 {
    let mut r = RECT::default();
    let _ = notch().map(|h| unsafe { GetWindowRect(h, &mut r) });
    r.bottom - r.top
}
