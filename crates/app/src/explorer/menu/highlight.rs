//! Menu row feedback: the wash under a hovered, keyboard-highlighted or pressed row fades in and
//! out instead of snapping, and rows that come in later (Windows' menu filling in, "Show more
//! options" expanding) fade and drop in instead of appearing at once. Kept in its own file so the
//! upstream menu render code only holds a few one-line hooks.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, BorderStyle, Context, IntoElement, Rgba, SharedString, Styled as _, canvas, px,
    quad,
};

use super::{LEVEL_STRIDE, MenuEntry};
use crate::explorer::Explorer;
use crate::motion::ease_out_soft;
use crate::theme;

/// How long a menu row's wash takes to fade in or out. Longer than a button's state change so the
/// motion reads on the small, low-contrast menu rows.
const FADE: Duration = Duration::from_millis(160);
/// How long a row that came in later takes to fade and drop into place.
const REVEAL: Duration = Duration::from_millis(200);
/// How far above its place a row that came in later starts.
const DROP: f32 = 8.;

/// A row key for a normal menu row (the same number its element id uses).
pub(super) const fn row_key(level: usize, ix: usize) -> u64 {
    (level * LEVEL_STRIDE + ix) as u64
}

/// A row key for an icon button in a level's action row, apart from its normal rows.
pub(super) const fn action_key(level: usize, ix: usize) -> u64 {
    (1 << 32) | ((level as u64) << 20) | ix as u64
}

/// A colour with no alpha in the accent's hue, so fades blend without a tint shift.
fn clear() -> Rgba {
    Rgba {
        a: 0.,
        ..theme::signal_wash()
    }
}

/// The wash a row rests at: the accent band for a hovered row or the keyboard-highlighted row
/// (the row whose submenu is open stays lit too), none for the rest. The accent is much easier to
/// follow as it fades than the neutral 4.5% wash of ordinary controls, and matches Winc's menu.
fn target(lit: bool, hovered: bool) -> Rgba {
    if hovered || lit {
        theme::signal_wash()
    } else {
        clear()
    }
}

/// How a row's background is moving: from one colour to another over [`FADE`].
#[derive(Clone, Copy)]
struct Row {
    lit: bool,
    hovered: bool,
    from: Rgba,
    to: Rgba,
    started: Instant,
}

impl Row {
    fn color_at(&self, now: Instant) -> Rgba {
        let elapsed = now.saturating_duration_since(self.started);
        if elapsed >= FADE {
            self.to
        } else {
            let t = elapsed.as_secs_f32() / FADE.as_secs_f32();
            theme::blend(self.from, self.to, ease_out_soft(t))
        }
    }
}

/// A row's identity across frames, for telling rows that just came into a level from the ones
/// already there when Windows' menu fills in.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct RowId {
    kind: char,
    label: SharedString,
}

fn row_id(entry: &MenuEntry) -> RowId {
    match entry {
        MenuEntry::Item(item) => RowId {
            kind: 'i',
            label: item.label.clone(),
        },
        MenuEntry::Submenu { label, .. } => RowId {
            kind: 's',
            label: label.clone(),
        },
        MenuEntry::Actions(_) => RowId {
            kind: 'a',
            label: SharedString::default(),
        },
        MenuEntry::Separator => RowId {
            kind: '-',
            label: SharedString::default(),
        },
    }
}

#[derive(Default)]
struct State {
    /// Row background transitions, by key.
    rows: HashMap<u64, Row>,
    /// Rows that came in since the menu opened, by level and row, and when they came in.
    reveals: HashMap<(usize, RowId), Instant>,
    /// The rows each level showed last, to tell rows that just came in from the ones already
    /// there.
    levels: HashMap<usize, Vec<RowId>>,
}

/// Row feedback for one open menu, shared between the rows drawn each frame and the hover/keys
/// that move the highlight.
#[derive(Clone, Default)]
pub(super) struct Highlight {
    state: Rc<RefCell<State>>,
}

impl Highlight {
    /// Row `key` is lit (keyboard-highlighted or its submenu open) or not: fades its wash to the
    /// new look. Called while the row is drawn, so its fade starts on this frame.
    pub(super) fn set_lit(&self, key: u64, lit: bool) {
        let mut state = self.state.borrow_mut();
        let now = Instant::now();
        let Some(row) = state.rows.get_mut(&key) else {
            let color = target(lit, false);
            state.rows.insert(
                key,
                Row {
                    lit,
                    hovered: false,
                    from: color,
                    to: color,
                    started: now,
                },
            );
            return;
        };
        if row.lit == lit {
            return;
        }
        let current = row.color_at(now);
        row.lit = lit;
        row.to = target(lit, row.hovered);
        row.from = if crate::motion::enabled() {
            current
        } else {
            row.to
        };
        row.started = now;
    }

    /// The pointer entered (`hovered`) or left the row at `key`: fades its wash in or out.
    /// Returns whether its look changed, so the menu draws again.
    pub(super) fn set_hover(&self, key: u64, hovered: bool) -> bool {
        let mut state = self.state.borrow_mut();
        let now = Instant::now();
        if let Some(row) = state.rows.get_mut(&key) {
            if row.hovered == hovered {
                return false;
            }
            let current = row.color_at(now);
            row.hovered = hovered;
            row.to = target(row.lit, hovered);
            row.from = if crate::motion::enabled() {
                current
            } else {
                row.to
            };
            row.started = now;
            return true;
        }
        if !hovered {
            return false;
        }
        let color = target(false, true);
        let from = if crate::motion::enabled() {
            clear()
        } else {
            color
        };
        state.rows.insert(
            key,
            Row {
                lit: false,
                hovered: true,
                from,
                to: color,
                started: now,
            },
        );
        true
    }

    /// Colour of row `key`'s background at `now`; transparent when it has none.
    pub(super) fn color_at(&self, key: u64, now: Instant) -> Rgba {
        let state = self.state.borrow();
        state
            .rows
            .get(&key)
            .map_or_else(clear, |row| row.color_at(now))
    }

    /// Whether any row highlight or new-row reveal is still moving at `now`.
    pub(super) fn animating(&self, now: Instant) -> bool {
        if !crate::motion::enabled() {
            return false;
        }
        let state = self.state.borrow();
        state
            .rows
            .values()
            .any(|row| row.from != row.to && now.saturating_duration_since(row.started) < FADE)
            || state
                .reveals
                .values()
                .any(|started| now.saturating_duration_since(*started) < REVEAL)
    }

    /// Remembers the rows `entries` at `level` show now: rows that just came in (not in the
    /// level's rows last frame) drop in over [`REVEAL`] instead of appearing at once. A level's
    /// first draw only notes its rows.
    pub(super) fn sync_rows(&self, level: usize, entries: &[MenuEntry]) {
        let now = Instant::now();
        let mut state = self.state.borrow_mut();
        state
            .reveals
            .retain(|_, started| now.saturating_duration_since(*started) < REVEAL);
        let ids: Vec<RowId> = entries.iter().map(row_id).collect();
        let Some(previous) = state.levels.get(&level).cloned() else {
            state.levels.insert(level, ids);
            return;
        };
        let mut before: HashMap<RowId, usize> = HashMap::new();
        for id in previous {
            *before.entry(id).or_default() += 1;
        }
        let mut seen: HashMap<RowId, usize> = HashMap::new();
        let fresh: Vec<RowId> = ids
            .iter()
            .filter_map(|id| {
                let count = seen.entry(id.clone()).or_default();
                *count += 1;
                (*count > before.get(id).copied().unwrap_or(0)).then(|| id.clone())
            })
            .collect();
        if crate::motion::enabled() {
            for id in fresh {
                state.reveals.entry((level, id)).or_insert(now);
            }
        }
        state.levels.insert(level, ids);
    }

    /// How far row `entry` at `level` has dropped in since it came in, eased (0 to 1), or `None`
    /// when it isn't dropping in.
    pub(super) fn row_reveal(&self, level: usize, entry: &MenuEntry) -> Option<f32> {
        if !crate::motion::enabled() {
            return None;
        }
        let state = self.state.borrow();
        if state.reveals.is_empty() {
            return None;
        }
        let started = *state.reveals.get(&(level, row_id(entry)))?;
        let elapsed = Instant::now().saturating_duration_since(started);
        (elapsed < REVEAL).then(|| ease_out_soft(elapsed.as_secs_f32() / REVEAL.as_secs_f32()))
    }
}

/// The fading wash under menu row `key`, at the row's own size and corner radius. `lit` is
/// whether the row is keyboard-highlighted or has its submenu open.
pub(super) fn row_wash(highlight: &Highlight, key: u64, lit: bool) -> AnyElement {
    highlight.set_lit(key, lit);
    let highlight = highlight.clone();
    canvas(
        move |_bounds, window, _cx| {
            let now = Instant::now();
            let color = highlight.color_at(key, now);
            if highlight.animating(now) {
                window.request_animation_frame();
            }
            color
        },
        move |bounds, color, window, _cx| {
            if color.a > 0.001 {
                window.paint_quad(quad(
                    bounds,
                    theme::r_8(),
                    color,
                    px(0.),
                    color,
                    BorderStyle::Solid,
                ));
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
    .into_any_element()
}

impl Explorer {
    fn set_menu_hover(&mut self, key: u64, hovered: bool, cx: &mut Context<Self>) {
        let Some(menu) = self.context_menu.open.as_ref() else {
            return;
        };
        if menu.highlight.set_hover(key, hovered) {
            cx.notify();
        }
    }

    /// The pointer entered or left row `ix` of `level`.
    pub(super) fn menu_row_hover(
        &mut self,
        level: usize,
        ix: usize,
        hovered: bool,
        cx: &mut Context<Self>,
    ) {
        self.set_menu_hover(row_key(level, ix), hovered, cx);
    }

    /// The pointer entered or left icon button `ix` of `level`'s action row.
    pub(super) fn menu_action_hover(
        &mut self,
        level: usize,
        ix: usize,
        hovered: bool,
        cx: &mut Context<Self>,
    ) {
        self.set_menu_hover(action_key(level, ix), hovered, cx);
    }
}

/// A deeper accent for the short moment a menu row or icon button is held down.
pub(super) fn pressed_wash() -> Rgba {
    theme::blend(theme::signal_wash(), theme::signal(), 0.10)
}

/// The offset a row drops in from at progress `t` (0 to 1), as `motion::drop_in`.
pub(super) fn reveal_offset(t: f32) -> f32 {
    -DROP * (1. - t)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::motion::force_for_test;

    /// Animations on for the test's lifetime.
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

    fn row(label: &str) -> MenuEntry {
        MenuEntry::Submenu {
            label: label.to_owned().into(),
            access: None,
            enabled: true,
            icon: None,
            glyph: None,
            children: Vec::new(),
            shell: false,
            lazy: None,
            key: None,
            pin: None,
        }
    }

    fn wait(duration: Duration) {
        std::thread::sleep(duration + Duration::from_millis(15));
    }

    /// Hovering fades a row's accent wash in over `FADE` and out again on leave.
    #[test]
    fn hover_fades_in_and_out() {
        let _motion = Motion::on();
        let highlight = Highlight::default();
        assert!(highlight.set_hover(1, true), "new hover");
        let mid = highlight.color_at(1, Instant::now());
        assert!(
            mid.a > 0. && mid.a < theme::signal_wash().a,
            "partway in: {mid:?}"
        );
        wait(FADE);
        assert_eq!(highlight.color_at(1, Instant::now()), theme::signal_wash());
        assert!(!highlight.animating(Instant::now()));

        assert!(highlight.set_hover(1, false), "leave");
        let mid = highlight.color_at(1, Instant::now());
        assert!(mid.a < theme::signal_wash().a, "fading out: {mid:?}");
        wait(FADE);
        assert!(highlight.color_at(1, Instant::now()).a.abs() < 1e-6);
    }

    /// Keyboard highlight moves fade too: the old row fades out and the new one fades in, and a
    /// hovered or lit row keeps its accent band once hover and keyboard states separate.
    #[test]
    fn lit_rows_fade_between_washes() {
        let _motion = Motion::on();
        let highlight = Highlight::default();
        highlight.set_lit(1, false);
        highlight.set_lit(2, false);
        highlight.set_lit(3, false);
        highlight.set_lit(2, true);
        wait(FADE);
        assert_eq!(highlight.color_at(2, Instant::now()), theme::signal_wash());

        highlight.set_lit(2, false);
        highlight.set_lit(3, true);
        let mid = highlight.color_at(3, Instant::now());
        assert!(
            mid.a > clear().a && mid.a < theme::signal_wash().a,
            "{mid:?}"
        );
        assert!(highlight.set_hover(3, true));
        wait(FADE);
        assert_eq!(highlight.color_at(3, Instant::now()), theme::signal_wash());
        assert!(highlight.set_hover(3, false));
        wait(FADE);
        assert_eq!(highlight.color_at(3, Instant::now()), theme::signal_wash());
        highlight.set_lit(3, false);
        wait(FADE);
        assert!(highlight.color_at(3, Instant::now()).a.abs() < 1e-6);
    }

    /// Rows that come into a level later drop in; a level's first draw doesn't animate its rows.
    #[test]
    fn rows_that_come_in_later_drop_in() {
        let _motion = Motion::on();
        let highlight = Highlight::default();
        let (second, third) = (row("second"), row("third"));
        highlight.sync_rows(0, std::slice::from_ref(&second));
        assert!(highlight.row_reveal(0, &second).is_none(), "first draw");

        highlight.sync_rows(0, &[third.clone(), second.clone()]);
        assert!(highlight.row_reveal(0, &second).is_none());
        let progress = highlight.row_reveal(0, &third).expect("dropped in");
        assert!(progress < 0.5, "{progress}");
        assert_eq!(reveal_offset(0.), -DROP);
        assert_eq!(reveal_offset(1.), 0.);
        assert!(highlight.animating(Instant::now()));
        wait(REVEAL);
        assert!(highlight.row_reveal(0, &third).is_none());
        assert!(!highlight.animating(Instant::now()));
    }

    /// With animations off (reduced motion) hovers and new rows take their resting look at once.
    #[test]
    fn without_motion_rows_snap() {
        let highlight = Highlight::default();
        highlight.set_hover(1, true);
        assert_eq!(highlight.color_at(1, Instant::now()), theme::signal_wash());
        assert!(!highlight.animating(Instant::now()));
        let first = row("first");
        let second = row("second");
        highlight.sync_rows(0, std::slice::from_ref(&first));
        highlight.sync_rows(0, &[second.clone(), first]);
        assert!(highlight.row_reveal(0, &second).is_none());
    }
}
