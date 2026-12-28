//! Shows a wallpaper from the command line and prints what it costs.
//!
//! wallpaper-check color RRGGBB [seconds]
//! wallpaper-check file FILE    [seconds]
//! wallpaper-check pause FILE   play 12 s, pause 7 s, resume 4 s
//! wallpaper-check covered FILE start paused, wait until released, resume
//! wallpaper-check lost FILE    simulate a graphics driver reset
//! wallpaper-check glass FILE   [seconds]   with a bar and a notch of glass

use std::path::Path;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use engine_wallpaper::{Bounds, Region, Source, Style, Wallpaper};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::ProcessStatus::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Interface, Result, w};

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [mode, value, rest @ ..] = args.as_slice() else {
        eprintln!("usage: wallpaper-check color|file|pause|covered|lost|glass VALUE [seconds]");
        std::process::exit(2);
    };
    let seconds = rest.first().and_then(|s| s.parse().ok()).unwrap_or(15);
    let source = match mode.as_str() {
        "color" => Source::Color(parse_color(value)),
        _ => Source::File(std::path::absolute(Path::new(value))?),
    };
    let (width, height) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
    let bounds = Bounds { left: 0, top: 0, width: width as u32, height: height as u32 };

    let restarts = watch_explorer()?;
    let (sender, notices) = channel();
    let mut wallpaper = Wallpaper::start(source, bounds, Duration::from_secs(4), move |notice| {
        let _ = sender.send(notice);
    });
    if mode == "glass" {
        let bar = Region { left: 0, top: height - 48, right: width, bottom: height, radius: 0.0 };
        let (left, right) = (width / 2 - 210, width / 2 + 210);
        let notch = Region { left, top: -40, right, bottom: 120, radius: 20.0 };
        wallpaper.set_glass(vec![bar, notch], Style::default());
    }

    let mut stats = Stats::new()?;
    let mut run = |wallpaper: &mut Wallpaper, label: &str, seconds: u64| -> Result<()> {
        let end = Instant::now() + Duration::from_secs(seconds);
        while Instant::now() < end {
            std::thread::sleep(Duration::from_millis(250));
            for notice in notices.try_iter() {
                println!("  {notice:?}");
            }
            if restarts.try_iter().count() > 0 {
                println!("  Explorer restarted");
                wallpaper.reattach();
            }
        }
        stats.print(label)
    };

    match mode.as_str() {
        "pause" => {
            // The driver frees its start-up memory after about ten seconds.
            run(&mut wallpaper, "playing", 12)?;
            wallpaper.pause();
            run(&mut wallpaper, "paused", 2)?;
            run(&mut wallpaper, "released", 5)?;
            wallpaper.resume();
            run(&mut wallpaper, "resumed", 4)?;
        }
        "covered" => {
            // Opened while paused, as behind a maximized window.
            wallpaper.pause();
            run(&mut wallpaper, "released", 6)?;
            wallpaper.resume();
            run(&mut wallpaper, "playing", 4)?;
        }
        "lost" => {
            for i in 1..=3 {
                run(&mut wallpaper, "running", 3)?;
                println!("  reset {i}");
                wallpaper.simulate_device_loss();
            }
            run(&mut wallpaper, "recovered", 4)?;
        }
        _ => {
            for elapsed in (0..seconds).step_by(5) {
                run(&mut wallpaper, &format!("{} s", elapsed + 5), 5)?;
            }
        }
    }
    drop(wallpaper);
    println!("removed cleanly");
    Ok(())
}

fn parse_color(hex: &str) -> [f32; 4] {
    let v = u32::from_str_radix(hex, 16).unwrap_or(0x3060C0);
    let channel = |shift: u32| ((v >> shift) & 0xFF) as f32 / 255.0;
    [channel(16), channel(8), channel(0), 1.0]
}

/// A hidden top-level window: message-only windows miss `TaskbarCreated`.
fn watch_explorer() -> Result<Receiver<()>> {
    use std::sync::OnceLock;
    use std::sync::mpsc::Sender;
    static RESTARTED: OnceLock<(u32, Sender<()>)> = OnceLock::new();

    unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        if let Some((id, sender)) = RESTARTED.get()
            && msg == *id
        {
            let _ = sender.send(());
        }
        unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
    }

    let (sender, receiver) = channel();
    let id = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
    let _ = RESTARTED.set((id, sender));
    std::thread::spawn(|| unsafe {
        let instance: HINSTANCE = GetModuleHandleW(None).unwrap().into();
        let class = w!("LiteShellCheckWatcher");
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: instance,
            lpszClassName: class,
            ..Default::default()
        });
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            class,
            None,
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance),
            None,
        )
        .unwrap();
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            DispatchMessageW(&msg);
        }
    });
    Ok(receiver)
}

struct Stats {
    adapter: IDXGIAdapter3,
    last: Instant,
    cpu: u64,
}

impl Stats {
    fn new() -> Result<Self> {
        let adapter = unsafe {
            CreateDXGIFactory1::<IDXGIFactory1>()?.EnumAdapters1(0)?.cast::<IDXGIAdapter3>()?
        };
        Ok(Self { adapter, last: Instant::now(), cpu: cpu_100ns()? })
    }

    fn print(&mut self, label: &str) -> Result<()> {
        unsafe {
            let mut memory = PROCESS_MEMORY_COUNTERS_EX::default();
            GetProcessMemoryInfo(
                GetCurrentProcess(),
                &mut memory as *mut _ as *mut PROCESS_MEMORY_COUNTERS,
                size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
            )?;
            let mut gpu = 0;
            for segment in [DXGI_MEMORY_SEGMENT_GROUP_LOCAL, DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL] {
                let mut info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
                self.adapter.QueryVideoMemoryInfo(0, segment, &mut info)?;
                gpu += info.CurrentUsage;
            }
            let cpu = cpu_100ns()?;
            let busy = (cpu - self.cpu) as f64 / 1e7 / self.last.elapsed().as_secs_f64() * 100.0;
            let mb = |bytes: u64| bytes as f64 / 1048576.0;
            println!(
                "{label:>12}: private {:6.1} MB  gpu {:6.1} MB  cpu {busy:5.2}% of one core",
                mb(memory.PrivateUsage as u64),
                mb(gpu),
            );
            self.cpu = cpu;
            self.last = Instant::now();
        }
        Ok(())
    }
}

fn cpu_100ns() -> Result<u64> {
    let mut t = [FILETIME::default(); 4];
    let [created, exited, kernel, user] = &mut t;
    unsafe { GetProcessTimes(GetCurrentProcess(), created, exited, kernel, user)? };
    let value = |f: &FILETIME| (f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64;
    Ok(value(kernel) + value(user))
}
