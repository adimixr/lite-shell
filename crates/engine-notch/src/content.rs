//! What the notch shows. Plain data, no system calls.

use std::sync::Arc;
use std::time::Instant;

/// Media times are in units of 100 ns.
pub const TICKS_PER_SECOND: i64 = 10_000_000;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Content {
    pub title: String,
    pub artist: String,
    pub playing: bool,
    pub artwork: Option<Artwork>,
    pub controls: Controls,
    /// Only present when the player reports a length.
    pub timeline: Option<Timeline>,
}

/// What the player says it supports right now.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Controls {
    pub previous: bool,
    pub play_pause: bool,
    pub next: bool,
    pub seek: bool,
}

impl Controls {
    pub const ALL: Self = Self { previous: true, play_pause: true, next: true, seek: true };
}

/// Premultiplied BGRA pixels. Two values are equal if they share the pixels.
#[derive(Clone)]
pub struct Artwork(pub Arc<Pixels>);

pub struct Pixels {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

impl PartialEq for Artwork {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl std::fmt::Debug for Artwork {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "Artwork({}x{})", self.0.width, self.0.height)
    }
}

/// Players report their position only now and then, so it is worked out from
/// the last report.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Timeline {
    pub position: i64,
    pub measured: Instant,
    pub length: i64,
    pub rate: f64,
}

impl Timeline {
    /// Players can take seconds to report a new position after a seek. Until a
    /// report is newer than the seek, show the position that was asked for.
    pub fn after_seek(self, seek: Option<(Instant, i64)>) -> Self {
        match seek {
            Some((at, position)) if self.measured < at => Self { position, measured: at, ..self },
            _ => self,
        }
    }

    pub fn position_at(&self, now: Instant, playing: bool) -> i64 {
        let mut position = self.position;
        if playing {
            let elapsed = now.saturating_duration_since(self.measured).as_secs_f64();
            position += (elapsed * self.rate * TICKS_PER_SECOND as f64) as i64;
        }
        position.clamp(0, self.length)
    }
}

/// `75` becomes `1:15`, `3675` becomes `1:01:15`.
pub fn format_time(seconds: i64) -> String {
    let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn position_advances_only_while_playing_and_stops_at_the_end() {
        let start = Instant::now();
        let t = Timeline {
            position: 10 * TICKS_PER_SECOND,
            measured: start,
            length: 60 * TICKS_PER_SECOND,
            rate: 1.5,
        };
        let later = start + Duration::from_secs(10);
        assert_eq!(t.position_at(later, false), 10 * TICKS_PER_SECOND);
        assert_eq!(t.position_at(later, true), 25 * TICKS_PER_SECOND);
        assert_eq!(t.position_at(start + Duration::from_secs(999), true), t.length);
    }

    #[test]
    fn a_seek_holds_until_a_newer_report() {
        let start = Instant::now();
        let seek = Some((start + Duration::from_secs(1), 50));
        let report = |seconds| Timeline {
            position: 10,
            measured: start + Duration::from_secs(seconds),
            length: 100,
            rate: 1.0,
        };
        assert_eq!(report(0).after_seek(seek).position, 50);
        assert_eq!(report(2).after_seek(seek).position, 10);
        assert_eq!(report(0).after_seek(None).position, 10);
    }

    #[test]
    fn times_are_readable() {
        assert_eq!(format_time(0), "0:00");
        assert_eq!(format_time(75), "1:15");
        assert_eq!(format_time(3675), "1:01:15");
    }
}
