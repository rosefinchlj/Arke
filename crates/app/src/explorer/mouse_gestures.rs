//! Mouse gestures on the file list's empty space and, with the anywhere setting, its items; also
//! on Home (#70's mouse counterpart).
//!
//! A gesture is one or two straight legs of the pointer's path:
//!
//! | Legs        | Action                          |
//! |-------------|---------------------------------|
//! | ←           | Back                            |
//! | →           | Forward                         |
//! | ↑           | Up to the parent folder         |
//! | ↓           | Into the selected folder        |
//! | → then ↓    | Refresh                         |
//! | ↓ then →    | Close the tab                   |
//! | ← then ↑    | Reopen the last closed tab      |
//!
//! Anything else -- a circle, a scribble, a leg that doubles back, three legs -- names nothing
//! and says so on the card. A right press on blank space only becomes a gesture once the pointer
//! moves past the system drag threshold; releasing without moving opens the folder menu where
//! the press started. The gesture has a state of its own: it is not a file drag, never replays a
//! left press, and never enters the Shell's right-button drag and drop.

use std::path::PathBuf;

use gpui::{
    AnyElement, App, Context, DispatchPhase, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, PathBuilder, Pixels, Point, Window, canvas, prelude::*, px,
};
use rust_i18n::t;

use arke_core::NavKind;
use arke_ui::theme::UiFont as _;

use super::{Explorer, GoBack, GoForward, GoUp, Refresh};
use crate::assets::Icon;
use crate::press_guard;
use crate::settings::SettingsStore;
use crate::theme;

/// How long one leg must be before it counts. The system drag threshold starts the gesture; this
/// keeps a small accidental movement from navigating, and tells a leg from hand jitter at a turn.
const LEG_MIN: f32 = 24.;

/// Most points kept for the trail. Moving for a long time redraws the same line; there is no need
/// to grow without bound between frames.
const MAX_TRAIL_POINTS: usize = 512;

/// One straight leg of the path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Leg {
    Left,
    Right,
    Up,
    Down,
}

/// The action a whole gesture names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GestureAction {
    Back,
    Forward,
    Up,
    /// Down: into the selected folder. Where there is none (no selection, Home) it is invalid.
    Into,
    Refresh,
    CloseTab,
    ReopenTab,
}

/// What the trail says so far.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// No full leg yet: the pointer has not moved far enough to name anything.
    Pending,
    Action(GestureAction),
    /// Legs that name nothing: too many of them, or a pair with no action.
    Invalid,
}

/// A right press on empty list space, or on an item with anywhere gestures enabled.
#[derive(Clone, Debug)]
pub(crate) struct RightGesture {
    pub(crate) start: Point<Pixels>,
    pub(crate) current: Point<Pixels>,
    /// Shift was held when the press started: a release without a gesture opens the extended
    /// folder menu, as the ordinary blank-space right click does.
    pub(crate) extended: bool,
    /// Started on a file or folder: a click keeps its selection and opens its menu instead of the
    /// folder background menu.
    on_item: bool,
    /// The pointer passed the system drag threshold.
    pub(crate) engaged: bool,
    /// Window coordinates, for the trail. Painted as they are: `paint_path` draws in window
    /// coordinates too.
    pub(crate) trail: Vec<Point<Pixels>>,
}

impl RightGesture {
    pub(crate) fn new(start: Point<Pixels>, extended: bool) -> Self {
        Self {
            start,
            current: start,
            extended,
            on_item: false,
            engaged: false,
            trail: vec![start],
        }
    }

    pub(crate) fn observe(&mut self, at: Point<Pixels>, drag_threshold: gpui::Size<Pixels>) {
        self.current = at;
        if !self.engaged {
            let moved = at - self.start;
            if moved.x.abs() <= drag_threshold.width && moved.y.abs() <= drag_threshold.height {
                return;
            }
            self.engaged = true;
        }
        if self.trail.len() < MAX_TRAIL_POINTS
            && self.trail.last().is_none_or(|last| {
                let moved = *last - at;
                moved.x.abs().max(moved.y.abs()) >= px(2.)
            })
        {
            self.trail.push(at);
        }
    }

    /// The path read as straight legs. A leg's direction is the dominant axis of the movement
    /// since the leg began; the next leg starts once the pointer has gone [`LEG_MIN`] in a
    /// different direction, so jitter inside one leg never splits it.
    fn legs(&self) -> Vec<Leg> {
        let min = theme::scaled_px(LEG_MIN);
        let mut legs = Vec::new();
        let mut leg_start = self.start;
        let mut current: Option<Leg> = None;
        for point in self.trail.iter().chain(std::iter::once(&self.current)) {
            let moved = *point - leg_start;
            if moved.x.abs().max(moved.y.abs()) < min {
                continue;
            }
            let leg = if moved.x.abs() >= moved.y.abs() {
                if moved.x < px(0.) {
                    Leg::Left
                } else {
                    Leg::Right
                }
            } else if moved.y < px(0.) {
                Leg::Up
            } else {
                Leg::Down
            };
            match current {
                None => {
                    current = Some(leg);
                    leg_start = *point;
                }
                // Going on the same way: the reference follows the pointer, so a turn is measured
                // from where the path was going straight, not from the press.
                Some(along) if along == leg => leg_start = *point,
                Some(along) => {
                    legs.push(along);
                    current = Some(leg);
                    leg_start = *point;
                }
            }
        }
        if let Some(leg) = current {
            legs.push(leg);
        }
        legs
    }

    /// What the trail names. One or two legs name an action; anything longer, and pairs with no
    /// action, are invalid rather than a guess at what the pointer meant.
    pub(crate) fn verdict(&self) -> Verdict {
        match self.legs().as_slice() {
            [] => Verdict::Pending,
            [Leg::Left] => Verdict::Action(GestureAction::Back),
            [Leg::Right] => Verdict::Action(GestureAction::Forward),
            [Leg::Up] => Verdict::Action(GestureAction::Up),
            [Leg::Down] => Verdict::Action(GestureAction::Into),
            [Leg::Right, Leg::Down] => Verdict::Action(GestureAction::Refresh),
            [Leg::Down, Leg::Right] => Verdict::Action(GestureAction::CloseTab),
            [Leg::Left, Leg::Up] => Verdict::Action(GestureAction::ReopenTab),
            _ => Verdict::Invalid,
        }
    }

    pub(crate) fn action(&self) -> Option<GestureAction> {
        match self.verdict() {
            Verdict::Action(action) => Some(action),
            _ => None,
        }
    }
}

/// What the trail's action card shows.
fn action_look(action: GestureAction) -> (Icon, String) {
    match action {
        GestureAction::Back => (Icon::ArrowLeft, t!("gesture.back").into_owned()),
        GestureAction::Forward => (Icon::ArrowRight, t!("gesture.forward").into_owned()),
        GestureAction::Up => (Icon::ArrowUp, t!("gesture.up").into_owned()),
        GestureAction::Into => (Icon::ArrowDown, t!("gesture.into").into_owned()),
        GestureAction::Refresh => (Icon::Refresh, t!("gesture.refresh").into_owned()),
        GestureAction::CloseTab => (Icon::Close, t!("gesture.close_tab").into_owned()),
        GestureAction::ReopenTab => (Icon::Restore, t!("gesture.reopen_tab").into_owned()),
    }
}

/// The card's tile: translucent, floating, centred in the layer that holds it.
fn card_tile() -> gpui::Div {
    let mut background = theme::overlay();
    background.a = 0.82;
    gpui::div()
        .w(theme::scaled_px(104.))
        .min_h(theme::scaled_px(96.))
        .px(theme::s_8())
        .py(theme::s_12())
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(theme::s_2())
        .rounded(theme::r_12())
        .bg(background)
        .shadow(theme::elev_float())
        .ui_font()
        .debug_selector(|| "gesture-card".to_owned())
}

/// The card layer, centred in whatever holds it. `top_0/left_0` pin it to the holder's corner:
/// without them an absolute element keeps its static position, which after the scrolling page is
/// outside the visible area.
fn centred(tile: gpui::Div) -> AnyElement {
    gpui::div()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .child(tile)
        .into_any_element()
}

/// The action card: the direction's arrow over the action's name. Shared by the list and Home.
pub(crate) fn gesture_card(action: GestureAction) -> AnyElement {
    let (icon, label) = action_look(action);
    centred(
        card_tile()
            .child(
                gpui::svg()
                    .path(icon.path())
                    .size(theme::scaled_px(34.))
                    .text_color(theme::text()),
            )
            .child(
                gpui::div()
                    .text_size(theme::fs_12())
                    .text_color(theme::text_subtle())
                    .text_center()
                    .child(label),
            ),
    )
}

/// The card a trail that names nothing gets: it says so instead of staying silent.
pub(crate) fn invalid_gesture_card() -> AnyElement {
    centred(
        card_tile().child(
            gpui::div()
                .text_size(theme::fs_13())
                .text_color(theme::text_subtle())
                .text_center()
                .child(t!("gesture.invalid").into_owned()),
        ),
    )
}

/// The trail drawn as a smooth stroke in window coordinates, ending at the pointer: a quadratic
/// curve through the midpoints, so a fast move does not show a corner at every sampled point.
pub(crate) fn trail_path(trail: &[Point<Pixels>], current: Point<Pixels>) -> Option<gpui::Path> {
    let mut points = trail.to_vec();
    if let Some(last) = points.last() {
        let moved = *last - current;
        if moved.x.abs().max(moved.y.abs()) >= px(1.) {
            points.push(current);
        }
    }
    let (first, rest) = points.split_first()?;
    if rest.is_empty() {
        return None;
    }
    let mut builder = PathBuilder::stroke(theme::scaled_px(4.));
    builder.move_to(*first);
    if let [only] = rest {
        builder.line_to(*only);
    } else {
        for pair in rest.windows(2) {
            let (control, next) = (pair[0], pair[1]);
            let mid = gpui::point((control.x + next.x) * 0.5, (control.y + next.y) * 0.5);
            builder.curve_to(mid, control);
        }
        builder.line_to(*rest.last()?);
    }
    builder.build().ok()
}

impl Explorer {
    /// Whether a press here can use mouse gestures.
    fn mouse_gestures_on(cx: &mut App, on_item: bool) -> bool {
        let settings = &SettingsStore::global(cx).read(cx).settings;
        settings.mouse_gestures && (!on_item || settings.mouse_gestures_anywhere)
    }

    /// The folder a Down gesture opens: the selected one, if there is one. The selection is left
    /// alone while the press may be a gesture, so this still sees it.
    fn selected_folder(&self) -> Option<PathBuf> {
        if self.search.mode {
            return None;
        }
        let view = self.view()?;
        let model = self.model.as_ref()?;
        view.iter()
            .find(|entry| self.selection.contains(&entry.name) && entry.is_dir_like())
            .map(|entry| model.path.join(&*entry.name))
    }

    /// A right press on empty list space or, with anywhere gestures on, an item. `false` means the
    /// ordinary menu or right-drag path should run.
    pub(super) fn begin_right_gesture(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        on_item: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if !Self::mouse_gestures_on(cx, on_item) {
            return false;
        }
        if cx.has_active_drag() || cx.has_global::<super::RightDrag>() {
            return true;
        }
        // The selection stays while the press may be a gesture: Down opens the selected folder.
        // A blank press that turns out to be a click clears it on release, as it always did.
        window.focus(&self.list_focus, cx);
        self.right_gesture = Some(RightGesture {
            on_item,
            ..RightGesture::new(event.position, event.modifiers.shift)
        });
        if on_item && !self.search.mode {
            // Keep the ordinary item click responsive; a gesture or cancellation releases this.
            self.make_early_menu(event.modifiers.shift, cx);
        }
        // The list is focusable. Without this GPUI hands focus back to the list after the release,
        // and the menu opened on release would never see Esc or the arrow keys.
        window.prevent_default();
        cx.notify();
        true
    }

    /// Drops a gesture without navigating or opening a menu. Returns whether there was one.
    pub(crate) fn cancel_right_gesture(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(gesture) = self.right_gesture.take() else {
            return false;
        };
        if gesture.on_item {
            self.cancel_early_menu();
        }
        cx.notify();
        true
    }

    /// The gesture's verdict and the folder Down would open, for tests.
    #[cfg(test)]
    pub(crate) fn gesture_debug(&self) -> (Option<Verdict>, Option<PathBuf>) {
        (
            self.right_gesture.as_ref().map(RightGesture::verdict),
            self.selected_folder(),
        )
    }

    fn right_gesture_move(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        if event.pressed_button != Some(MouseButton::Right) {
            self.cancel_right_gesture(cx);
            return;
        }
        let Some(gesture) = self.right_gesture.as_mut() else {
            return;
        };
        gesture.observe(event.position, cx.drag_threshold());
        cx.notify();
    }

    pub(super) fn right_gesture_up(
        &mut self,
        event: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(mut gesture) = self.right_gesture.take() else {
            return;
        };
        if event.button != MouseButton::Right || press_guard::is_cancel(event) {
            if gesture.on_item {
                self.cancel_early_menu();
            }
            cx.notify();
            return;
        }
        gesture.observe(event.position, cx.drag_threshold());
        if gesture.engaged && gesture.on_item {
            // A drag attempt, valid or not, never opens the item's prefetched menu.
            self.cancel_early_menu();
        }

        // A release outside the window still completes the gesture: a downward drag runs out of
        // window long before the pointer is released, and cancelling it there would make Down
        // nearly impossible to draw from the list's empty end. Esc and a release the Shell
        // swallows (`is_cancel`) still cancel.
        if let Some(action) = gesture.action() {
            match action {
                GestureAction::Back => window.dispatch_action(Box::new(GoBack), cx),
                GestureAction::Forward => window.dispatch_action(Box::new(GoForward), cx),
                GestureAction::Up => window.dispatch_action(Box::new(GoUp), cx),
                GestureAction::Refresh => window.dispatch_action(Box::new(Refresh), cx),
                GestureAction::CloseTab => {
                    window.dispatch_action(Box::new(crate::workspace::CloseTab), cx);
                }
                GestureAction::ReopenTab => {
                    window.dispatch_action(Box::new(crate::workspace::ReopenClosedTab), cx);
                }
                GestureAction::Into => {
                    if let Some(path) = self.selected_folder() {
                        self.navigate(path, NavKind::New, cx);
                    }
                }
            }
            cx.notify();
            return;
        }

        // A press that never left the click threshold is the ordinary menu. An item keeps its
        // selection and uses the release position; blank space clears it and opens where pressed.
        // One that was dragged and came back has no action and no menu: it was a gesture attempt.
        if !gesture.engaged {
            if gesture.on_item {
                self.open_context_menu(event.position, window, cx);
            } else {
                if !self.search.mode {
                    self.selection.clear();
                }
                self.open_context_menu_with(gesture.start, gesture.extended, window, cx);
            }
            window.prevent_default();
        }
        cx.notify();
    }

    /// The full-list layer that hears moves and releases while a gesture is in progress, and draws
    /// its trail and action card.
    pub(super) fn render_right_gesture(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(gesture) = self.right_gesture.clone() else {
            return Vec::new();
        };
        let verdict = gesture.verdict();
        let trail = gesture.trail;
        let engaged = gesture.engaged;
        let current = gesture.current;

        let this = cx.entity();
        let layer = canvas(
            |_, _, _| (),
            move |_, (), window, _| {
                let on_move = this.clone();
                window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                    // Capture, so a row or another handler under the pointer cannot swallow the
                    // movement half-way through the gesture.
                    if phase != DispatchPhase::Capture {
                        return;
                    }
                    on_move.update(cx, |this, cx| this.right_gesture_move(e, cx));
                });
                let on_up = this.clone();
                window.on_mouse_event(move |e: &MouseUpEvent, phase, window, cx| {
                    if phase != DispatchPhase::Capture || e.button != MouseButton::Right {
                        return;
                    }
                    on_up.update(cx, |this, cx| this.right_gesture_up(e, window, cx));
                });
                let on_down = this;
                window.on_mouse_event(move |e: &MouseDownEvent, phase, _, cx| {
                    if phase != DispatchPhase::Capture || e.button == MouseButton::Right {
                        return;
                    }
                    on_down.update(cx, Self::cancel_right_gesture);
                });

                // The trail is in window coordinates, which is what `paint_path` draws in.
                if engaged
                    && trail.len() > 1
                    && let Some(path) = trail_path(&trail, current)
                {
                    window.paint_path(path, theme::signal());
                }
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .into_any_element();

        let mut layers = vec![layer];
        if engaged {
            // The card stays in the middle of the list, so it does not cover the pointer's path
            // and the same action always reads in the same place.
            match verdict {
                Verdict::Action(GestureAction::Into) if self.selected_folder().is_none() => {
                    layers.push(invalid_gesture_card());
                }
                Verdict::Action(action) => layers.push(gesture_card(action)),
                Verdict::Invalid => layers.push(invalid_gesture_card()),
                Verdict::Pending => {}
            }
        }
        layers
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::point;

    fn threshold() -> gpui::Size<Pixels> {
        gpui::size(px(4.), px(4.))
    }

    fn gesture(dx: f32, dy: f32) -> RightGesture {
        let start = point(px(100.), px(100.));
        let mut gesture = RightGesture::new(start, false);
        gesture.observe(point(px(100. + dx), px(100. + dy)), threshold());
        gesture
    }

    /// A gesture through these points, in order.
    fn path(points: &[(f32, f32)]) -> RightGesture {
        let start = point(px(100.), px(100.));
        let mut gesture = RightGesture::new(start, false);
        for (x, y) in points {
            gesture.observe(point(px(*x), px(*y)), threshold());
        }
        gesture
    }

    fn action(gesture: &RightGesture) -> Option<GestureAction> {
        gesture.action()
    }

    #[test]
    fn four_directions_use_the_dominant_axis() {
        assert_eq!(action(&gesture(-80., 4.)), Some(GestureAction::Back));
        assert_eq!(action(&gesture(80., -4.)), Some(GestureAction::Forward));
        assert_eq!(action(&gesture(4., -80.)), Some(GestureAction::Up));
        assert_eq!(action(&gesture(-4., 80.)), Some(GestureAction::Into));
        assert_eq!(action(&gesture(80., 30.)), Some(GestureAction::Forward));
    }

    #[test]
    fn small_movement_does_not_become_a_gesture() {
        let mut gesture = gesture(3., 3.);
        assert!(!gesture.engaged);
        assert_eq!(gesture.verdict(), Verdict::Pending);

        gesture.observe(point(px(100.), px(100.)), threshold());
        assert_eq!(gesture.verdict(), Verdict::Pending);
    }

    #[test]
    fn one_leg_triggers_after_the_leg_distance() {
        assert_eq!(
            action(&gesture(0., LEG_MIN + 2.)),
            Some(GestureAction::Into)
        );
    }

    #[test]
    fn right_then_down_is_refresh() {
        let gesture = path(&[(180., 100.), (180., 180.)]);
        assert_eq!(action(&gesture), Some(GestureAction::Refresh));
    }

    #[test]
    fn down_then_right_closes_the_tab() {
        let gesture = path(&[(100., 180.), (180., 180.)]);
        assert_eq!(action(&gesture), Some(GestureAction::CloseTab));
    }

    #[test]
    fn left_then_up_reopens_the_tab() {
        let gesture = path(&[(20., 100.), (20., 20.)]);
        assert_eq!(action(&gesture), Some(GestureAction::ReopenTab));
    }

    #[test]
    fn a_trail_that_doubles_back_is_invalid() {
        // Right 80, then back past the press by 40: two legs with no action.
        let gesture = path(&[(180., 100.), (60., 100.)]);
        assert_eq!(gesture.verdict(), Verdict::Invalid);
    }

    #[test]
    fn a_steady_diagonal_names_its_main_axis() {
        // 160 across, 120 down, in one straight move: one leg, not a turn.
        let gesture = path(&[(260., 220.)]);
        assert_eq!(action(&gesture), Some(GestureAction::Forward));
    }

    #[test]
    fn a_circle_with_a_tail_is_invalid() {
        // A full loop back to the press, then a long straight tail: more than two legs.
        let gesture = path(&[
            (160., 100.),
            (160., 160.),
            (100., 160.),
            (100., 100.),
            (240., 100.),
        ]);
        assert_eq!(gesture.verdict(), Verdict::Invalid);
    }

    #[test]
    fn a_down_arc_triggers_without_a_long_detour() {
        // Slightly sideways on the way down, as a hand draws it: still one Down leg.
        let gesture = path(&[(112., 112.), (116., 132.)]);
        assert_eq!(action(&gesture), Some(GestureAction::Into));
    }

    #[test]
    fn trail_starts_with_the_press_and_tracks_movement() {
        let gesture = gesture(80., 0.);
        assert_eq!(gesture.trail.first(), Some(&point(px(100.), px(100.))));
        assert!(gesture.trail.len() > 1);
    }
}
