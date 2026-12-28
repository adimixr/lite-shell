/// Screen rectangle in physical pixels. `right` and `bottom` are exclusive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self { left, top, right, bottom }
    }

    pub const fn width(&self) -> i32 {
        self.right - self.left
    }

    pub const fn height(&self) -> i32 {
        self.bottom - self.top
    }

    pub const fn is_empty(&self) -> bool {
        self.width() <= 0 || self.height() <= 0
    }

    pub const fn intersects(&self, other: &Rect) -> bool {
        !self.is_empty()
            && !other.is_empty()
            && self.left < other.right
            && other.left < self.right
            && self.top < other.bottom
            && other.top < self.bottom
    }

    pub const fn contains(&self, other: &Rect) -> bool {
        self.left <= other.left
            && self.top <= other.top
            && self.right >= other.right
            && self.bottom >= other.bottom
    }

    pub const fn with_left(&self, left: i32) -> Self {
        Self::new(left, self.top, left + self.width(), self.bottom)
    }

    /// The parts of `self` that `cut` leaves uncovered.
    fn subtract(self, cut: &Rect, out: &mut Vec<Rect>) {
        if !self.intersects(cut) {
            out.push(self);
            return;
        }
        let top = self.top.max(cut.top);
        let bottom = self.bottom.min(cut.bottom);
        let pieces = [
            Rect::new(self.left, self.top, self.right, top),
            Rect::new(self.left, bottom, self.right, self.bottom),
            Rect::new(self.left, top, cut.left, bottom),
            Rect::new(cut.right, top, self.right, bottom),
        ];
        out.extend(pieces.into_iter().filter(|r| !r.is_empty()));
    }
}

/// True when `windows` together hide all of `area`.
pub fn is_covered(area: Rect, windows: &[Rect]) -> bool {
    let mut exposed = vec![area];
    for window in windows {
        let mut next = Vec::with_capacity(exposed.len());
        for piece in exposed {
            piece.subtract(window, &mut next);
        }
        if next.is_empty() {
            return true;
        }
        exposed = next;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORK: Rect = Rect::new(0, 0, 1920, 1152);

    #[test]
    fn two_snapped_windows_cover_a_monitor() {
        let left = Rect::new(0, 0, 960, 1152);
        let right = Rect::new(960, 0, 1920, 1152);
        assert!(is_covered(WORK, &[left, right]));
        assert!(!is_covered(WORK, &[left]));
    }

    #[test]
    fn a_one_pixel_gap_is_not_covered() {
        let left = Rect::new(0, 0, 959, 1152);
        let right = Rect::new(960, 0, 1920, 1152);
        assert!(!is_covered(WORK, &[left, right]));
    }

    #[test]
    fn a_maximized_window_overhanging_the_screen_covers_it() {
        assert!(is_covered(WORK, &[Rect::new(-8, -8, 1928, 1160)]));
    }

    #[test]
    fn a_window_on_another_monitor_does_not_count() {
        assert!(!is_covered(WORK, &[Rect::new(1920, 0, 3840, 1152)]));
    }

    #[test]
    fn overlapping_windows_are_combined() {
        let windows = [
            Rect::new(0, 0, 1200, 700),
            Rect::new(800, 0, 1920, 1152),
            Rect::new(0, 500, 1000, 1152),
        ];
        assert!(is_covered(WORK, &windows));
    }
}
