//! Folder navigation entrance for the file list (`item_motion.rs`, kept separate from the
//! small watcher-change lifecycle and the inline tree block motion so upstream merges touch
//! only a few small hooks):
//!
//! Uses the same single-layer clipped reveal as `tree::TreeMotion` (the `>` expand/collapse
//! animation): when a new folder's first listing is committed, its rows unfold from the top of
//! the list inside a growing vertical clip mask while the content glides up slightly into
//! place. There are no overlapping ghosts or fading slides, so it reads as a crisp, physical
//! "unfold" even on fast local folders where a plain opacity fade is barely perceptible.
//!
//! - The clock starts when the first listing is committed, not when navigation is requested,
//!   so a slow network folder doesn't animate after a long wait.
//! - Forward/into-folder rises from below; back drops from above as a subtle direction cue.
//! - Refresh, watcher changes, filtering, grouping, search and the inline tree are deliberately
//!   left alone (each has its own motion or draws in place).

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use arke_core::NavKind;

use crate::motion::ease_out_soft;

const REVEAL: Duration = Duration::from_millis(220);
const RISE: f32 = 8.;
const MIN_FADE: f32 = 0.35;

#[derive(Clone, Copy, Default)]
struct State {
    started: Option<Instant>,
    /// +1: enter/forward rise into place; -1: back drops into place.
    direction: f32,
}

/// Per-pane navigation entrance state (shared with row wrappers on `ItemMotion`).
#[derive(Clone, Default)]
pub(in crate::explorer) struct NavEntrance {
    state: Rc<Cell<State>>,
}

impl NavEntrance {
    /// Called when a folder's first listing is committed (`commit_navigation`).
    pub(in crate::explorer) fn trigger(&self, kind: NavKind, now: Instant) {
        let (direction, animate) = match kind {
            NavKind::New | NavKind::Forward | NavKind::Jump { back: false, .. } => (1., true),
            NavKind::Back | NavKind::Jump { back: true, .. } => (-1., true),
            NavKind::Refresh => (1., false),
        };
        self.state.set(State {
            started: animate.then_some(now),
            direction,
        });
    }

    pub(in crate::explorer) fn cancel(&self) {
        self.state.set(State::default());
    }

    /// `(reveal, dy, fade)` while the curtain is opening, or `None` once settled. `dy` is a
    /// small shared drawing offset (layout and hitbox order stay intact), `fade` keeps the
    /// leading edge crisp instead of ghostly.
    fn progress(&self, now: Instant) -> Option<(f32, f32, f32)> {
        if !crate::motion::enabled() {
            return None;
        }
        let state = self.state.get();
        let started = state.started?;
        let t = now.saturating_duration_since(started).as_secs_f32() / REVEAL.as_secs_f32();
        if t >= 1. {
            return None;
        }
        let reveal = ease_out_soft(t.clamp(0., 1.));
        let dy = state.direction * RISE * (1. - reveal);
        let fade = MIN_FADE + (1. - MIN_FADE) * reveal;
        Some((reveal, dy, fade))
    }

    /// Height of the reveal curtain in screen pixels, measured from the top of the list.
    pub(in crate::explorer) fn curtain_height(
        &self,
        now: Instant,
        full_height: f32,
    ) -> Option<f32> {
        self.progress(now)
            .map(|(reveal, _, _)| (reveal * full_height).max(0.))
    }

    pub(in crate::explorer) fn fade_at(&self, now: Instant) -> Option<f32> {
        self.progress(now).map(|(_, _, fade)| fade)
    }

    pub(in crate::explorer) fn offset_at(&self, now: Instant) -> f32 {
        self.progress(now).map_or(0., |(_, dy, _)| dy)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::motion::force_for_test;

    struct Motion;
    impl Motion {
        fn on() -> Self {
            force_for_test(true);
            Self
        }
    }
    impl Drop for Motion {
        fn drop(&mut self) {
            force_for_test(false);
        }
    }

    #[test]
    fn entering_a_folder_unfolds_the_curtain_and_rises_into_place() {
        let _motion = Motion::on();
        let nav = NavEntrance::default();
        let t0 = Instant::now();
        nav.trigger(NavKind::New, t0);

        assert_eq!(nav.curtain_height(t0, 600.), Some(0.), "starts closed");
        assert_eq!(nav.offset_at(t0), RISE, "starts 8 px lower");
        assert_eq!(nav.fade_at(t0), Some(MIN_FADE));

        // Fast cubic ease-out: most of the list is already revealed a third of the way in.
        let mid = t0 + Duration::from_millis(70);
        let (reveal, dy, fade) = nav.progress(mid).expect("still unfolding");
        assert!(reveal > 0.6 && reveal < 1., "reveal {reveal}");
        assert!(dy > 0. && dy < RISE, "dy {dy}");
        assert!(fade > MIN_FADE && fade < 1., "fade {fade}");
        assert!(nav.curtain_height(mid, 600.).unwrap() > 360.);

        let done = t0 + REVEAL + Duration::from_millis(10);
        assert!(nav.progress(done).is_none(), "settles after duration");
        assert_eq!(nav.curtain_height(done, 600.), None);
        assert_eq!(nav.offset_at(done), 0.);
    }

    #[test]
    fn back_comes_from_above_and_refresh_does_not_animate() {
        let _motion = Motion::on();
        let nav = NavEntrance::default();
        let t0 = Instant::now();
        nav.trigger(NavKind::Back, t0);
        assert_eq!(nav.offset_at(t0), -RISE);
        assert_eq!(nav.curtain_height(t0, 600.), Some(0.));

        nav.trigger(NavKind::Refresh, t0);
        assert!(nav.progress(t0).is_none(), "refresh draws in place");
    }

    #[test]
    fn rapid_navigation_restarts_and_motion_off_is_inert() {
        let _motion = Motion::on();
        let nav = NavEntrance::default();
        let t0 = Instant::now();
        nav.trigger(NavKind::New, t0);
        let t1 = t0 + Duration::from_millis(120);
        nav.trigger(NavKind::New, t1);
        assert_eq!(
            nav.curtain_height(t1, 600.),
            Some(0.),
            "new folder starts fresh"
        );

        force_for_test(false);
        assert!(nav.progress(t1).is_none(), "motion off draws in place");
        nav.cancel();
        force_for_test(true);
        assert!(nav.progress(t1).is_none(), "cancel clears entrance");
    }
}
