//! Smooth expand/collapse motion for the inline Details folder tree (`details_tree`), after
//! Winc's `TreeMotion`: a child block opens and closes inside a clip mask while the rows below
//! move with the bottom edge of that block, and chevrons turn smoothly.
//!
//! Why this is separate from `ItemMotion`'s slides and leaving ghosts:
//! - Inline tree listings arrive asynchronously and in partial snapshots, so a child count
//!   threshold misses big folders and per-batch fades restart on every batch. Here the reveal
//!   works for any number of children, and later partial insertions under the same parent extend
//!   the open block without restarting it (keeping its revealed pixel height continuous).
//! - Collapsing removes a whole subtree. Fading simplified ghosts painted over sliding rows
//!   flashed and double-drew. Here the removed rows themselves sit in their original slots inside
//!   a shrinking clip mask while rows below rise flush against that mask's bottom edge: the block
//!   bottom and the first row below it are always at the same screen y, so the two layers never
//!   overlap and never leave a gap.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use arke_core::Entry;
use arke_core::filetype::file_kind;
use arke_core::tree::TreeRow;
use gpui::{
    AnyElement, App, Bounds, ContentMask, Context, Element, ElementId, IntoElement, LayoutId,
    Pixels, Window, div, point, prelude::*, px, size, svg,
};

use super::super::layout;
use super::super::view::cells::{kind_icon, shown_name};
use crate::assets::Icon;
use crate::explorer::Explorer;
use crate::theme;

/// Block open/close duration (Winc uses ~160 ms; 180 ms matches Arke's base motion length).
const TREE_REVEAL: Duration = Duration::from_millis(180);
const CHEVRON_TURN: Duration = Duration::from_millis(150);
const CHEVRON_MAX_TRACKED: usize = 4096;

/// A child row removed by collapsing, drawn (non-interactively) inside the closing block's clip.
#[derive(Clone)]
struct RemovedRow {
    entry: Entry,
    depth: u16,
    expanded: bool,
    selected: bool,
}

struct Block {
    /// First block slot (one below the parent row).
    start: usize,
    count: usize,
    expanding: bool,
    /// Reveal fraction when this tween leg started (0..1).
    from: f32,
    started: Instant,
    removed: Vec<RemovedRow>,
}

impl Block {
    fn reveal_at(&self, now: Instant) -> (f32, bool) {
        let t =
            now.saturating_duration_since(self.started).as_secs_f32() / TREE_REVEAL.as_secs_f32();
        let p = crate::motion::ease_out_soft(t.clamp(0., 1.));
        let target = if self.expanding { 1. } else { 0. };
        let reveal = self.from + (target - self.from) * p;
        (reveal.clamp(0., 1.), t < 1.)
    }
}

struct Turn {
    from: f32,
    to: f32,
    started: Instant,
}

impl Turn {
    fn angle_at(&self, now: Instant) -> f32 {
        let t =
            now.saturating_duration_since(self.started).as_secs_f32() / CHEVRON_TURN.as_secs_f32();
        self.from + (self.to - self.from) * crate::motion::ease_out_soft(t.clamp(0., 1.))
    }
}

#[derive(Default)]
struct Inner {
    list: Option<Arc<Vec<Entry>>>,
    rows: Option<Arc<Vec<TreeRow>>>,
    folder: Option<PathBuf>,
    block: Option<Block>,
    /// Snapshot of `block` for the current rendered frame, shared by `item_count` and the slot
    /// renderer so both always agree even if a frame lands on the exact end of the tween.
    frame_block: Option<ActiveBlock>,
    /// Exact item pitch measured by `uniform_list` on the previous frame.
    item_h: f32,
    chevrons: HashMap<Arc<str>, Turn>,
    /// Tests: (expand, collapse) block motions started, not affected by frame timing.
    #[cfg(test)]
    begun: (usize, usize),
}

/// Per-pane inline-tree animation state (kept on `ItemMotion` so `Explorer` needs no new field).
#[derive(Clone, Default)]
pub(in crate::explorer) struct TreeMotion {
    inner: Rc<RefCell<Inner>>,
}

/// Owned snapshot of a live block for rendering one frame without holding a `RefCell` borrow
/// (rendering real rows calls back into `note`).
#[derive(Clone)]
pub(in crate::explorer) struct ActiveBlock {
    pub(in crate::explorer) start: usize,
    pub(in crate::explorer) count: usize,
    pub(in crate::explorer) reveal: f32,
    removed: Vec<RemovedRow>,
}

impl TreeMotion {
    pub(in crate::explorer) fn note(
        &self,
        list: Arc<Vec<Entry>>,
        rows: Option<Arc<Vec<TreeRow>>>,
        folder: Option<PathBuf>,
        active: bool,
        now: Instant,
        is_selected: &dyn Fn(&str) -> bool,
    ) {
        let mut inner = self.inner.borrow_mut();
        if !active || !crate::motion::enabled() {
            inner.block = None;
            inner.frame_block = None;
            if !active {
                inner.chevrons.clear();
            }
            inner.list = active.then(|| Arc::clone(&list));
            inner.rows = if active { rows } else { None };
            inner.folder = folder;
            return;
        }
        if inner.folder != folder {
            inner.block = None;
            inner.chevrons.clear();
            #[cfg(test)]
            {
                inner.begun = (0, 0);
            }
            inner.folder = folder;
            inner.list = Some(list);
            inner.rows = rows;
            return;
        }
        if inner
            .list
            .as_ref()
            .is_some_and(|old| Arc::ptr_eq(old, &list))
        {
            return;
        }
        if let Some(old_list) = inner.list.as_ref().map(Arc::clone) {
            let old_rows = inner.rows.as_ref().map_or_else(
                || Arc::new(vec![TreeRow::default(); old_list.len()]),
                Arc::clone,
            );
            let new_rows = rows.unwrap_or_else(|| Arc::new(vec![TreeRow::default(); list.len()]));
            apply_listing_change(
                &mut inner,
                &old_list,
                &old_rows,
                &list,
                &new_rows,
                now,
                is_selected,
            );
            inner.rows = Some(new_rows);
        } else {
            inner.rows = rows;
        }
        inner.list = Some(list);
    }

    /// Live block at `now`, if any (test access; rendering uses the per-frame `frame_block`).
    #[cfg(test)]
    pub(in crate::explorer) fn active_block(&self, now: Instant) -> Option<ActiveBlock> {
        if !crate::motion::enabled() {
            return None;
        }
        let inner = self.inner.borrow();
        Self::snapshot_block(inner.block.as_ref()?, now).map(|(b, _)| b)
    }

    fn snapshot_block(b: &Block, now: Instant) -> Option<(ActiveBlock, bool)> {
        if !crate::motion::enabled() {
            return None;
        }
        let (reveal, live) = b.reveal_at(now);
        if !live {
            return None;
        }
        Some((
            ActiveBlock {
                start: b.start,
                count: b.count,
                reveal,
                removed: b.removed.clone(),
            },
            live,
        ))
    }

    /// Refreshes the one snapshot used for the whole frame (before `details_list` sets item count).
    pub(in crate::explorer) fn begin_frame(&self, now: Instant) {
        let mut inner = self.inner.borrow_mut();
        inner.frame_block = inner
            .block
            .as_ref()
            .and_then(|b| Self::snapshot_block(b, now))
            .map(|(b, _)| b);
        if inner.block.as_ref().is_some_and(|b| !b.reveal_at(now).1) {
            inner.block = None;
        }
    }

    pub(in crate::explorer) fn set_item_h(&self, item_h: f32) {
        self.inner.borrow_mut().item_h = item_h;
    }

    pub(in crate::explorer) fn clear_active(&self) {
        let mut inner = self.inner.borrow_mut();
        inner.block = None;
        inner.frame_block = None;
        inner.list = None;
        inner.rows = None;
    }

    pub(in crate::explorer) fn extra_slots(&self) -> usize {
        let inner = self.inner.borrow();
        inner.frame_block.as_ref().map_or(0, |b| b.removed.len())
    }

    fn frame_block(&self) -> Option<ActiveBlock> {
        self.inner.borrow().frame_block.clone()
    }

    fn item_h(&self, fallback: f32) -> f32 {
        let stored = self.inner.borrow().item_h;
        if stored > 0. { stored } else { fallback }
    }

    /// Angle in radians for a folder row's chevron, tweening toward 0 or π/2.
    pub(in crate::explorer) fn chevron_angle(
        &self,
        name: &Arc<str>,
        expanded: bool,
        now: Instant,
    ) -> (f32, bool) {
        let target = if expanded {
            std::f32::consts::FRAC_PI_2
        } else {
            0.
        };
        let enabled = crate::motion::enabled();
        let mut inner = self.inner.borrow_mut();
        if inner.chevrons.len() >= CHEVRON_MAX_TRACKED {
            inner
                .chevrons
                .retain(|_, turn| now.saturating_duration_since(turn.started) < CHEVRON_TURN);
        }
        let turn = inner.chevrons.entry(Arc::clone(name)).or_insert(Turn {
            from: target,
            to: target,
            started: now,
        });
        if !enabled {
            turn.from = target;
            turn.to = target;
            turn.started = now;
            return (target, false);
        }
        if (turn.to - target).abs() > 1e-6 {
            let current = turn.angle_at(now);
            turn.from = current;
            turn.to = target;
            turn.started = now;
        }
        let angle = turn.angle_at(now);
        let live = now.saturating_duration_since(turn.started) < CHEVRON_TURN
            && (angle - target).abs() > 1e-4;
        if live { (angle, true) } else { (target, false) }
    }
}

/// Number of visible descendant rows starting at `start` (parent is `start - 1`).
fn descendant_count(rows: &[TreeRow], start: usize) -> usize {
    let Some(parent) = start.checked_sub(1).and_then(|p| rows.get(p)) else {
        return 0;
    };
    let pd = parent.depth;
    rows.get(start..)
        .map_or(0, |tail| tail.iter().take_while(|r| r.depth > pd).count())
}

/// Reacts to one snapshot change of the flattened tree. Only a single contiguous child block
/// appearing under an expanded parent, or disappearing because that parent collapsed, starts a
/// block motion. Plain file additions/removals in the folder (parent's `expanded` unchanged, no
/// newly materialised child block) never start one.
fn apply_listing_change(
    inner: &mut Inner,
    old_list: &[Entry],
    old_rows: &[TreeRow],
    list: &[Entry],
    rows: &[TreeRow],
    now: Instant,
    is_selected: &dyn Fn(&str) -> bool,
) {
    // Later batches of an async listing may insert sorted names anywhere among children already
    // shown: handle them as an extension of the running expand block before plain diff shapes.
    if try_extend_expand(inner, old_list, list, rows, now) {
        return;
    }

    let common = old_list.len().min(list.len());
    let mut start = 0;
    while start < common && old_list[start].name == list[start].name {
        start += 1;
    }
    let mut suffix = 0;
    while suffix < common - start
        && old_list[old_list.len() - 1 - suffix].name == list[list.len() - 1 - suffix].name
    {
        suffix += 1;
    }
    let removed_n = (old_list.len() - suffix).saturating_sub(start);
    let added_n = (list.len() - suffix).saturating_sub(start);

    if removed_n == 0 && added_n > 0 {
        handle_insert(inner, old_rows, rows, start, added_n, now);
        return;
    }
    if added_n == 0
        && removed_n > 0
        && start >= 1
        && start - 1 < rows.len()
        && start < old_rows.len()
    {
        let parent_collapsed = old_rows[start - 1].expanded && !rows[start - 1].expanded;
        let pd = old_rows[start - 1].depth;
        let all_children = start + removed_n <= old_rows.len()
            && old_rows[start..start + removed_n]
                .iter()
                .all(|r| r.depth > pd);
        if parent_collapsed && all_children {
            let removed: Vec<RemovedRow> = old_list[start..start + removed_n]
                .iter()
                .zip(&old_rows[start..start + removed_n])
                .map(|(entry, tr)| RemovedRow {
                    entry: entry.clone(),
                    depth: tr.depth,
                    expanded: tr.expanded,
                    selected: is_selected(entry.name.as_ref()),
                })
                .collect();
            if !removed.is_empty() {
                let count = removed.len();
                inner.block = Some(Block {
                    start,
                    count,
                    expanding: false,
                    from: 1.,
                    started: now,
                    removed,
                });
                #[cfg(test)]
                {
                    inner.begun.1 += 1;
                }
            }
            return;
        }
    }

    // Unrelated edit while a block is running: keep it if it doesn't touch its slots (shifting
    // its start index if rows above it moved); drop it if the changed window overlapped the block.
    if let Some(b) = inner.block.as_mut() {
        let b_end = b.start + b.count;
        match added_n.cmp(&removed_n) {
            std::cmp::Ordering::Equal => inner.block = None,
            std::cmp::Ordering::Greater => {
                let net = added_n - removed_n;
                if start + net <= b.start {
                    b.start += net;
                } else if start < b_end {
                    inner.block = None;
                }
            }
            std::cmp::Ordering::Less => {
                let gone = removed_n - added_n;
                if start + gone <= b.start {
                    b.start -= gone;
                } else if start < b_end {
                    inner.block = None;
                }
            }
        }
    }
}

fn handle_insert(
    inner: &mut Inner,
    old_rows: &[TreeRow],
    rows: &[TreeRow],
    start: usize,
    added_n: usize,
    now: Instant,
) {
    if start == 0 || start + added_n > rows.len() {
        return;
    }
    let parent = rows[start - 1];
    if !parent.expanded || rows[start].depth <= parent.depth {
        return;
    }
    let pd = parent.depth;
    if !rows[start..start + added_n].iter().all(|r| r.depth > pd) {
        return;
    }
    let old_parent_depth = old_rows.get(start - 1).map_or(pd, |r| r.depth);
    let parent_had_children = old_rows
        .get(start)
        .is_some_and(|r| r.depth > old_parent_depth);

    if !parent_had_children {
        // First children materialising for this expansion: open once for the whole block.
        // If the folder was mid-collapse, pick up from its current reveal fraction so the
        // clip height and below-row positions don't jump back to zero.
        let from = inner
            .block
            .as_ref()
            .filter(|b| !b.expanding && b.start == start)
            .and_then(|b| {
                let (r, live) = b.reveal_at(now);
                live.then_some(r)
            })
            .unwrap_or(0.);
        let count = descendant_count(rows, start);
        if count > 0 {
            inner.block = Some(Block {
                start,
                count,
                expanding: true,
                from,
                started: now,
                removed: Vec::new(),
            });
            #[cfg(test)]
            {
                inner.begun.0 += 1;
            }
        }
    }
    // A later insertion under an already populated parent with no matching block running:
    // draw in place (don't start a block that would snap existing children).
}

/// Extends a running expand block when new children arrive under the same parent while rows
/// above and below that parent's subtree are unchanged. Keeps the revealed height continuous.
fn try_extend_expand(
    inner: &mut Inner,
    old_list: &[Entry],
    list: &[Entry],
    rows: &[TreeRow],
    now: Instant,
) -> bool {
    let Some(b) = inner.block.as_ref().filter(|b| b.expanding) else {
        return false;
    };
    let (b_start, b_count) = (b.start, b.count);
    let (reveal, live) = b.reveal_at(now);
    if !live || b_start == 0 || b_start + b_count > old_list.len() || b_start > list.len() {
        return false;
    }
    if !rows.get(b_start - 1).is_some_and(|r| r.expanded) {
        return false;
    }
    let old_after = old_list.len() - (b_start + b_count);
    if old_after > list.len().saturating_sub(b_start) {
        return false;
    }
    let new_end = list.len() - old_after;
    if new_end < b_start + b_count || new_end > rows.len() {
        return false;
    }
    if !(0..b_start).all(|i| old_list[i].name == list[i].name) {
        return false;
    }
    if !(0..old_after)
        .all(|k| old_list[old_list.len() - 1 - k].name == list[list.len() - 1 - k].name)
    {
        return false;
    }
    let pd = rows[b_start - 1].depth;
    if !rows[b_start..new_end].iter().all(|r| r.depth > pd) {
        return false;
    }
    if new_end - b_start > b_count {
        let new_count = new_end - b_start;
        let revealed_rows = reveal * b_count as f32;
        if let Some(b_mut) = inner.block.as_mut() {
            b_mut.count = new_count;
            b_mut.from = (revealed_rows / new_count as f32).clamp(0., 1.);
            b_mut.started = now;
        }
    }
    true
}

/// Which content one virtual `uniform_list` slot draws during a block animation.
///
/// `uniform_list` only prepaints slots in its `visible_range`, computed from un-offset slot
/// positions. So each slot renders whatever belongs at its position right now:
/// - Slots above the parent (`slot_ix < start`) draw live `view[slot_ix]` in place.
/// - Slots whose position falls inside the block's revealed height draw block row
///   `slot_ix - start` in place, clipped to the block's bottom edge (`block_row` is the index
///   into the block's rows).
/// - Slots below that draw consecutive below-block live rows (`below_offset` increases by
///   exactly 1 from slot to slot) with a small `dy` (`-item_h < dy <= 0`) that puts each row at
///   its exact continuous position `block_bottom + below_offset * item_h`. Since `|dy| <= item_h`,
///   every row drawn on screen comes from a slot inside `visible_range`.
enum SlotPlace {
    Above,
    Block { block_row: usize },
    Below { below_offset: usize, dy: f32 },
}

fn slot_place(slot_ix: usize, start: usize, count: usize, reveal: f32, item_h: f32) -> SlotPlace {
    if count == 0 || item_h <= 0. || slot_ix < start {
        return SlotPlace::Above;
    }
    let d = (slot_ix - start) as f32 * item_h;
    let revealed = (reveal * count as f32 * item_h).max(0.);
    if d < revealed {
        return SlotPlace::Block {
            block_row: slot_ix - start,
        };
    }
    // m = floor(x) has m(x + 1) == m(x) + 1, so consecutive slots below the block pick
    // consecutive rows (never skipping or repeating one) and land within (-h, 0] of the slot.
    let m = ((d - revealed) / item_h).floor().max(0.) as usize;
    let dy = (revealed + m as f32 * item_h - d).clamp(-item_h, 0.);
    SlotPlace::Below {
        below_offset: m,
        dy,
    }
}

/// Screen-space drawing offset and clip `(top_y, height)` for one slot, matching `slot_place`.
fn slot_geometry(
    slot_ix: usize,
    start: usize,
    count: usize,
    reveal: f32,
    item_h: f32,
    origin_y: f32,
) -> (f32, Option<(f32, f32)>) {
    match slot_place(slot_ix, start, count, reveal, item_h) {
        SlotPlace::Above => (0., None),
        SlotPlace::Block { .. } => {
            let block_top = origin_y - (slot_ix - start) as f32 * item_h;
            let reveal_h = (reveal * count as f32 * item_h).max(0.);
            (0., Some((block_top, reveal_h)))
        }
        SlotPlace::Below { dy, .. } => (dy, None),
    }
}

/// Offsets drawing (and hitboxes) of slots below the block and clips slots inside the block to
/// its current revealed height, intersected with `uniform_list`'s viewport mask.
struct TreeSlotWrap {
    child: AnyElement,
    slot_ix: usize,
    start: usize,
    count: usize,
    reveal: f32,
    item_h: f32,
}

impl Element for TreeSlotWrap {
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
        bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        window.request_animation_frame();
        let (dy, clip) = slot_geometry(
            self.slot_ix,
            self.start,
            self.count,
            self.reveal,
            self.item_h,
            f32::from(bounds.origin.y),
        );
        let clip_bounds = clip.map(|(top, h)| {
            Bounds::new(
                point(bounds.origin.x, px(top)),
                size(bounds.size.width, px(h)),
            )
        });
        let offset_y = (dy.abs() > 0.01).then(|| px(dy));
        if let Some(cb) = clip_bounds {
            window.with_content_mask(Some(ContentMask { bounds: cb }), |window| match offset_y {
                Some(d) => {
                    window.with_element_offset(point(px(0.), d), |window| {
                        self.child.prepaint(window, cx);
                    });
                }
                None => {
                    self.child.prepaint(window, cx);
                }
            });
        } else if let Some(d) = offset_y {
            window.with_element_offset(point(px(0.), d), |window| {
                self.child.prepaint(window, cx);
            });
        } else {
            self.child.prepaint(window, cx);
        }
        clip_bounds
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
        if let Some(clip) = prepaint.as_ref() {
            let cb = *clip;
            window.with_content_mask(Some(ContentMask { bounds: cb }), |window| {
                self.child.paint(window, cx);
            });
        } else {
            self.child.paint(window, cx);
        }
    }
}

enum PlannedSlot {
    Live(usize),
    Removed(usize),
    Blank,
}

/// Maps each slot in `range` to a live `view` index or a removed row; returns the plan and how
/// many live rows it references. Live indices in slot order are strictly increasing.
fn plan_slots(
    range: &Range<usize>,
    entries_len: usize,
    block: &ActiveBlock,
    item_h: f32,
) -> (Vec<PlannedSlot>, usize) {
    let (start, count) = (block.start, block.count);
    let is_collapse = !block.removed.is_empty();
    // Live `view` index of the first row below the block: right after the removed subtree for
    // a collapse, or right after the newly inserted child block for an expand.
    let below_base = if is_collapse { start } else { start + count };
    let mut live_count = 0;
    let slots = range
        .clone()
        .map(|slot| {
            let v = match slot_place(slot, start, count, block.reveal, item_h) {
                SlotPlace::Block { block_row } if is_collapse => {
                    if block_row < block.removed.len() {
                        return PlannedSlot::Removed(block_row);
                    }
                    None
                }
                SlotPlace::Above | SlotPlace::Block { .. } => Some(slot),
                SlotPlace::Below { below_offset, .. } => Some(below_base + below_offset),
            };
            match v {
                Some(v) if v < entries_len => {
                    live_count += 1;
                    PlannedSlot::Live(v)
                }
                _ => PlannedSlot::Blank,
            }
        })
        .collect();
    (slots, live_count)
}

impl Explorer {
    /// Samples inline-tree motion at the very start of `details_list`, before its `item_count`
    /// is computed, and snapshots this frame's block so `item_count` and row rendering agree.
    /// (Sampling inside `render_rows` would only happen during prepaint, after `item_count` was
    /// already fixed, flashing one collapsed frame before the block opened.)
    pub(in crate::explorer) fn note_tree_motion(&self) {
        let now = Instant::now();
        if !self.tree_active() || self.groups().is_some() {
            self.item_motion.tree.clear_active();
            return;
        }
        // `measured.laid_items` and `last_item_size` both describe the previous frame here,
        // before `details_list` overwrites `laid_items` below: their ratio is `uniform_list`'s
        // exact item pitch, unaffected by item count changes on an expand's first frame.
        let last_items = self.measured.laid_items;
        let measured_h = self
            .scroll
            .0
            .borrow()
            .last_item_size
            .map(|s| s.contents.height);
        let fallback = f32::from(self.row_height());
        let pitch = match measured_h {
            Some(h) if last_items > 0 && h > gpui::px(0.) => f32::from(h) / last_items as f32,
            _ => fallback,
        };
        if let Some(list) = self.view() {
            let rows = self.tree_flat().map(|(_, rows)| rows);
            self.item_motion.tree.note(
                list,
                rows,
                self.current_path().map(std::path::Path::to_path_buf),
                true,
                now,
                &|name: &str| self.selection.contains(name),
            );
            self.item_motion.tree.set_item_h(pitch);
            self.item_motion.tree.begin_frame(now);
        }
    }

    /// Extra `uniform_list` slots while a collapse block's removed rows are still on screen.
    pub(in crate::explorer) fn tree_motion_extra_slots(&self) -> usize {
        if !self.tree_active() || self.groups().is_some() {
            return 0;
        }
        self.item_motion.tree.extra_slots()
    }

    /// Last rendered frame's block state `(start, count, reveal, removed_rows)`, for tests.
    #[cfg(test)]
    pub(crate) fn tree_frame_block_for_test(&self) -> Option<(usize, usize, f32, usize)> {
        self.item_motion
            .tree
            .frame_block()
            .map(|b| (b.start, b.count, b.reveal, b.removed.len()))
    }

    /// Smooth chevron angle and whether a frame ticker is needed (`tree.rs` hook).
    pub(in crate::explorer) fn tree_chevron_angle(
        &self,
        name: &Arc<str>,
        expanded: bool,
    ) -> (f32, bool) {
        self.item_motion
            .tree
            .chevron_angle(name, expanded, Instant::now())
    }

    /// Renders `range` of the tree's slot space while a block motion is live, or `None` to use
    /// the list's normal row rendering. Always returns exactly `range.len()` elements.
    pub(in crate::explorer) fn render_tree_motion_rows(
        &mut self,
        range: Range<usize>,
        focused: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<Vec<AnyElement>> {
        if !self.tree_active() || self.groups().is_some() || range.is_empty() {
            return None;
        }
        let block = self.item_motion.tree.frame_block()?;
        let entries = self.view()?;
        let row_h = self.row_height();
        let item_h = self.item_motion.tree.item_h(f32::from(row_h));
        let (slots, live_count) = plan_slots(&range, entries.len(), &block, item_h);
        let rendered_live = self.render_live_runs(&slots, live_count, focused, window, cx)?;

        let (start, count) = (block.start, block.count);
        let mut live_iter = rendered_live.into_iter();
        let mut out = Vec::with_capacity(slots.len());
        for (i, s) in slots.into_iter().enumerate() {
            let slot_ix = range.start + i;
            let child = match s {
                PlannedSlot::Live(_) => live_iter.next()?,
                PlannedSlot::Removed(ri) => {
                    self.removed_tree_row(block.removed.get(ri)?, row_h, focused)
                }
                PlannedSlot::Blank => div().h(row_h).into_any_element(),
            };
            if slot_ix < start {
                out.push(child);
            } else {
                out.push(
                    TreeSlotWrap {
                        child,
                        slot_ix,
                        start,
                        count,
                        reveal: block.reveal,
                        item_h,
                    }
                    .into_any_element(),
                );
            }
        }
        debug_assert_eq!(out.len(), range.len());
        Some(out)
    }

    /// Renders the live `view` rows needed by `slots` in contiguous runs through upstream
    /// `render_rows`, so selection, icons, indentation, tooltips and column cells stay identical.
    fn render_live_runs(
        &mut self,
        slots: &[PlannedSlot],
        live_count: usize,
        focused: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<Vec<AnyElement>> {
        let mut rendered_live: Vec<AnyElement> = Vec::with_capacity(live_count);
        let mut run: Option<Range<usize>> = None;
        for s in slots {
            match (s, run.as_mut()) {
                (PlannedSlot::Live(v), Some(r)) if r.end == *v => r.end += 1,
                (PlannedSlot::Live(v), _) => {
                    if let Some(r) = run.take() {
                        let tips = self.column_name_tips(r.clone(), window);
                        rendered_live.extend(self.render_rows(r, focused, tips, cx));
                    }
                    run = Some(*v..*v + 1);
                }
                (_, _) => {
                    if let Some(r) = run.take() {
                        let tips = self.column_name_tips(r.clone(), window);
                        rendered_live.extend(self.render_rows(r, focused, tips, cx));
                    }
                }
            }
        }
        if let Some(r) = run {
            let tips = self.column_name_tips(r.clone(), window);
            rendered_live.extend(self.render_rows(r, focused, tips, cx));
        }
        (rendered_live.len() == live_count).then_some(rendered_live)
    }

    /// A removed row drawn like a real Details tree row (same paddings, indent, icon, name and
    /// detail columns), with no element ids and no mouse handlers: it is purely visual while
    /// the block's clip closes over it.
    fn removed_tree_row(&self, row: &RemovedRow, row_h: Pixels, focused: bool) -> AnyElement {
        let entry = &row.entry;
        let chevron_svg = entry.is_dir_like().then(|| {
            svg()
                .path(Icon::ChevronRight.path())
                .size(theme::icon_sm())
                .text_color(theme::text_subtle())
                .with_transformation(gpui::Transformation::rotate(gpui::radians(
                    if row.expanded {
                        std::f32::consts::FRAC_PI_2
                    } else {
                        0.
                    },
                )))
        });
        let lead = div()
            .flex()
            .flex_none()
            .items_center()
            .pl(theme::tree_indent() * f32::from(row.depth))
            .child(
                div()
                    .size(theme::tree_chevron())
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .children(chevron_svg),
            )
            .child(div().w(theme::s_4()).flex_none())
            .child(kind_icon(file_kind(entry), theme::icon()));

        let inset = theme::row_wash_inset();
        let selected = row.selected;
        let name_w = self.measured.cols.map(|c| c.name);
        let row_w = self.measured.cols.map(|c| c.row);
        div()
            .relative()
            .map(|d| match row_w {
                Some(w) => d.w(w).flex_none(),
                None => d.w_full(),
            })
            .h(row_h)
            .flex()
            .items_center()
            .pl(layout::row_pad_l())
            .pr(layout::row_pad_r())
            .gap(layout::col_gap())
            .child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .top(inset)
                    .bottom(inset)
                    .rounded(theme::r_row())
                    .when(selected, |d| d.bg(theme::list_selection(focused))),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(layout::col_gap())
                    .map(|d| match name_w {
                        Some(w) => d.w(w).flex_none(),
                        None => d.flex_1().min_w_0(),
                    })
                    .child(lead)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(shown_name(entry, self.display.show_extensions)),
                    ),
            )
            .children(self.detail_cells(entry))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use arke_core::EntryKind;
    use std::path::PathBuf;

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

    fn entry(name: &str, dir: bool) -> Entry {
        Entry::new(
            name,
            if dir { EntryKind::Dir } else { EntryKind::File },
            1,
            None,
            0,
        )
    }

    fn row(depth: u16, expanded: bool) -> TreeRow {
        TreeRow {
            depth,
            expanded,
            loading: false,
        }
    }

    fn folder_path() -> PathBuf {
        PathBuf::from(r"C:\tree-motion")
    }

    fn not_selected(_: &str) -> bool {
        false
    }

    /// Builds an expanded folder "sub" (at index 1) with `n` children plus sibling rows.
    fn expanded_tree(n: usize) -> (Arc<Vec<Entry>>, Arc<Vec<TreeRow>>) {
        let mut entries = vec![entry("a.txt", false), entry("sub", true)];
        let mut rows = vec![row(0, false), row(0, true)];
        for i in 0..n {
            entries.push(entry(&format!("sub\\f{i:03}"), false));
            rows.push(row(1, false));
        }
        entries.push(entry("z.txt", false));
        rows.push(row(0, false));
        (Arc::new(entries), Arc::new(rows))
    }

    fn collapsed_base() -> (Arc<Vec<Entry>>, Arc<Vec<TreeRow>>) {
        (
            Arc::new(vec![
                entry("a.txt", false),
                entry("sub", true),
                entry("z.txt", false),
            ]),
            Arc::new(vec![row(0, false), row(0, false), row(0, false)]),
        )
    }

    #[test]
    fn large_expansion_has_no_count_cap_and_opens_smoothly() {
        let _motion = Motion::on();
        let tm = TreeMotion::default();
        let t0 = Instant::now();
        let (base_list, base_rows) = collapsed_base();
        tm.note(
            Arc::clone(&base_list),
            Some(base_rows),
            Some(folder_path()),
            true,
            t0,
            &not_selected,
        );

        // Folder clicked: Loading snapshot adds no child rows yet (only chevron flips).
        let loading_rows = Arc::new(vec![row(0, false), row(0, true), row(0, false)]);
        tm.note(
            base_list,
            Some(loading_rows),
            Some(folder_path()),
            true,
            t0,
            &not_selected,
        );
        assert!(tm.active_block(t0).is_none(), "loading has no children yet");

        // 120 children arrive in one async listing (well above the generic 32 cap).
        let (list, rows) = expanded_tree(120);
        tm.note(
            list,
            Some(rows),
            Some(folder_path()),
            true,
            t0,
            &not_selected,
        );
        let b = tm.active_block(t0).expect("big expand starts block");
        assert_eq!(b.count, 120);
        assert!(b.reveal < 0.05, "starts closed: {}", b.reveal);
        tm.begin_frame(t0);
        assert_eq!(tm.extra_slots(), 0, "expand uses post-expand slot count");

        // Mid-way some portion is open and still live.
        let mid = t0 + Duration::from_millis(60);
        let bm = tm.active_block(mid).expect("still revealing mid-way");
        assert!(
            bm.reveal > 0.2 && bm.reveal < 1.,
            "mid reveal {}",
            bm.reveal
        );
        let after = t0 + TREE_REVEAL + Duration::from_millis(10);
        assert!(tm.active_block(after).is_none(), "settles after duration");
    }

    fn old_entries_loading() -> Arc<Vec<Entry>> {
        Arc::new(vec![entry("sub", true), entry("z.txt", false)])
    }

    #[test]
    fn partial_batches_extend_expand_without_restarting_from_zero() {
        let _motion = Motion::on();
        let tm = TreeMotion::default();
        let t0 = Instant::now();
        tm.note(
            old_entries_loading(),
            Some(Arc::new(vec![row(0, false), row(0, false)])),
            Some(folder_path()),
            true,
            t0,
            &not_selected,
        );
        // First batch: 10 children.
        let mut entries = vec![entry("sub", true)];
        let mut rows = vec![row(0, true)];
        for i in 0..10 {
            entries.push(entry(&format!("sub\\b{i:02}"), false));
            rows.push(row(1, false));
        }
        entries.push(entry("z.txt", false));
        rows.push(row(0, false));
        tm.note(
            Arc::new(entries),
            Some(Arc::new(rows)),
            Some(folder_path()),
            true,
            t0,
            &not_selected,
        );
        assert_eq!(tm.active_block(t0).map(|b| b.count), Some(10));

        // 60 ms into the first tween, 30 more children arrive (including one sorted before "b00").
        let t1 = t0 + Duration::from_millis(60);
        let before_reveal = tm.active_block(t1).map_or(0., |b| b.reveal);
        let revealed_rows_before = before_reveal * 10.0;
        let mut entries2 = vec![entry("sub", true), entry("sub\\a00", false)];
        let mut rows2 = vec![row(0, true), row(1, false)];
        for i in 0..10 {
            entries2.push(entry(&format!("sub\\b{i:02}"), false));
            rows2.push(row(1, false));
        }
        for i in 0..29 {
            entries2.push(entry(&format!("sub\\c{i:02}"), false));
            rows2.push(row(1, false));
        }
        entries2.push(entry("z.txt", false));
        rows2.push(row(0, false));
        tm.note(
            Arc::new(entries2),
            Some(Arc::new(rows2)),
            Some(folder_path()),
            true,
            t1,
            &not_selected,
        );
        let b = tm.active_block(t1).expect("block still active");
        assert_eq!(b.count, 40, "block now covers all 40 children");
        let revealed_rows_now = b.reveal * b.count as f32;
        assert!(
            (revealed_rows_now - revealed_rows_before).abs() < 1e-3,
            "revealed height is continuous: before {revealed_rows_before}, after {revealed_rows_now}"
        );
        assert!(b.reveal > 0., "does not reset to closed");
    }

    #[test]
    fn collapse_clips_subtree_and_plain_deletes_do_not_animate() {
        let _motion = Motion::on();
        let tm = TreeMotion::default();
        let t0 = Instant::now();
        let (list, rows) = expanded_tree(60);
        tm.note(
            Arc::clone(&list),
            Some(rows),
            Some(folder_path()),
            true,
            t0,
            &not_selected,
        );

        // A plain watcher file deletion ("sub\\f000") must not create a block.
        let del_entries: Vec<Entry> = list
            .iter()
            .filter(|e| e.name.as_ref() != "sub\\f000")
            .cloned()
            .collect();
        let mut del_rows = vec![row(0, false), row(0, true)];
        del_rows.extend((0..59).map(|_| row(1, false)));
        del_rows.push(row(0, false));
        tm.note(
            Arc::new(del_entries),
            Some(Arc::new(del_rows)),
            Some(folder_path()),
            true,
            t0,
            &not_selected,
        );
        assert!(
            tm.active_block(t0).is_none(),
            "watcher delete is not a tree collapse"
        );

        // Re-baseline, then collapse the folder via its parent `expanded` flag.
        let (list2, rows2) = expanded_tree(60);
        tm.note(
            list2,
            Some(rows2),
            Some(folder_path()),
            true,
            t0,
            &not_selected,
        );
        let collapsed_entries = vec![
            entry("a.txt", false),
            entry("sub", true),
            entry("z.txt", false),
        ];
        let collapsed_rows = vec![row(0, false), row(0, false), row(0, false)];
        tm.note(
            Arc::new(collapsed_entries),
            Some(Arc::new(collapsed_rows)),
            Some(folder_path()),
            true,
            t0,
            &not_selected,
        );
        let b = tm.active_block(t0).expect("collapse starts block");
        assert_eq!(b.start, 2, "block starts right after parent at index 1");
        assert_eq!(b.count, 60);
        assert_eq!(b.removed.len(), 60);
        assert!(b.reveal > 0.99, "starts fully open");
        tm.begin_frame(t0);
        assert_eq!(tm.extra_slots(), 60, "collapse adds back 60 virtual slots");

        let mid = t0 + Duration::from_millis(50);
        let bm = tm.active_block(mid).expect("mid collapse active");
        assert!(bm.reveal < 1. && bm.reveal > 0.);

        let after = t0 + TREE_REVEAL + Duration::from_millis(10);
        assert!(
            tm.active_block(after).is_none(),
            "collapse finishes cleanly"
        );
    }

    /// The geometry contract that keeps expand/collapse flash-free and jitter-free:
    /// - every slot's visible (clipped) row interval touches the next slot's exactly: no
    ///   overlaps, no blank gaps, for every intermediate reveal fraction;
    /// - below-block rows advance `below_offset` by exactly one per slot, so no row is skipped
    ///   and `uniform_list`'s `visible_range` always contains on-screen rows (`|dy| <= item_h`);
    /// - `reveal = 1` draws every row at its pre-change slot position (collapse start == old
    ///   frame) and `reveal = 0` draws every slot at `view[slot]` with zero offset (end ==
    ///   post-change frame), so handing back to normal rendering never jumps.
    #[test]
    fn slot_geometry_tiles_seamlessly_and_matches_endpoints() {
        let (start, count, h) = (2usize, 60usize, 28f32);
        let block_top = 200f32;
        for step in 0..=100 {
            let reveal = step as f32 / 100.0;
            let revealed_h = reveal * count as f32 * h;
            let block_bottom = block_top + revealed_h;
            let mut prev_bottom: Option<f32> = None;
            for s in 0..(start + count + 60) {
                let origin_y = block_top + (s as f32 - start as f32) * h;
                let (dy, clip) = slot_geometry(s, start, count, reveal, h, origin_y);
                assert!(
                    dy.abs() <= h + 1e-3,
                    "|dy| <= row height so visible_range covers it"
                );

                // Check below-row sequence advances by 1 in lockstep with drawn positions.
                if let SlotPlace::Below { below_offset, dy } =
                    slot_place(s, start, count, reveal, h)
                {
                    let drawn_top = origin_y + dy;
                    assert!(
                        (drawn_top - (block_bottom + below_offset as f32 * h)).abs() < 1e-2,
                        "below row sits at exact continuous place"
                    );
                }

                // Visible vertical interval of this slot after clipping and offset.
                let drawn_top = origin_y + dy;
                let (vtop, vbot) = match clip {
                    Some((ct, ch)) => ((drawn_top).max(ct), (drawn_top + h).min(ct + ch)),
                    None => (drawn_top, drawn_top + h),
                };
                if vbot <= vtop + 1e-4 {
                    continue;
                }
                if let Some(pb) = prev_bottom {
                    assert!(
                        (vtop - pb).abs() < 1e-2,
                        "contiguous tiling at reveal {reveal}, slot {s}: top {vtop} vs prev bottom {pb}"
                    );
                }
                prev_bottom = Some(vbot);
            }

            // Endpoints have zero draw offset anywhere (pure slot positions).
            if step == 0 || step == 100 {
                for s in 0..150 {
                    let origin_y = block_top + (s as f32 - start as f32) * h;
                    let (dy, _) = slot_geometry(s, start, count, reveal, h, origin_y);
                    assert!(dy.abs() < 1e-3, "zero offset at endpoint reveal={reveal}");
                }
            }
        }
    }

    #[test]
    fn rapid_reexpand_after_collapse_picks_up_current_reveal() {
        let _motion = Motion::on();
        let tm = TreeMotion::default();
        let t0 = Instant::now();
        let (list, rows) = expanded_tree(20);
        tm.note(
            list,
            Some(rows),
            Some(folder_path()),
            true,
            t0,
            &not_selected,
        );
        // Collapse at t0.
        let (base_list, base_rows) = collapsed_base();
        tm.note(
            base_list,
            Some(base_rows),
            Some(folder_path()),
            true,
            t0,
            &not_selected,
        );
        assert!(!tm.active_block(t0).unwrap().removed.is_empty());
        // Halfway through collapse, user expands again.
        let t1 = t0 + Duration::from_millis(60);
        let mid_reveal = tm.active_block(t1).unwrap().reveal;
        assert!(mid_reveal > 0.2 && mid_reveal < 1.);
        let (re_list, re_rows) = expanded_tree(20);
        tm.note(
            re_list,
            Some(re_rows),
            Some(folder_path()),
            true,
            t1,
            &not_selected,
        );
        let b = tm.active_block(t1).expect("re-expand starts block");
        assert!(
            (b.reveal - mid_reveal).abs() < 1e-4,
            "reveal continues from current fraction"
        );
    }

    #[test]
    fn chevron_tweens_and_respects_motion_off() {
        let tm = TreeMotion::default();
        let name = Arc::<str>::from("sub");
        let t0 = Instant::now();
        assert_eq!(tm.chevron_angle(&name, false, t0).0, 0.);
        let _motion = Motion::on();
        let (angle, live) = tm.chevron_angle(&name, true, t0);
        assert!(live && angle.abs() < 1e-6);
        let (mid, live_mid) = tm.chevron_angle(&name, true, t0 + Duration::from_millis(60));
        assert!(live_mid && mid > 0.3 && mid < std::f32::consts::FRAC_PI_2);
        let after = t0 + CHEVRON_TURN + Duration::from_millis(10);
        let (end, live_end) = tm.chevron_angle(&name, true, after);
        assert!(!live_end && (end - std::f32::consts::FRAC_PI_2).abs() < 1e-5);

        crate::motion::force_for_test(false);
        assert!(!tm.chevron_angle(&name, false, after).1);
    }
}
