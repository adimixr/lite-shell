//! Pure rules for when the notch is shown. No system calls.

use window_watch::Verdict;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    /// Hidden while a window is behind it, until the user asks for it.
    #[default]
    AutoHide,
    /// Stays visible. May cover browser tabs, but never caption buttons.
    Slim,
    /// Stays visible, but clicks pass through until the user asks for it.
    ClickThrough,
}

#[derive(Clone, Copy, Debug)]
pub struct Inputs {
    pub mode: Mode,
    pub has_media: bool,
    pub dragging: bool,
    pub fullscreen: bool,
    pub verdict: Verdict,
    /// The user pressed the hotkey.
    pub revealed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Presence {
    Hidden,
    Visible { can_expand: bool, clickable: bool },
}

pub fn presence(inputs: Inputs) -> Presence {
    if !inputs.has_media || inputs.dragging || inputs.fullscreen {
        return Presence::Hidden;
    }
    let (can_expand, window_behind) = match inputs.verdict {
        Verdict::Hide => return Presence::Hidden,
        Verdict::CompactOnly { window_behind } => (false, window_behind),
        Verdict::Free { window_behind } => (true, window_behind),
    };
    if inputs.revealed || !window_behind {
        return Presence::Visible { can_expand, clickable: true };
    }
    match inputs.mode {
        Mode::AutoHide => Presence::Hidden,
        Mode::Slim => Presence::Visible { can_expand, clickable: true },
        Mode::ClickThrough => Presence::Visible { can_expand: false, clickable: false },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MODES: [Mode; 3] = [Mode::AutoHide, Mode::Slim, Mode::ClickThrough];

    fn inputs(mode: Mode, verdict: Verdict) -> Inputs {
        Inputs {
            mode,
            has_media: true,
            dragging: false,
            fullscreen: false,
            verdict,
            revealed: false,
        }
    }

    #[test]
    fn covering_buttons_always_hides_even_when_revealed() {
        for mode in MODES {
            for revealed in [false, true] {
                let i = Inputs { revealed, ..inputs(mode, Verdict::Hide) };
                assert_eq!(presence(i), Presence::Hidden);
            }
        }
    }

    #[test]
    fn no_media_dragging_or_fullscreen_always_hides() {
        for mode in MODES {
            let base = inputs(mode, Verdict::Free { window_behind: false });
            assert_eq!(presence(Inputs { has_media: false, ..base }), Presence::Hidden);
            assert_eq!(presence(Inputs { dragging: true, ..base }), Presence::Hidden);
            assert_eq!(presence(Inputs { fullscreen: true, ..base }), Presence::Hidden);
        }
    }

    #[test]
    fn modes_differ_only_with_a_window_behind() {
        for mode in MODES {
            let open = presence(inputs(mode, Verdict::Free { window_behind: false }));
            assert_eq!(open, Presence::Visible { can_expand: true, clickable: true });
        }
        let behind = |mode| presence(inputs(mode, Verdict::Free { window_behind: true }));
        assert_eq!(behind(Mode::AutoHide), Presence::Hidden);
        assert_eq!(behind(Mode::Slim), Presence::Visible { can_expand: true, clickable: true });
        assert_eq!(
            behind(Mode::ClickThrough),
            Presence::Visible { can_expand: false, clickable: false }
        );
    }

    #[test]
    fn the_hotkey_makes_every_mode_usable() {
        for mode in MODES {
            let i = inputs(mode, Verdict::Free { window_behind: true });
            let shown = presence(Inputs { revealed: true, ..i });
            assert_eq!(shown, Presence::Visible { can_expand: true, clickable: true });
        }
    }

    #[test]
    fn expansion_is_refused_when_it_would_cover_buttons() {
        let i = inputs(Mode::Slim, Verdict::CompactOnly { window_behind: false });
        assert_eq!(presence(i), Presence::Visible { can_expand: false, clickable: true });
    }
}
