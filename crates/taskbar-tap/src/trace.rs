//! Diagnostic log for development, enabled by the `trace` feature. It writes to
//! `%TEMP%\lite-shell-tap.log`.

macro_rules! trace {
    ($($arg:tt)*) => {{
        #[cfg(feature = "trace")]
        $crate::trace::write(&format!($($arg)*));
    }};
}
pub(crate) use trace;

#[cfg(feature = "trace")]
pub fn write(line: &str) {
    use std::io::Write;
    let path = std::env::temp_dir().join("lite-shell-tap.log");
    if let Ok(mut file) = std::fs::File::options().create(true).append(true).open(path) {
        let _ = writeln!(file, "{:?} {line}", std::thread::current().id());
    }
}
