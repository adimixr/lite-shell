//! Sizes and positions, in DIPs relative to the pill's top-left corner.
//! Drawing and hit-testing both use these, so they cannot disagree.

use crate::{Action, Controls};

pub const COMPACT_HEIGHT: f32 = 24.0;
pub const EXPANDED_HEIGHT: f32 = 120.0;
pub const COMPACT_RADIUS: f32 = 12.0;
pub const EXPANDED_RADIUS: f32 = 22.0;
/// Room around the pill for its shadow. Always click-through.
pub const MARGIN: f32 = 16.0;
/// Below the title bars, for when the top row has no free space.
pub const BELOW_TITLE_BARS: f32 = 48.0;

/// How far above and below the thin seek bar a click still counts.
const SEEK_REACH: f32 = 7.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Area {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Area {
    const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self { x, y, width, height }
    }

    fn contains(&self, x: f32, y: f32) -> bool {
        (self.x..self.x + self.width).contains(&x) && (self.y..self.y + self.height).contains(&y)
    }
}

pub fn width(monitor_width: f32) -> f32 {
    (monitor_width * 0.28).min(420.0)
}

pub fn artwork(expanded: bool) -> Area {
    if expanded { Area::new(16.0, 12.0, 48.0, 48.0) } else { Area::new(10.0, 4.0, 16.0, 16.0) }
}

pub fn equalizer(width: f32) -> Area {
    Area::new(width - 56.0, 6.0, 14.0, 12.0)
}

pub fn title(expanded: bool, width: f32) -> Area {
    if expanded {
        Area::new(76.0, 14.0, width - 96.0, 22.0)
    } else {
        Area::new(34.0, 0.0, width - 98.0, COMPACT_HEIGHT)
    }
}

pub fn artist(width: f32) -> Area {
    Area::new(76.0, 36.0, width - 96.0, 20.0)
}

pub fn seek_bar(width: f32) -> Area {
    Area::new(64.0, 70.0, width - 128.0, 4.0)
}

pub fn buttons(expanded: bool, width: f32) -> Vec<(Action, Area)> {
    if !expanded {
        let size = COMPACT_HEIGHT;
        return vec![(Action::PlayPause, Area::new(width - size - 8.0, 0.0, size, size))];
    }
    let (size, gap) = (32.0, 18.0);
    let left = (width - size * 3.0 - gap * 2.0) / 2.0;
    [Action::Previous, Action::PlayPause, Action::Next]
        .into_iter()
        .enumerate()
        .map(|(i, action)| (action, Area::new(left + i as f32 * (size + gap), 82.0, size, size)))
        .collect()
}

pub fn is_enabled(action: Action, controls: Controls) -> bool {
    match action {
        Action::Previous => controls.previous,
        Action::PlayPause => controls.play_pause,
        Action::Next => controls.next,
        Action::Seek(_) => controls.seek,
    }
}

/// What is at a point, whether or not it is enabled. `None` is plain pill.
pub fn hit(expanded: bool, width: f32, x: f32, y: f32) -> Option<Action> {
    if expanded {
        let bar = seek_bar(width);
        let reach = Area::new(bar.x, bar.y - SEEK_REACH, bar.width, bar.height + SEEK_REACH * 2.0);
        if reach.contains(x, y) {
            return Some(Action::Seek((x - bar.x) / bar.width));
        }
    }
    buttons(expanded, width).into_iter().find(|(_, area)| area.contains(x, y)).map(|(a, _)| a)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn width_is_capped_and_shrinks_on_small_monitors() {
        assert_eq!(width(1920.0), 420.0);
        assert!((width(1280.0) - 358.4).abs() < 0.01);
    }

    #[test]
    fn every_button_is_inside_the_pill_and_hits_itself() {
        for w in [260.0, 420.0] {
            for (expanded, height) in [(false, COMPACT_HEIGHT), (true, EXPANDED_HEIGHT)] {
                for (action, a) in buttons(expanded, w) {
                    assert!(a.x >= 0.0 && a.x + a.width <= w && a.y + a.height <= height);
                    let (cx, cy) = (a.x + a.width / 2.0, a.y + a.height / 2.0);
                    assert_eq!(hit(expanded, w, cx, cy), Some(action));
                }
            }
        }
        assert_eq!(hit(false, 420.0, 100.0, 12.0), None);
    }

    #[test]
    fn the_seek_bar_reports_its_fraction() {
        let bar = seek_bar(420.0);
        let at = |f: f32| hit(true, 420.0, bar.x + bar.width * f, bar.y + 2.0);
        assert_eq!(at(0.0), Some(Action::Seek(0.0)));
        assert_eq!(at(0.5), Some(Action::Seek(0.5)));
        assert_eq!(hit(false, 420.0, bar.x + 10.0, 12.0), None);
    }

    #[test]
    fn compact_items_do_not_overlap() {
        for w in [260.0, 420.0] {
            let (art, title, eq) = (artwork(false), title(false, w), equalizer(w));
            let (_, play) = buttons(false, w)[0];
            assert!(art.x + art.width <= title.x);
            assert!(title.x + title.width <= eq.x);
            assert!(eq.x + eq.width <= play.x);
        }
    }
}
