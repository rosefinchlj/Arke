//! Opening animation for menus, submenus and dropdown lists, kept apart from the upstream
//! tokens in `motion.rs` so merges of the upstream tree stay clean.
//!
//! A menu or submenu grows out of the point it was asked at, from [`OVERLAY_SCALE_FROM`] (95%) of
//! its size to full size, while fading in over [`OVERLAY`] (150 ms, cubic ease-out): where the
//! platform can scale a popup window's content (Windows), the whole panel scales around that
//! point; where it can't, the panel slides [`OVERLAY_SLIDE`] out of its anchor instead. Dropdown
//! lists fade in over [`OVERLAY`]. The entrance clock starts when the menu is asked for, so
//! making and showing the popup window is part of the entrance, not a delay before it.

use std::time::Duration;

use gpui::Animation;

use super::ease_out_soft;

/// A context menu, submenu or dropdown list appearing.
pub const OVERLAY: Duration = Duration::from_millis(150);
/// How small a menu starts as it opens: the share of its size it grows out of the point it was
/// asked at, to its full size.
pub const OVERLAY_SCALE_FROM: f32 = 0.95;
/// Entrance offset for a menu sliding out of its anchor where a popup window can't be scaled.
pub const OVERLAY_SLIDE: f32 = 6.;

/// A context menu, submenu or dropdown list appearing ([`OVERLAY`], eased soft: visible on the
/// first frames without landing at once).
pub fn overlay_enter() -> Animation {
    Animation::new(OVERLAY).with_easing(ease_out_soft)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::motion::{BASE, ease_out};

    /// The overlay is softer than a tooltip but still quick; it scales from just under its size
    /// and eases softly enough to be seen on the first frames without landing at once.
    #[test]
    fn the_overlay_enters_softly_and_quickly() {
        assert!(OVERLAY >= Duration::from_millis(120) && OVERLAY < BASE);
        assert!((0.9..1.).contains(&OVERLAY_SCALE_FROM));
        assert_eq!(overlay_enter().duration, OVERLAY);
        assert!(ease_out_soft(0.2) > 0.2 && ease_out_soft(0.2) < ease_out(0.2));
    }
}
