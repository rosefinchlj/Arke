//! List item lifecycle animations for the Details and Icons views (`item_motion.rs`, kept apart
//! from `list.rs` and `cells.rs` so upstream merges touch only a few small hooks):
//!
//! - A few files arriving (new, pasted, moved in, folder updated): they fade and drop in while the
//!   items already there slide out of their old places.
//! - A few files going (deleted, moved out, folder updated): they fade out where they were (drawn
//!   as a non-interactive layer over the list) while neighbours slide closed over them.
//! - A small reorder slides its rows a short way.
//! - The inline rename box fades in instead of popping over the name.
//! - Drag-over folder row highlight fades in and out instead of snapping.
//!
//! Large changes (opening another folder, typing in the filter, a big paste or full refresh) draw
//! directly, as `photos.rs` does. Animations off (`motion::enabled()` false) draws everything in
//! place.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use arke_core::Entry;
use arke_core::filetype::{FileKind, file_kind};
use gpui::{
    AnyElement, AnyWindowHandle, App, BorderStyle, Bounds, Div, Element, ElementId, EntityId,
    InteractiveElement, IntoElement, LayoutId, ParentElement, Pixels, Point, Rgba, SharedString,
    Styled, UniformListDecoration, Window, canvas, div, point, prelude::FluentBuilder as _, px,
    quad, size,
};

mod nav;
mod tree;

use crate::explorer::Explorer;
use crate::motion::ease_out_soft;
use crate::theme;

const MOVE: Duration = Duration::from_millis(240);
const APPEAR: Duration = Duration::from_millis(220);
const LEAVE: Duration = Duration::from_millis(180);
const DROP: f32 = 10.;

/// A small change moves a few items; more than this draws in place.
const AT_MOST_CHANGED: usize = 32;
const AT_MOST_SLIDES: usize = 48;
/// Travel beyond a couple of screens is too far to follow as a slide.
const SLIDE_REACH: f32 = 1600.;

const MODE_ROWS: u8 = 0;
const MODE_GRID: u8 = 1;

/// What identifies one list (its folder and whether it is rows or tiles): a change of this resets
/// the animation instead of animating between unrelated lists.
#[derive(Clone, PartialEq)]
struct Scope {
    folder: Option<PathBuf>,
    mode: u8,
}

/// Row or tile positions in the list's content space, for computing slides and ghost places.
#[derive(Clone, PartialEq)]
struct Layout {
    grid: bool,
    /// Height of one list item (row height, or tile row height).
    item_h: f32,
    cols: usize,
    /// Horizontal pitch between tile columns (grid).
    stride_x: f32,
    /// Left padding of a tile row (grid).
    left: f32,
    ghost_w: Option<f32>,
    ghost_h: f32,
}

impl Layout {
    fn pos(&self, index: usize) -> (f32, f32) {
        if self.grid {
            let col = index % self.cols.max(1);
            let row = index / self.cols.max(1);
            (
                self.left + col as f32 * self.stride_x,
                row as f32 * self.item_h,
            )
        } else {
            (0., index as f32 * self.item_h)
        }
    }
}

struct Slide {
    from: (f32, f32),
    started: Instant,
}

struct Leaving {
    entry: Entry,
    x: f32,
    y: f32,
    width: Option<f32>,
    height: f32,
    tile: bool,
    started: Instant,
}

#[derive(Default)]
struct Inner {
    list: Option<Arc<Vec<Entry>>>,
    scope: Option<Scope>,
    layout: Option<Layout>,
    slides: HashMap<Arc<str>, Slide>,
    appear: HashMap<Arc<str>, Instant>,
    leaving: Vec<Leaving>,
    /// Tests: moves, arrivals and departures recorded since the last reset, unaffected by how
    /// fast the test machine runs.
    #[cfg(test)]
    begun: (usize, usize, usize),
}

/// Per-pane list lifecycle animation state (shared with row wrappers and the ghost layer).
#[derive(Default)]
pub(in crate::explorer) struct ItemMotion {
    inner: Rc<RefCell<Inner>>,
    /// Inline Details folder tree expand/collapse uses clipped blocks, not slides/ghosts.
    pub(in crate::explorer) tree: tree::TreeMotion,
    /// Folder navigation entrance (double-click into a folder, back/forward).
    pub(in crate::explorer) nav: nav::NavEntrance,
    /// List viewport bounds (screen coordinates), shared with the nav reveal curtain.
    list_bounds: RefCell<crate::explorer::marquee::ListBounds>,
}

impl Clone for ItemMotion {
    fn clone(&self) -> Self {
        Self {
            inner: Rc::clone(&self.inner),
            tree: self.tree.clone(),
            nav: self.nav.clone(),
            list_bounds: RefCell::new(Rc::clone(&self.list_bounds.borrow())),
        }
    }
}

impl ItemMotion {
    pub(in crate::explorer) fn set_list_bounds(&self, bounds: crate::explorer::marquee::ListBounds) {
        *self.list_bounds.borrow_mut() = bounds;
    }
    fn note(&self, list: Arc<Vec<Entry>>, scope: Scope, layout: Layout, allowed: bool) {
        let now = Instant::now();
        let mut inner = self.inner.borrow_mut();
        prune(&mut inner, now);
        if !allowed || !crate::motion::enabled() {
            // Also clear when the list itself is unchanged: toggling the tree, filtering or
            // turning system animations off must not leave stale slides or ghosts playing.
            inner.slides.clear();
            inner.appear.clear();
            inner.leaving.clear();
            #[cfg(test)]
            {
                inner.begun = (0, 0, 0);
            }
            inner.list = Some(list);
            inner.scope = Some(scope);
            inner.layout = Some(layout);
            return;
        }
        let same_list = inner
            .list
            .as_ref()
            .is_some_and(|old| Arc::ptr_eq(old, &list));
        let same_scope = inner.scope.as_ref() == Some(&scope);
        let same_layout = inner.layout.as_ref() == Some(&layout);
        if same_list && same_scope && same_layout {
            return;
        }
        if !same_scope || !same_layout {
            inner.slides.clear();
            inner.appear.clear();
            inner.leaving.clear();
            #[cfg(test)]
            {
                inner.begun = (0, 0, 0);
            }
        } else if let Some(old) = inner.list.as_ref().map(Arc::clone) {
            record_changes(&mut inner, &old, &list, &layout, now);
        }
        inner.list = Some(list);
        inner.scope = Some(scope);
        inner.layout = Some(layout);
    }

    /// Opacity (eased 0 to 1) of a row or tile appearing now; `None` once it has arrived.
    pub(in crate::explorer) fn fade_for(&self, name: &Arc<str>) -> Option<f32> {
        if !crate::motion::enabled() {
            return None;
        }
        let inner = self.inner.borrow();
        let started = *inner.appear.get(name)?;
        let t = Instant::now()
            .saturating_duration_since(started)
            .as_secs_f32()
            / APPEAR.as_secs_f32();
        (t < 1.).then(|| ease_out_soft(t.clamp(0., 1.)))
    }

    /// Folder navigation entrance started when the new folder's first listing was committed.
    pub(in crate::explorer) fn trigger_nav(&self, kind: arke_core::NavKind) {
        self.nav.trigger(kind, Instant::now());
    }

    pub(in crate::explorer) fn cancel_nav(&self) {
        self.nav.cancel();
    }

    /// Combined opacity for a row or tile: small watcher changes and folder entrances can both
    /// be fading at the same time, so take the weaker of the two.
    pub(in crate::explorer) fn row_fade(&self, name: &Arc<str>) -> Option<f32> {
        let now = Instant::now();
        match (self.fade_for(name), self.nav.fade_at(now)) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// Screen-space clip rect for the navigation reveal curtain, or `None` when not entering.
    /// Intersected with `uniform_list`'s viewport mask when each row prepaints, so the whole
    /// folder content unfolds from the top of the list down with a crisp, single-layer edge.
    fn curtain_clip(&self, now: Instant) -> Option<Bounds<Pixels>> {
        let lb = self.list_bounds.borrow().get();
        let full = if lb.size.height > px(0.) {
            f32::from(lb.size.height) + 24.
        } else {
            600.
        };
        let h = self.nav.curtain_height(now, full)?.min(full);
        Some(Bounds::new(lb.origin, size(lb.size.width, px(h))))
    }

    /// Offset `(dx, dy)` to draw an item at from its old place, and whether it is still moving.
    fn offset_at(&self, name: &Arc<str>, now: Instant) -> (f32, f32, bool) {
        let mut inner = self.inner.borrow_mut();
        prune(&mut inner, now);
        let mut offset = (0., 0.);
        let mut live = false;
        if let Some(slide) = inner.slides.get(name) {
            let t = now.saturating_duration_since(slide.started).as_secs_f32() / MOVE.as_secs_f32();
            let k = 1. - ease_out_soft(t.clamp(0., 1.));
            offset.0 += slide.from.0 * k;
            offset.1 += slide.from.1 * k;
            live |= t < 1.;
        }
        if let Some(started) = inner.appear.get(name) {
            let t = now.saturating_duration_since(*started).as_secs_f32() / APPEAR.as_secs_f32();
            offset.1 -= DROP * (1. - ease_out_soft(t.clamp(0., 1.)));
            live |= t < 1.;
        }
        offset.1 += self.nav.offset_at(now);
        live |= self.nav.fade_at(now).is_some();
        (offset.0, offset.1, live)
    }

    fn ghost_layer(&self) -> GhostLayer {
        GhostLayer {
            motion: self.clone(),
        }
    }

    fn ghosts_at(&self, now: Instant) -> (Vec<Ghost>, bool) {
        let mut inner = self.inner.borrow_mut();
        prune(&mut inner, now);
        let ghosts = inner
            .leaving
            .iter()
            .map(|leave| {
                let t = now.saturating_duration_since(leave.started).as_secs_f32()
                    / LEAVE.as_secs_f32();
                Ghost {
                    label: leave.entry.shown_name().to_owned().into(),
                    kind: file_kind(&leave.entry),
                    x: leave.x,
                    y: leave.y,
                    width: leave.width,
                    height: leave.height,
                    tile: leave.tile,
                    alpha: 1. - ease_out_soft(t.clamp(0., 1.)),
                }
            })
            .collect::<Vec<_>>();
        let live = !inner.leaving.is_empty();
        (ghosts, live)
    }

    #[cfg(test)]
    fn stats(&self) -> (usize, usize, usize) {
        let now = Instant::now();
        let mut inner = self.inner.borrow_mut();
        prune(&mut inner, now);
        (inner.slides.len(), inner.appear.len(), inner.leaving.len())
    }

    #[cfg(test)]
    fn begun(&self) -> (usize, usize, usize) {
        self.inner.borrow().begun
    }
}

fn prune(inner: &mut Inner, now: Instant) {
    inner
        .slides
        .retain(|_, s| now.saturating_duration_since(s.started) < MOVE);
    inner
        .appear
        .retain(|_, at| now.saturating_duration_since(*at) < APPEAR);
    inner
        .leaving
        .retain(|l| now.saturating_duration_since(l.started) < LEAVE);
}

/// Computes slides for items that stayed (and renamed-in-place items), fades/drop-ins for a few
/// new items, and leaving ghosts for a few removed ones, after `old` changed to `new`.
fn record_changes(inner: &mut Inner, old: &[Entry], new: &[Entry], layout: &Layout, now: Instant) {
    let old_index: HashMap<&str, usize> = old
        .iter()
        .enumerate()
        .map(|(i, e)| (e.name.as_ref(), i))
        .collect();
    let new_index: HashMap<&str, usize> = new
        .iter()
        .enumerate()
        .map(|(i, e)| (e.name.as_ref(), i))
        .collect();

    let added: Vec<usize> = (0..new.len())
        .filter(|&i| !old_index.contains_key(new[i].name.as_ref()))
        .collect();
    let removed: Vec<usize> = (0..old.len())
        .filter(|&i| !new_index.contains_key(old[i].name.as_ref()))
        .collect();

    // A renamed file is not one going and one coming: pair by size and write time so it slides
    // instead of leaving an old-name ghost over its new name.
    let mut taken_removed: HashSet<usize> = HashSet::new();
    let mut renamed: HashMap<usize, usize> = HashMap::new();
    for &n in &added {
        let hit = removed.iter().copied().find(|&r| {
            !taken_removed.contains(&r)
                && old[r].size == new[n].size
                && old[r].modified == new[n].modified
        });
        if let Some(r) = hit {
            taken_removed.insert(r);
            renamed.insert(n, r);
        }
    }
    let added_clean: Vec<usize> = added
        .iter()
        .copied()
        .filter(|i| !renamed.contains_key(i))
        .collect();
    let removed_clean: Vec<usize> = removed
        .iter()
        .copied()
        .filter(|i| !taken_removed.contains(i))
        .collect();

    // Slides for items with an old place.
    let mut slides: Vec<(Arc<str>, (f32, f32))> = Vec::new();
    for (n, entry) in new.iter().enumerate() {
        let old_ix = old_index
            .get(entry.name.as_ref())
            .copied()
            .or_else(|| renamed.get(&n).copied());
        let Some(old_ix) = old_ix else { continue };
        let from = layout.pos(old_ix);
        let to = layout.pos(n);
        let (dx, dy) = (from.0 - to.0, from.1 - to.1);
        if (dx.abs() > 0.5 || dy.abs() > 0.5) && dx.abs() < SLIDE_REACH && dy.abs() < SLIDE_REACH {
            slides.push((Arc::clone(&entry.name), (dx, dy)));
        }
    }
    if slides.len() > AT_MOST_SLIDES {
        slides.clear();
    }
    #[cfg(test)]
    {
        inner.begun.0 += slides.len();
    }
    for (name, from) in slides {
        inner.slides.insert(name, Slide { from, started: now });
    }

    // Fades and ghosts only for small additions/removals that leave most of the list standing.
    let membership = !added_clean.is_empty() || !removed_clean.is_empty();
    let kept = new.len().saturating_sub(added_clean.len());
    let small_change = membership
        && added_clean.len() + removed_clean.len() <= AT_MOST_CHANGED
        && kept * 2 >= old.len();
    if !small_change {
        return;
    }
    #[cfg(test)]
    {
        inner.begun.1 += added_clean.len();
        inner.begun.2 += removed_clean.len();
    }
    for n in added_clean {
        inner.appear.insert(Arc::clone(&new[n].name), now);
    }
    for r in removed_clean {
        let (x, y) = layout.pos(r);
        inner.leaving.push(Leaving {
            entry: old[r].clone(),
            x,
            y,
            width: layout.ghost_w,
            height: layout.ghost_h,
            tile: layout.grid,
            started: now,
        });
    }
    if inner.leaving.len() > AT_MOST_CHANGED * 2 {
        let cut = inner.leaving.len() - AT_MOST_CHANGED * 2;
        inner.leaving.drain(..cut);
    }
}

/// Custom element offsetting its child's drawing (and hitboxes) by its slide/drop offset while
/// keeping the child's layout untouched, as `motion::Flip` does for drag reorders.
struct ItemWrap {
    motion: ItemMotion,
    name: Arc<str>,
    child: AnyElement,
}

impl Element for ItemWrap {
    type RequestLayoutState = ();
    type PrepaintState = Option<Bounds<Pixels>>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&gpui::GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&gpui::GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let now = Instant::now();
        let (dx, dy, live) = self.motion.offset_at(&self.name, now);
        if live {
            window.request_animation_frame();
        }
        let clip = self.motion.curtain_clip(now);
        if let Some(cb) = clip {
            window.with_content_mask(Some(gpui::ContentMask { bounds: cb }), |window| {
                if dx.abs() > 0.01 || dy.abs() > 0.01 {
                    window.with_element_offset(point(px(dx), px(dy)), |window| {
                        self.child.prepaint(window, cx);
                    });
                } else {
                    self.child.prepaint(window, cx);
                }
            });
        } else if dx.abs() > 0.01 || dy.abs() > 0.01 {
            window.with_element_offset(point(px(dx), px(dy)), |window| {
                self.child.prepaint(window, cx);
            });
        } else {
            self.child.prepaint(window, cx);
        }
        clip
    }

    fn paint(
        &mut self,
        _id: Option<&gpui::GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(cb) = *prepaint {
            window.with_content_mask(Some(gpui::ContentMask { bounds: cb }), |window| {
                self.child.paint(window, cx);
            });
        } else {
            self.child.paint(window, cx);
        }
    }
}

/// What a ghost row shows while it fades out.
struct Ghost {
    label: SharedString,
    kind: FileKind,
    x: f32,
    y: f32,
    width: Option<f32>,
    height: f32,
    tile: bool,
    alpha: f32,
}

struct GhostLayer {
    motion: ItemMotion,
}

impl UniformListDecoration for GhostLayer {
    fn compute(
        &self,
        _visible_range: Range<usize>,
        bounds: Bounds<Pixels>,
        _scroll_offset: Point<Pixels>,
        _item_height: Pixels,
        _item_count: usize,
        window: &mut Window,
        _cx: &mut App,
    ) -> AnyElement {
        let (ghosts, live) = self.motion.ghosts_at(Instant::now());
        if live {
            window.request_animation_frame();
        }
        let mut root = div().w(bounds.size.width).h(bounds.size.height);
        for ghost in ghosts {
            root = root.child(ghost_element(ghost));
        }
        root.into_any_element()
    }
}

/// One removed row or tile drawn as plain non-interactive shapes fading out.
fn ghost_element(ghost: Ghost) -> AnyElement {
    let icon_px = theme::icon();
    let box_div = div()
        .absolute()
        .top(px(ghost.y))
        .left(px(ghost.x))
        .map(|d| match ghost.width {
            Some(w) => d.w(px(w)),
            None => d.w_full(),
        })
        .h(px(ghost.height))
        .rounded(theme::r_8())
        .bg(theme::wash_strong())
        .opacity(ghost.alpha);
    if ghost.tile {
        return box_div
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(theme::s_4())
            .px(theme::s_4())
            .child(super::view::cells::kind_icon(ghost.kind, icon_px))
            .child(
                div()
                    .w_full()
                    .truncate()
                    .text_center()
                    .text_size(theme::fs_12())
                    .text_color(theme::text())
                    .child(ghost.label),
            )
            .into_any_element();
    }
    box_div
        .flex()
        .items_center()
        .gap(theme::s_8())
        .pl(theme::s_12())
        .pr(theme::s_8())
        .child(super::view::cells::kind_icon(ghost.kind, icon_px))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(theme::fs_13())
                .text_color(theme::text())
                .child(ghost.label),
        )
        .into_any_element()
}

impl Explorer {
    pub(in crate::explorer) fn note_row_motion(&self) {
        self.note_item_motion(false);
    }

    pub(in crate::explorer) fn note_tile_motion(&self) {
        self.note_item_motion(true);
    }

    fn note_item_motion(&self, grid: bool) {
        let Some(list) = self.view() else {
            return;
        };
        let mode = if grid { MODE_GRID } else { MODE_ROWS };
        let scope = Scope {
            folder: self.current_path().map(Path::to_path_buf),
            mode,
        };
        let layout = if grid {
            let tile = self.tile();
            Layout {
                grid: true,
                item_h: f32::from(tile.h),
                cols: self.measured.grid_cols.max(1),
                stride_x: f32::from(tile.w + self.measured.grid_gap),
                left: f32::from(self.measured.grid_left),
                ghost_w: Some(f32::from(tile.w)),
                ghost_h: f32::from(tile.h),
            }
        } else {
            let h = self.row_height();
            Layout {
                grid: false,
                item_h: f32::from(h),
                cols: 1,
                stride_x: 0.,
                left: 0.,
                ghost_w: self.measured.cols.map(|c| f32::from(c.row)),
                ghost_h: f32::from(h),
            }
        };
        let simple = if grid {
            self.grid_groups().is_none()
        } else {
            self.groups().is_none()
        };
        let tree_active = !grid && self.tree_active();
        let allowed = crate::motion::enabled()
            && !tree_active
            && simple
            && !self.search.mode
            && !self.is_filtering()
            && !self.flow_active()
            && !self.columns_active();
        self.item_motion
            .set_list_bounds(Rc::clone(&self.list_bounds));
        self.item_motion.note(list, scope, layout, allowed);
        if !allowed {
            self.item_motion.cancel_nav();
        }
    }

    #[cfg(test)]
    pub(crate) fn item_motion_begun(&self) -> (usize, usize, usize) {
        self.item_motion.begun()
    }

    #[cfg(test)]
    pub(crate) fn nav_fade_for_test(&self) -> Option<f32> {
        self.item_motion.nav.fade_at(Instant::now())
    }

    #[cfg(test)]
    pub(crate) fn nav_offset_for_test(&self) -> f32 {
        self.item_motion.nav.offset_at(Instant::now())
    }

    #[cfg(test)]
    pub(crate) fn nav_curtain_for_test(&self) -> Option<f32> {
        self.item_motion.nav.curtain_height(Instant::now(), 600.)
    }
}

/// Wraps a row or tile so its drawing slides from where it was (its layout stays put).
pub(in crate::explorer) fn wrap_item(
    motion: &ItemMotion,
    name: Arc<str>,
    child: AnyElement,
) -> AnyElement {
    ItemWrap {
        motion: motion.clone(),
        name,
        child,
    }
    .into_any_element()
}

/// The ghost decoration of the list's `uniform_list` (`with_decoration`).
pub(in crate::explorer) fn ghost_layer(
    motion: &ItemMotion,
) -> impl UniformListDecoration + 'static {
    motion.ghost_layer()
}

// --- Inline rename box fade-in ---

const RENAME_FADE: Duration = Duration::from_millis(180);

thread_local! {
    static RENAME_CLOCK: RefCell<Option<(EntityId, Instant)>> = const { RefCell::new(None) };
}

/// Fades the rename box's own chrome and text in without wrapping or remounting the input: its
/// focus and selection stay untouched. A tiny invisible frame ticker at the end of the box keeps
/// frames coming while it fades and is never inserted before the input.
pub(in crate::explorer) fn rename_fade_box<E: Styled + ParentElement + 'static>(
    d: E,
    input: EntityId,
) -> E {
    if !crate::motion::enabled() {
        return d;
    }
    let now = Instant::now();
    let (fade, live) = RENAME_CLOCK.with(|clock| {
        let mut slot = clock.borrow_mut();
        match &*slot {
            Some((last, started)) if *last == input => {
                let t = now.saturating_duration_since(*started).as_secs_f32()
                    / RENAME_FADE.as_secs_f32();
                if t < 1. {
                    (ease_out_soft(t.clamp(0., 1.)), true)
                } else {
                    (1., false)
                }
            }
            _ => {
                *slot = Some((input, now));
                (0., true)
            }
        }
    });
    if live {
        d.opacity(fade).child(frame_ticker())
    } else {
        d.opacity(fade)
    }
}

/// A 1 px, absolute, unhandled element whose prepaint asks for the next frame.
pub(in crate::explorer) fn frame_ticker() -> AnyElement {
    canvas(
        |_bounds: Bounds<Pixels>, window: &mut Window, _cx: &mut App| {
            window.request_animation_frame();
        },
        |_bounds: Bounds<Pixels>, (), _window: &mut Window, _cx: &mut App| {},
    )
    .absolute()
    .size(px(1.))
    .into_any_element()
}

// --- Drag-over folder row highlight fade ---

const DROP_FADE: Duration = Duration::from_millis(150);

#[derive(Clone, Copy)]
struct DropAnim {
    from: f32,
    to: f32,
    started: Instant,
}

impl DropAnim {
    fn value_at(&self, now: Instant) -> f32 {
        let t = now.saturating_duration_since(self.started).as_secs_f32() / DROP_FADE.as_secs_f32();
        self.from + (self.to - self.from) * ease_out_soft(t.clamp(0., 1.))
    }
}

thread_local! {
    static DROP_ANIMS: RefCell<HashMap<(AnyWindowHandle, usize), DropAnim>> =
        RefCell::new(HashMap::new());
}

/// Replacement for `dnd::told_highlight` on a row wash: keeps `can_drop` and fades the accent
/// wash and outline in and out instead of applying them with `group_drag_over` in one frame.
pub(in crate::explorer) fn drop_highlight(d: Div, told: Rc<Cell<bool>>, row: usize) -> Div {
    let can = Rc::clone(&told);
    d.can_drop(move |_, _, _| can.get())
        .child(drop_glow(told, row))
}

fn drop_glow(told: Rc<Cell<bool>>, row: usize) -> AnyElement {
    canvas(
        move |_bounds, window, _cx| {
            let key = (window.window_handle(), row);
            let target = if told.get() { 1.0 } else { 0.0 };
            let now = Instant::now();
            let enabled = crate::motion::enabled();
            let (alpha, live) = DROP_ANIMS.with(|map| {
                let mut map = map.borrow_mut();
                let mut anim = map.get(&key).copied().unwrap_or(DropAnim {
                    from: 0.,
                    to: 0.,
                    started: now,
                });
                let mut value = anim.value_at(now);
                if (anim.to - target).abs() > 1e-6 {
                    anim.from = value;
                    anim.to = target;
                    anim.started = now;
                }
                value = anim.value_at(now);
                let live = enabled
                    && (value - anim.to).abs() > 1e-4
                    && now.saturating_duration_since(anim.started) < DROP_FADE;
                if anim.to == 0. && !live {
                    map.remove(&key);
                } else {
                    map.insert(key, anim);
                }
                let alpha = if enabled { value } else { target };
                (alpha.clamp(0., 1.), live)
            });
            if live {
                window.request_animation_frame();
            }
            alpha
        },
        move |bounds: Bounds<Pixels>, alpha, window: &mut Window, _cx: &mut App| {
            if alpha > 0.002 {
                let wash = theme::signal_wash();
                let fill = Rgba {
                    a: wash.a * alpha,
                    ..wash
                };
                let line = theme::signal_line();
                let border = Rgba {
                    a: line.a * alpha,
                    ..line
                };
                window.paint_quad(quad(
                    bounds,
                    theme::r_row(),
                    fill,
                    px(1.),
                    border,
                    BorderStyle::Solid,
                ));
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .right_0()
    .bottom_0()
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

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

    fn entry(name: &str) -> Entry {
        Entry::new(name, arke_core::EntryKind::File, 10, None, 0)
    }

    fn arc_list(names: &[&str]) -> Arc<Vec<Entry>> {
        Arc::new(names.iter().map(|n| entry(n)).collect())
    }

    fn layout() -> Layout {
        Layout {
            grid: false,
            item_h: 30.,
            cols: 1,
            stride_x: 0.,
            left: 0.,
            ghost_w: None,
            ghost_h: 30.,
        }
    }

    fn scope() -> Scope {
        Scope {
            folder: Some(PathBuf::from(r"C:\m")),
            mode: MODE_ROWS,
        }
    }

    fn settle(d: Duration) {
        std::thread::sleep(d + Duration::from_millis(20));
    }

    #[test]
    fn a_small_insert_drops_new_row_and_slides_neighbours() {
        let _motion = Motion::on();
        let motion = ItemMotion::default();
        motion.note(arc_list(&["a", "c", "d"]), scope(), layout(), true);
        assert_eq!(motion.stats(), (0, 0, 0), "first list draws still");

        let next = arc_list(&["a", "b", "c", "d"]);
        motion.note(next, scope(), layout(), true);
        // "b" (index 1) is new: fading and dropping in. "c" (old index 1 -> new index 2)
        // starts drawn one row higher (offset -30) and slides down.
        let (dx, dy, live) = motion.offset_at(&Arc::<str>::from("c"), Instant::now());
        assert!(live);
        assert!(
            dx.abs() < 0.01 && (dy + 30.).abs() < 2.,
            "slide offset {dx} {dy}"
        );
        let fade_b = motion.fade_for(&Arc::<str>::from("b"));
        assert!(fade_b.is_some_and(|f| f < 0.5), "{fade_b:?}");
        assert!(
            motion.fade_for(&Arc::<str>::from("a")).is_none(),
            "kept row doesn't fade"
        );

        settle(MOVE.max(APPEAR));
        let (_, dy, live) = motion.offset_at(&Arc::<str>::from("c"), Instant::now());
        assert!(!live && dy.abs() < 0.01);
        assert!(motion.fade_for(&Arc::<str>::from("b")).is_none());
    }

    #[test]
    fn removing_a_row_leaves_a_fading_ghost_and_slides_the_rest() {
        let _motion = Motion::on();
        let motion = ItemMotion::default();
        motion.note(arc_list(&["a", "b", "c"]), scope(), layout(), true);
        motion.note(arc_list(&["a", "c"]), scope(), layout(), true);

        assert_eq!(motion.stats().2, 1, "one ghost for removed row");
        let (_, dy, live) = motion.offset_at(&Arc::<str>::from("c"), Instant::now());
        assert!(
            live && (dy - 30.).abs() < 2.,
            "c starts where its old place (+30 down) was"
        );

        settle(LEAVE);
        assert_eq!(motion.stats().2, 0, "ghost gone after leave");
    }

    #[test]
    fn big_changes_and_new_folders_draw_in_place() {
        let _motion = Motion::on();
        let motion = ItemMotion::default();
        motion.note(arc_list(&["a", "b"]), scope(), layout(), true);
        // Different folder (scope change): no ghosts even if a name repeats.
        motion.note(
            arc_list(&["b", "z"]),
            scope_for(r"C:\other"),
            layout(),
            true,
        );
        assert_eq!(motion.stats(), (0, 0, 0));

        // Huge paste beyond the cap: no appear storm.
        let base = arc_list(&["1", "2", "3"]);
        motion.note(base, scope(), layout(), true);
        let mut many: Vec<Entry> = (0..40).map(|i| entry(&format!("n{i}"))).collect();
        many.extend([entry("1"), entry("2"), entry("3")]);
        motion.note(Arc::new(many), scope(), layout(), true);
        assert_eq!(motion.stats().1, 0, "too many additions to fade all");
    }

    fn scope_for(dir: &str) -> Scope {
        Scope {
            folder: Some(PathBuf::from(dir)),
            mode: MODE_ROWS,
        }
    }

    #[test]
    fn rename_in_place_does_not_leave_ghost_or_fade_new() {
        let _motion = Motion::on();
        let motion = ItemMotion::default();
        motion.note(arc_list(&["a.txt"]), scope(), layout(), true);
        // Same size and modified time as `a.txt` (`entry` sets size 10, modified None).
        motion.note(arc_list(&["b.txt"]), scope(), layout(), true);
        assert_eq!(
            motion.stats(),
            (0, 0, 0),
            "treated as a rename, not remove+add"
        );
    }

    #[test]
    fn without_motion_nothing_moves() {
        let motion = ItemMotion::default();
        motion.note(arc_list(&["a", "c"]), scope(), layout(), true);
        motion.note(arc_list(&["a", "b", "c"]), scope(), layout(), true);
        assert_eq!(motion.stats(), (0, 0, 0));
    }
}
