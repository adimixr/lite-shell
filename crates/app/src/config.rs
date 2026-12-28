//! `config.toml`: read, checked and saved in one place.

use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

const MAX_SIZE: u64 = 64 * 1024;
const HEADER: &str = "\
# lite-shell settings. Changes apply when you next open or click the lite-shell window.
#
# wallpaper.file            full path to a picture, GIF or video, in 'single quotes'
# wallpaper.lock_screen     true shows a still of it on the lock screen too
# taskbar.style             \"normal\", \"clear\" or \"glass\" (glass needs a wallpaper)
# glass.*                   0.0 to 1.0
# notch.mode                \"off\", \"auto-hide\", \"slim\" or \"click-through\"
# notch.hotkey              a letter or digit, used with Ctrl+Alt
# general.start_menu        true keeps an entry in the Start menu

";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub wallpaper: Wallpaper,
    pub taskbar: Taskbar,
    pub glass: Glass,
    pub notch: Notch,
    pub general: General,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Wallpaper {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<PathBuf>,
    /// Pause on a monitor while windows hide all of it.
    pub pause_when_covered: bool,
    pub pause_on_battery_saver: bool,
    pub lock_screen: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Taskbar {
    pub style: TaskbarStyle,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TaskbarStyle {
    #[default]
    Normal,
    Clear,
    Glass,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Glass {
    pub blur: f32,
    pub tint: f32,
    pub rim: f32,
    pub refraction: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Notch {
    pub mode: NotchMode,
    pub hotkey: String,
    pub hide_after_pause_seconds: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NotchMode {
    Off,
    #[default]
    AutoHide,
    Slim,
    ClickThrough,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct General {
    /// On at first: with the window closed, nothing else shows how to get it
    /// back.
    pub start_menu: bool,
}

impl Default for General {
    fn default() -> Self {
        Self { start_menu: true }
    }
}

impl Default for Wallpaper {
    fn default() -> Self {
        Self {
            file: None,
            pause_when_covered: true,
            pause_on_battery_saver: true,
            lock_screen: false,
        }
    }
}

impl Default for Glass {
    fn default() -> Self {
        let s = engine_wallpaper::Style::default();
        Self { blur: s.blur, tint: s.tint, rim: s.rim, refraction: s.refraction }
    }
}

impl Default for Notch {
    fn default() -> Self {
        Self { mode: NotchMode::default(), hotkey: "M".into(), hide_after_pause_seconds: 30 }
    }
}

impl Glass {
    pub fn style(&self) -> engine_wallpaper::Style {
        engine_wallpaper::Style {
            blur: self.blur,
            tint: self.tint,
            rim: self.rim,
            refraction: self.refraction,
        }
    }
}

impl Config {
    /// A missing file gives the defaults. The error text is for the user.
    pub fn load(path: &Path) -> Result<Self, String> {
        let mut text = String::new();
        match fs::File::open(path) {
            Ok(file) => file.take(MAX_SIZE + 1).read_to_string(&mut text),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => Err(e),
        }
        .map_err(|e| format!("The settings file cannot be read: {e}"))?;
        if text.len() as u64 > MAX_SIZE {
            return Err("The settings file is too large.".into());
        }
        Self::parse(&text)
    }

    fn parse(text: &str) -> Result<Self, String> {
        // Some editors add a byte order mark.
        let text = text.trim_start_matches('\u{feff}');
        let mut config: Self = toml::from_str(text).map_err(|e| {
            let line = e
                .span()
                .and_then(|s| text.get(..s.start))
                .map(|before| before.matches('\n').count() + 1);
            match line {
                Some(line) => format!("Line {line}: {}", e.message()),
                None => e.message().to_owned(),
            }
        })?;
        let defaults = Glass::default();
        let glass = &mut config.glass;
        for (value, default) in [
            (&mut glass.blur, defaults.blur),
            (&mut glass.tint, defaults.tint),
            (&mut glass.rim, defaults.rim),
            (&mut glass.refraction, defaults.refraction),
        ] {
            *value = if value.is_finite() { value.clamp(0.0, 1.0) } else { default };
        }
        // Longer would overflow the timer, which counts milliseconds.
        config.notch.hide_after_pause_seconds =
            config.notch.hide_after_pause_seconds.clamp(1, 24 * 3600);
        let key = config.notch.hotkey.to_ascii_uppercase();
        if key.len() != 1 || !key.as_bytes()[0].is_ascii_alphanumeric() {
            return Err("notch.hotkey must be one letter or digit.".into());
        }
        config.notch.hotkey = key;
        if config.wallpaper.file.as_ref().is_some_and(|f| !f.is_absolute()) {
            return Err("wallpaper.file must be a full path, such as 'C:\\Videos\\sea.mp4'.".into());
        }
        Ok(config)
    }

    /// Replaces the file in one step, so a crash never leaves half of it.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        let text = toml::to_string(self).map_err(io::Error::other)?;
        let temporary = path.with_extension("toml.new");
        fs::write(&temporary, format!("{HEADER}{text}"))?;
        fs::rename(&temporary, path)
    }

    /// The virtual-key code, which equals ASCII for letters and digits.
    pub fn hotkey(&self) -> u32 {
        self.notch.hotkey.bytes().next().unwrap_or(b'M') as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_saved_loads_again() {
        let mut config = Config::default();
        config.wallpaper.file = Some(r"C:\Vid'eos\größe 海.mp4".into());
        config.taskbar.style = TaskbarStyle::Glass;
        config.notch.mode = NotchMode::ClickThrough;
        let path = std::env::temp_dir().join(format!("lite-shell-{}.toml", std::process::id()));
        config.save(&path).unwrap();
        config.save(&path).unwrap(); // replacing works too
        let loaded = Config::load(&path);
        fs::remove_file(&path).unwrap();
        assert_eq!(loaded, Ok(config));
        assert_eq!(Config::load(&path), Ok(Config::default()), "missing file");
    }

    #[test]
    fn missing_values_use_defaults() {
        assert_eq!(Config::parse(""), Ok(Config::default()));
        let config = Config::parse("\u{feff}[notch]\nhotkey = \"n\"").unwrap();
        assert_eq!(config.hotkey(), 'N' as u32);
        assert_eq!(config.glass, Glass::default());
        assert!(config.general.start_menu);
    }

    #[test]
    fn absurd_numbers_are_tamed() {
        let config = Config::parse(
            "[glass]\nblur = 9\ntint = -1\nrim = nan\n[notch]\nhide_after_pause_seconds = 4294967295",
        )
        .unwrap();
        assert_eq!((config.glass.blur, config.glass.tint), (1.0, 0.0));
        assert_eq!(config.glass.rim, Glass::default().rim);
        assert_eq!(config.notch.hide_after_pause_seconds, 86400);
    }

    #[test]
    fn mistakes_are_reported_with_their_line() {
        let error = Config::parse("[notch]\n\nmoed = \"slim\"").unwrap_err();
        assert!(error.starts_with("Line 3:"), "{error}");
        assert!(Config::parse("[notch]\nhotkey = \"F5\"").is_err());
        assert!(Config::parse("[notch]\nhotkey = \"é\"").is_err());
        assert!(Config::parse("[wallpaper]\nfile = 'http://example.com/a.mp4'").is_err());
        assert!(Config::parse("[wallpaper]\nfile = 'a.mp4'").is_err());
    }
}
