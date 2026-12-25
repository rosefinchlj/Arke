//! A popup's opening animation, run by the popup window itself so the app's menu code stays as
//! upstream has it.
//!
//! The entrance runs over [`OVERLAY`] from when the menu is asked for (see [`Entrance::new`]):
//! making and showing the popup window is part of the entrance rather than a pause before it. On
//! Windows the window's whole rendered content is scaled about the point it was asked at, from
//! [`OVERLAY_SCALE_FROM`] of its size to full size **and** faded as one layer, in a single
//! DirectComposition commit (see `gpui-pre-windows`' `set_popup_scale`). Fading the whole layer
//! instead of cascading `.opacity()` to each child keeps the menu crisp while it opens (no
//! per-element alpha over its own border, icons and shadow). Where content scaling isn't
//! available, the panel slides [`OVERLAY_SLIDE`] out of its anchor and fades in place instead.

use std::cell::Cell;
use std::time::Instant;

use gpui::{Bounds, Pixels, Window};

use super::{Anchor, PopupState, SHADOW_BOTTOM, SHADOW_TOP, SHADOW_X, ScreenRect};
use crate::motion::{OVERLAY, OVERLAY_SCALE_FROM, OVERLAY_SLIDE, ease_out_soft};

/// How a popup's panel is drawn this frame: its opacity and the offset to slide it by.
pub(crate) struct Look {
    pub(crate) fade: f32,
    pub(crate) dx: f32,
    pub(crate) dy: f32,
}

/// A popup's entrance: when it was asked for (opened) and how far it has played.
pub(crate) struct Entrance {
    /// When the popup was asked for; `None` for a test state that hasn't opened.
    opened_at: Cell<Option<Instant>>,
}

impl Entrance {
    /// A popup asked for now: its entrance starts at once, so making its window and drawing its
    /// first frame is part of the entrance rather than a pause before it.
    pub(crate) fn new() -> Self {
        Self {
            opened_at: Cell::new(Some(Instant::now())),
        }
    }

    /// Linear progress (0 to 1) at `now` over [`OVERLAY`]: `None` before it opened and once the
    /// entrance is over.
    pub(crate) fn progress_at(&self, now: Instant) -> Option<f32> {
        let started = self.opened_at.get()?;
        let elapsed = now.saturating_duration_since(started);
        (elapsed < OVERLAY).then(|| elapsed.as_secs_f32() / OVERLAY.as_secs_f32())
    }

    /// Progress for drawing now, asking `window` for the next frame while it plays. `None` when
    /// motion is off, the popup hasn't opened, or the entrance is over: draw it at rest.
    fn progress(&self, window: &Window) -> Option<f32> {
        if !crate::motion::enabled() {
            return None;
        }
        let t = self.progress_at(Instant::now())?;
        window.request_animation_frame();
        Some(t)
    }

    /// Plays the entrance again from now (a submenu reopened while it was fading out).
    pub(crate) fn restart(&self) {
        self.opened_at.set(Some(Instant::now()));
    }

    /// How the panel is drawn this frame: fading in, and sliding out of its anchor where the
    /// window's content can't be scaled.
    pub(crate) fn look(&self, state: &PopupState, window: &Window) -> Look {
        let Some(t) = self.progress(window) else {
            return Look {
                fade: 1.,
                dx: 0.,
                dy: 0.,
            };
        };
        let eased = ease_out_soft(t);
        if cfg!(windows) {
            // DirectComposition fades the whole popup surface as one layer in `on_drawn`, the
            // same way Winc blends a menu snapshot: cascading opacity through GPUI's children
            // blends text, borders, washes and the shadow separately and looks muddy.
            Look {
                fade: 1.,
                dx: 0.,
                dy: 0.,
            }
        } else {
            let (dx, dy) = travel(state);
            Look {
                fade: eased,
                dx: dx * (1. - eased),
                dy: dy * (1. - eased),
            }
        }
    }

    /// The single DirectComposition layer look `(scale, x, y, opacity)` at `now`, or `None` at
    /// rest. Scale and layer opacity share one eased progress so they land on the same frame.
    #[cfg(any(windows, test))]
    fn dcomp_look_at(
        &self,
        state: &PopupState,
        bounds: Bounds<Pixels>,
        now: Instant,
    ) -> Option<(f32, f32, f32, f32)> {
        if !crate::motion::enabled() {
            return None;
        }
        let t = self.progress_at(now)?;
        let eased = ease_out_soft(t);
        let (panel, _) = state.target(bounds.size)?;
        let (x, y) = entrance_origin(state, panel)?;
        // Keep the scale origin tied to the shown window frame, so rows arriving into the
        // reserved space below the panel don't shift the DirectComposition transform mid-entrance.
        let frame = state
            .shown_frame
            .get()
            .unwrap_or_else(|| frame_of(panel, state.monitor.get().scale));
        let from = OVERLAY_SCALE_FROM;
        let scale = from + (1. - from) * eased;
        Some((scale, x - frame.left as f32, y - frame.top as f32, eased))
    }

    /// Updates the popup window's content scale and whole-layer opacity for the frame just laid
    /// out at `bounds`: on Windows the whole rendered window scales about the point the menu grows
    /// out of and fades in as one composited layer, returning to rest once the entrance is over.
    /// Called while prepainting, before the frame draws.
    pub(crate) fn on_drawn(&self, state: &PopupState, bounds: Bounds<Pixels>, window: &Window) {
        #[cfg(windows)]
        {
            let Some(hwnd) = super::hwnd_of(window) else {
                return;
            };
            let look = self.dcomp_look_at(state, bounds, Instant::now());
            gpui_windows::set_popup_scale(hwnd, look);
        }
        #[cfg(not(windows))]
        {
            let _ = (state, bounds, window);
        }
    }
}

impl PopupState {
    /// Plays the popup's opening animation again from now (a submenu reopened while it was fading
    /// out).
    pub fn restart_entrance(&self) {
        self.entrance.restart();
    }
}

/// Where the popup grows out of: the point it was asked at (a right click, a dropdown's control
/// edge, a submenu's parent row side), kept on its panel. `None` where it isn't known.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
fn entrance_origin(state: &PopupState, panel: ScreenRect) -> Option<(f32, f32)> {
    let (x, y) = match &state.anchor {
        Anchor::At(x, y) => (*x as f32, *y as f32),
        Anchor::Below {
            control,
            align_right,
        } => {
            let x = if *align_right {
                control.right
            } else {
                control.left
            };
            let y = if panel.top <= control.top {
                control.top
            } else {
                control.bottom
            };
            (x as f32, y as f32)
        }
        Anchor::Above { control } => {
            let y = if panel.bottom >= control.bottom {
                control.bottom
            } else {
                control.top
            };
            (control.left as f32, y as f32)
        }
        Anchor::Beside { parent, row, .. } => {
            let parent = parent.upgrade()?;
            let frame = parent.frame.get()?;
            let row = row()?;
            let scale = parent.monitor.get().scale;
            let x = if state.opens_left() {
                f32::from(row.origin.x)
            } else {
                f32::from(row.origin.x + row.size.width)
            };
            let y = f32::from(row.origin.y) + f32::from(row.size.height) * 0.5;
            (frame.left as f32 + x * scale, frame.top as f32 + y * scale)
        }
    };
    Some((
        x.clamp(panel.left as f32, panel.right as f32),
        y.clamp(panel.top as f32, panel.bottom as f32),
    ))
}

/// The window's place (the panel and the room for its shadow), as [`PopupState::drawn`] fits it.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
fn frame_of(panel: ScreenRect, scale: f32) -> ScreenRect {
    let shadow_x = super::phys(SHADOW_X, scale);
    let shadow_top = super::phys(SHADOW_TOP, scale);
    let shadow_bottom = super::phys(SHADOW_BOTTOM, scale);
    ScreenRect {
        left: panel.left - shadow_x,
        top: panel.top - shadow_top,
        right: panel.right + shadow_x,
        bottom: panel.bottom + shadow_bottom,
    }
}

/// Where the panel starts from as it enters, sliding out of its anchor where the window's content
/// can't be scaled: down when it opened downward (up when it flipped upward), or sideways from a
/// submenu's parent level.
fn travel(state: &PopupState) -> (f32, f32) {
    match state.anchor {
        Anchor::At(..) | Anchor::Below { .. } | Anchor::Above { .. } => {
            let up = state.opened_up().unwrap_or(false);
            (0., if up { OVERLAY_SLIDE } else { -OVERLAY_SLIDE })
        }
        Anchor::Beside { .. } => (
            if state.opens_left() {
                OVERLAY_SLIDE
            } else {
                -OVERLAY_SLIDE
            },
            0.,
        ),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::time::Instant;

    use super::*;
    use crate::popup::{Anchor, Group, Monitor, PopupState, ScreenRect};

    const WORK: ScreenRect = ScreenRect::new(0, 0, 1920, 1040);

    /// A bare popup state for testing the entrance's timing and origin.
    fn popup(anchor: Anchor) -> PopupState {
        PopupState {
            anchor,
            monitor: Cell::new(Monitor {
                bounds: WORK,
                work: WORK,
                scale: 1.,
            }),
            panel: Cell::new(None),
            placed: Cell::new(None),
            frame: Cell::new(None),
            shown_frame: Cell::new(None),
            moves: Cell::new(0),
            left: Cell::new(false),
            opened_up: Cell::new(None),
            entrance: Entrance {
                opened_at: Cell::new(None),
            },
            window: Cell::new(None),
            group: Group::default(),
            moved_to: Cell::new(None),
            passing: Cell::new(None),
            #[cfg(target_os = "linux")]
            wayland: None,
        }
    }

    /// The entrance starts when the popup was opened, runs over `motion::OVERLAY`, and can be
    /// played again for a submenu reopened during its fade.
    #[test]
    fn an_entrance_runs_from_when_the_popup_was_opened() {
        let entrance = Entrance {
            opened_at: Cell::new(None),
        };
        let now = Instant::now();
        assert!(entrance.progress_at(now).is_none(), "nothing opened yet");
        entrance.opened_at.set(Some(now));
        let half = OVERLAY / 2;
        let t = entrance.progress_at(now + half).expect("partway");
        assert!((t - 0.5).abs() < 0.01, "{t}");
        assert!(entrance.progress_at(now + OVERLAY).is_none());
        assert!(entrance.progress_at(now + OVERLAY * 2).is_none());

        entrance.restart();
        let t = entrance.progress_at(Instant::now()).expect("playing again");
        assert!(t < 0.05, "{t}");
    }

    /// A menu grows out of the point it was asked at, kept on its panel: the top-left corner
    /// when it opens down-right, the nearest corner when it flipped; a dropdown grows from the
    /// edge of its control it lines up with, a submenu from the side of its parent row.
    #[test]
    fn a_popup_grows_out_of_the_point_it_was_asked_at() {
        let panel = ScreenRect::new(500, 300, 240, 400);
        let origin = |anchor: Anchor, panel: ScreenRect| entrance_origin(&popup(anchor), panel);
        assert_eq!(origin(Anchor::At(500, 300), panel), Some((500., 300.)));
        assert_eq!(origin(Anchor::At(740, 700), panel), Some((740., 700.)));
        // A point past the panel is kept on its edge.
        assert_eq!(origin(Anchor::At(900, 900), panel), Some((740., 700.)));

        let control = ScreenRect::new(300, 100, 120, 32);
        assert_eq!(
            origin(
                Anchor::Below {
                    control,
                    align_right: false,
                },
                ScreenRect::new(300, 136, 200, 300)
            ),
            Some((300., 136.))
        );
        assert_eq!(
            origin(
                Anchor::Below {
                    control,
                    align_right: true,
                },
                ScreenRect::new(220, 136, 240, 300)
            ),
            Some((420., 136.))
        );
        assert_eq!(
            origin(
                Anchor::Below {
                    control,
                    align_right: false,
                },
                ScreenRect::new(300, -204, 200, 300)
            ),
            Some((300., 96.))
        );

        // A submenu opens right of its parent row: from the row's right edge, at its middle,
        // kept on the submenu's panel.
        let parent = std::rc::Rc::new(popup(Anchor::At(0, 0)));
        parent.frame.set(Some(ScreenRect::new(472, 280, 296, 440)));
        let sub = popup(Anchor::Beside {
            parent: std::rc::Rc::downgrade(&parent),
            row: std::rc::Rc::new(|| {
                Some(gpui::Bounds::new(
                    gpui::point(gpui::px(20.), gpui::px(30.)),
                    gpui::size(gpui::px(200.), gpui::px(30.)),
                ))
            }),
            pad: gpui::px(4.),
        });
        assert_eq!(
            entrance_origin(&sub, ScreenRect::new(740, 290, 240, 300)),
            Some((740., 325.))
        );
    }

    /// Where content can't be scaled, a menu slides out of its anchor (down when it opens down,
    /// up when it flipped up); a submenu slides out of its parent level's side.
    #[test]
    fn a_fallback_slide_comes_out_of_the_anchor() {
        let slide = OVERLAY_SLIDE;
        let state = popup(Anchor::At(100, 100));
        state.opened_up.set(Some(false));
        assert_eq!(travel(&state), (0., -slide), "from above");
        state.opened_up.set(Some(true));
        assert_eq!(travel(&state), (0., slide), "from below");

        let below = popup(Anchor::Below {
            control: ScreenRect::new(0, 0, 100, 30),
            align_right: false,
        });
        below.opened_up.set(Some(false));
        assert_eq!(travel(&below), (0., -slide));
        below.opened_up.set(Some(true));
        assert_eq!(travel(&below), (0., slide));

        let beside = popup(Anchor::Beside {
            parent: std::rc::Weak::new(),
            row: std::rc::Rc::new(|| None),
            pad: gpui::px(4.),
        });
        beside.left.set(false);
        assert_eq!(travel(&beside), (-slide, 0.), "opens right: from the left");
        beside.left.set(true);
        assert_eq!(travel(&beside), (slide, 0.), "opens left: from the right");
    }

    /// The DComp layer look scales and fades from one eased progress, so the popup is composited
    /// as a single crisp layer (Winc-style snapshot blend) rather than fading child by child.
    #[test]
    fn a_popup_scales_and_fades_as_one_layer() {
        struct Motion;
        impl Motion {
            fn on() -> Self {
                crate::motion::force_for_test(true);
                Self
            }
        }
        impl Drop for Motion {
            fn drop(&mut self) {
                crate::motion::force_for_test(false);
            }
        }
        let _motion = Motion::on();
        let state = popup(Anchor::At(500, 300));
        let entrance = Entrance {
            opened_at: Cell::new(None),
        };
        let bounds = Bounds::new(
            gpui::point(gpui::px(0.), gpui::px(0.)),
            gpui::size(gpui::px(240.), gpui::px(400.)),
        );
        let t0 = Instant::now();
        assert!(entrance.dcomp_look_at(&state, bounds, t0).is_none());

        entrance.opened_at.set(Some(t0));
        let (scale, x, y, fade) = entrance
            .dcomp_look_at(&state, bounds, t0)
            .expect("entrance starts");
        assert!((scale - OVERLAY_SCALE_FROM).abs() < 1e-5);
        assert!(fade.abs() < 1e-5, "starts transparent");
        let scale = state.monitor.get().scale;
        let margin_x = super::super::phys(SHADOW_X, scale) as f32;
        let margin_y = super::super::phys(SHADOW_TOP, scale) as f32;
        assert!(
            (x - margin_x).abs() < 1. && (y - margin_y).abs() < 1.,
            "grows from the click point: ({x}, {y})"
        );

        let half = t0 + OVERLAY / 2;
        let (scale_mid, _, _, fade_mid) = entrance
            .dcomp_look_at(&state, bounds, half)
            .expect("mid-entrance");
        let eased = ease_out_soft(0.5);
        assert!(
            (scale_mid - (OVERLAY_SCALE_FROM + (1. - OVERLAY_SCALE_FROM) * eased)).abs() < 1e-4
        );
        assert!((fade_mid - eased).abs() < 1e-4, "opacity matches scale");
        assert!(
            entrance
                .dcomp_look_at(&state, bounds, t0 + OVERLAY)
                .is_none()
        );
    }

    /// When shell extension rows arrive into the reserved space below the panel, the window and
    /// the DirectComposition scale origin stay fixed so the entrance doesn't jump.
    #[test]
    fn a_growing_panel_keeps_the_scale_origin_stable() {
        struct Motion;
        impl Motion {
            fn on() -> Self {
                crate::motion::force_for_test(true);
                Self
            }
        }
        impl Drop for Motion {
            fn drop(&mut self) {
                crate::motion::force_for_test(false);
            }
        }
        let _motion = Motion::on();
        let state = popup(Anchor::At(500, 300));
        state
            .shown_frame
            .set(Some(ScreenRect::new(472, 280, 296, 660)));
        let entrance = Entrance {
            opened_at: Cell::new(Some(Instant::now())),
        };
        let small = Bounds::new(
            gpui::point(gpui::px(0.), gpui::px(0.)),
            gpui::size(gpui::px(240.), gpui::px(200.)),
        );
        let grown = Bounds::new(
            gpui::point(gpui::px(0.), gpui::px(0.)),
            gpui::size(gpui::px(240.), gpui::px(400.)),
        );
        let now = Instant::now();
        let a = entrance
            .dcomp_look_at(&state, small, now)
            .expect("first rows");
        let b = entrance
            .dcomp_look_at(&state, grown, now)
            .expect("more rows");
        assert_eq!((a.1, a.2), (b.1, b.2), "scale origin stays fixed");
        assert_eq!(a.0, b.0, "scale stays in step");
    }
}
