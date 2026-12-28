//! Prints what each visible window reports, without titles.
fn main() {
    unsafe {
        use windows::Win32::UI::HiDpi::*;
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    for w in window_watch::visible_windows() {
        println!(
            "{:?} framed={} scale={}\n    reported {:?}\n    protected {:?}",
            w.rect,
            w.framed,
            w.scale,
            w.reported_buttons,
            window_watch::caption_area(&w)
        );
    }
}
