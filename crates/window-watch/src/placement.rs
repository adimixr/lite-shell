use crate::Rect;

/// Fallback caption-button area, in DIPs, for windows.iter().filter_map(caption_area).all(|b| !b.intersects(&notch))indows that report nothing usable.
const FALLBACK_WIDTH: f32 = 220.0;
const FALLBACK_HEIGHT: f32 = 40.0;

#[derive(Clone, Copy, Debug)]
pub struct WindowInfo {
    /// Visible bounds, without the invisible resize border.
    pub rect: Rect,
    /// Caption-button area reported by DWM, already in screen coordinates.
    pub reported_buttons: Option<Rect>,
    pub right_to_left: bool,
    /// False for menus, tooltips and other windows with no frame at all.
    pub framed: bool,
    pub maximized: bool,
    /// False if the desktop might be visible through the window.
    pub opaque: bool,
    /// DPI scale of the window's monitor: 1.0 at 100%.
    pub scale: f32,
}

/// What the notch may do at its current position.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// The compact notch would cover caption buttons.
    Hide,
    /// Only the expanded notch would cover caption buttons.
    CompactOnly { window_behind: bool },
    /// No button is at risk.
    Free { window_behind: bool },
}

/// The area of a window that the notch must never cover, if it has one.
pub fn caption_area(window: &WindowInfo) -> Option<Rect> {
    if !window.framed {
        return None;
    }
    if let Some(buttons) = window.reported_buttons
        && is_plausible(&buttons, window)
    {
        return Some(buttons);
    }
    let width = ((FALLBACK_WIDTH * window.scale).ceil() as i32).min(window.rect.width());
    let height = ((FALLBACK_HEIGHT * window.scale).ceil() as i32).min(window.rect.height());
    let left = if window.right_to_left { window.rect.left } else { window.rect.right - width };
    Some(Rect::new(left, window.rect.top, left + width, window.rect.top + height))
}

/// Rejects empty areas and areas that are not near the top of the window.
fn is_plausible(buttons: &Rect, window: &WindowInfo) -> bool {
    let slack = (16.0 * window.scale) as i32;
    let max_height = (80.0 * window.scale) as i32;
    !buttons.is_empty()
        && buttons.width() >= (24.0 * window.scale) as i32
        && buttons.height() <= max_height
        && buttons.left >= window.rect.left - slack
        && buttons.right <= window.rect.right + slack
        && (buttons.top - window.rect.top).abs() <= slack
}

/// The windows that matter for `area`: everything down to the first window that
/// hides it completely.
fn relevant<'a>(area: &'a Rect, windows: &'a [WindowInfo]) -> impl Iterator<Item = &'a WindowInfo> {
    let end = windows.iter().position(|w| w.rect.contains(area)).map_or(windows.len(), |i| i + 1);
    windows[..end].iter()
}

/// Checks one notch position. `windows` must be ordered front to back.
pub fn evaluate(compact: Rect, expanded: Rect, windows: &[WindowInfo]) -> Verdict {
    let mut expanded_blocked = false;
    let mut window_behind = false;
    for window in relevant(&expanded, windows) {
        if let Some(buttons) = caption_area(window) {
            if buttons.intersects(&compact) {
                return Verdict::Hide;
            }
            expanded_blocked |= buttons.intersects(&expanded);
        }
        window_behind |= window.rect.intersects(&compact);
    }
    if expanded_blocked {
        Verdict::CompactOnly { window_behind }
    } else {
        Verdict::Free { window_behind }
    }
}

/// The left edge closest to the notch's normal position where the expanded
/// notch covers no caption buttons, or `None` if the row has no room.
pub fn nearest_free_x(expanded: Rect, monitor: Rect, windows: &[WindowInfo]) -> Option<i32> {
    let width = expanded.width();
    let row = Rect::new(monitor.left, expanded.top, monitor.right, expanded.bottom);
    let blocked: Vec<Rect> =
        relevant(&row, windows).filter_map(caption_area).filter(|b| b.intersects(&row)).collect();

    let mut candidates = vec![expanded.left];
    for b in &blocked {
        candidates.push(b.right);
        candidates.push(b.left - width);
    }
    candidates
        .into_iter()
        .filter(|&x| x >= monitor.left && x + width <= monitor.right)
        .filter(|&x| !blocked.iter().any(|b| b.intersects(&expanded.with_left(x))))
        .min_by_key(|x| (x - expanded.left).abs())
}

#[cfg(test)]
mod tests {
    use super::*;

    const MONITOR: Rect = Rect::new(0, 0, 1920, 1200);
    const COMPACT: Rect = Rect::new(750, 0, 1170, 24);
    const EXPANDED: Rect = Rect::new(750, 0, 1170, 140);

    fn window(rect: Rect) -> WindowInfo {
        WindowInfo {
            rect,
            reported_buttons: None,
            right_to_left: false,
            framed: true,
            maximized: false,
            opaque: true,
            scale: 1.0,
        }
    }

    fn left_snapped() -> WindowInfo {
        WindowInfo {
            reported_buttons: Some(Rect::new(822, 0, 960, 32)),
            ..window(Rect::new(0, 0, 960, 1152))
        }
    }

    #[test]
    fn hides_over_a_left_snapped_window() {
        assert_eq!(evaluate(COMPACT, EXPANDED, &[left_snapped()]), Verdict::Hide);
    }

    #[test]
    fn hides_over_a_left_snapped_window_that_reports_no_buttons() {
        let w = window(Rect::new(0, 0, 960, 1152));
        assert_eq!(evaluate(COMPACT, EXPANDED, &[w]), Verdict::Hide);
    }

    #[test]
    fn right_snapped_and_maximized_windows_are_free_but_behind() {
        for rect in [Rect::new(960, 0, 1920, 1152), Rect::new(0, 0, 1920, 1152)] {
            let verdict = evaluate(COMPACT, EXPANDED, &[window(rect)]);
            assert_eq!(verdict, Verdict::Free { window_behind: true });
        }
    }

    #[test]
    fn floating_window_below_the_pill_blocks_only_expansion() {
        let w = window(Rect::new(500, 60, 1100, 700));
        let verdict = evaluate(COMPACT, EXPANDED, &[w]);
        assert_eq!(verdict, Verdict::CompactOnly { window_behind: false });
    }

    #[test]
    fn empty_desktop_is_free() {
        assert_eq!(evaluate(COMPACT, EXPANDED, &[]), Verdict::Free { window_behind: false });
    }

    #[test]
    fn a_fully_hidden_window_is_ignored() {
        let maximized = window(Rect::new(0, 0, 1920, 1152));
        let verdict = evaluate(COMPACT, EXPANDED, &[maximized, left_snapped()]);
        assert_eq!(verdict, Verdict::Free { window_behind: true });
    }

    #[test]
    fn right_to_left_fallback_uses_the_left_corner() {
        let w = WindowInfo { right_to_left: true, ..window(Rect::new(960, 0, 1920, 1152)) };
        assert_eq!(caption_area(&w), Some(Rect::new(960, 0, 1180, 40)));
        assert_eq!(evaluate(COMPACT, EXPANDED, &[w]), Verdict::Hide);
    }

    #[test]
    fn implausible_reports_use_the_fallback() {
        let rect = Rect::new(0, 0, 960, 1152);
        for bad in
            [Rect::new(0, 0, 0, 0), Rect::new(822, 500, 960, 532), Rect::new(0, 0, 960, 1152)]
        {
            let w = WindowInfo { reported_buttons: Some(bad), ..window(rect) };
            assert_eq!(caption_area(&w), Some(Rect::new(740, 0, 960, 40)));
        }
    }

    #[test]
    fn fallback_scales_with_dpi() {
        let w = WindowInfo { scale: 1.5, ..window(Rect::new(0, 0, 960, 1152)) };
        assert_eq!(caption_area(&w), Some(Rect::new(630, 0, 960, 60)));
    }

    #[test]
    fn moves_beside_left_snapped_buttons() {
        let x = nearest_free_x(EXPANDED, MONITOR, &[left_snapped()]);
        assert_eq!(x, Some(960));
    }

    #[test]
    fn free_position_is_never_over_buttons() {
        let windows = [left_snapped(), window(Rect::new(960, 0, 1500, 1152))];
        let x = nearest_free_x(EXPANDED, MONITOR, &windows).unwrap();
        let notch = EXPANDED.with_left(x);
        assert!(windows.iter().filter_map(caption_area).all(|b| !b.intersects(&notch)));
    }

    #[test]
    fn frameless_popups_have_no_buttons_to_protect() {
        let w = WindowInfo { framed: false, ..window(Rect::new(0, 0, 960, 300)) };
        assert_eq!(evaluate(COMPACT, EXPANDED, &[w]), Verdict::Free { window_behind: true });
    }

    #[test]
    fn no_room_returns_none() {
        let windows: Vec<_> =
            (0..6).map(|i| window(Rect::new(i * 320, 0, (i + 1) * 320, 1152))).collect();
        assert_eq!(nearest_free_x(EXPANDED, MONITOR, &windows), None);
    }
}
