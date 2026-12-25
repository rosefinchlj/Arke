//! GPUI tests for list lifecycle animations (`explorer/item_motion.rs`): small watcher additions
//! and removals fade/slide and leave ghosts rather than redrawing the whole list in place.

use std::time::Duration;

use super::*;

/// Animations on for the test's lifetime.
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

/// Draws the list's frame now so the motion tracker sees the current items.
fn draw_list(cx: &mut VisualTestContext) {
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
}

fn listed_has(v: &Explorer, name: &str) -> bool {
    v.view()
        .is_some_and(|list| list.iter().any(|e| &*e.name == name))
}

/// Inserting one file drops it in while its neighbours slide; removing another fades a ghost.
#[gpui::test]
fn small_watcher_changes_animate_rows_and_leaving_ghosts(cx: &mut TestAppContext) {
    let fs = FakeFs::new();
    let dir = std::path::Path::new(r"C:\item-motion");
    fs.insert_dir(
        dir,
        vec![file("a.txt", 1), file("c.txt", 1), file("d.txt", 1)],
    );
    let (view, cx) = setup(cx, Arc::clone(&fs), Arc::default(), r"C:\item-motion");
    wait_until(cx, &view, "load", loaded(r"C:\item-motion"));

    // Snapshot with motion off, then turn motion on.
    draw_list(cx);
    let _motion = Motion::on();
    draw_list(cx);
    let deadline = Instant::now() + Duration::from_secs(20);
    while fs.watcher_count(dir) == 0 {
        assert!(Instant::now() < deadline, "watcher did not start");
        std::thread::sleep(Duration::from_millis(5));
    }

    fs.add_file(dir, "bb.txt", 1);
    fs.emit_changed(dir, &["bb.txt"]);
    wait_until(cx, &view, "bb.txt arrives", |v| listed_has(v, "bb.txt"));
    draw_list(cx);
    let (slides, arrivals, _) = view.update(cx, |v, _| v.item_motion_begun());
    assert!(arrivals >= 1, "new row drops in: {slides} {arrivals}");
    assert!(slides >= 1, "neighbours slide aside: {slides}");

    fs.remove(dir, "a.txt");
    fs.emit_changed(dir, &["a.txt"]);
    wait_until(cx, &view, "a.txt leaves", |v| !listed_has(v, "a.txt"));
    draw_list(cx);
    let (_, _, leavings) = view.update(cx, |v, _| v.item_motion_begun());
    assert!(
        leavings >= 1,
        "removed row leaves a fading ghost: {leavings}"
    );
}

/// Opens `path` with Details tree enabled, motion forced on, and initial snapshot recorded.
fn setup_details_tree_motion<'a>(
    cx: &'a mut TestAppContext,
    fs: Arc<FakeFs>,
    path: &str,
) -> (Entity<Explorer>, &'a mut VisualTestContext, Motion) {
    let (view, cx) = setup(cx, fs, Arc::default(), path);
    wait_until(cx, &view, "load", loaded(path));
    cx.update(|_, cx| {
        crate::settings::SettingsStore::global(cx)
            .update(cx, |s, cx| s.update(|st| st.details_tree = true, cx));
    });
    cx.run_until_parked();
    draw_list(cx);
    let motion = Motion::on();
    draw_list(cx);
    (view, cx, motion)
}

fn click_chevron_named(cx: &mut VisualTestContext, name: &str) {
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let selector: &'static str = Box::leak(format!("tree-chevron {name}").into_boxed_str());
    let bounds = cx.debug_bounds(selector).expect("chevron drawn");
    cx.simulate_click(bounds.center(), gpui::Modifiers::none());
    cx.run_until_parked();
}

fn assert_no_generic_motion(view: &Entity<Explorer>, cx: &mut VisualTestContext, what: &str) {
    assert_eq!(
        view.update(cx, |v, _| v.item_motion_begun()),
        (0, 0, 0),
        "{what}"
    );
}

/// Inline Details folder tree (`>`) uses block-clipping reveal/collapse for any child count and
/// never draws generic leaving ghosts or neighbour slides that overlap and flash.
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn inline_tree_big_expand_and_collapse_clip_without_generic_ghosts(cx: &mut TestAppContext) {
    let fs = FakeFs::new();
    let root_dir = std::path::Path::new(r"C:\tree-motion-it");
    fs.insert_dir(root_dir, vec![dir("big"), file("zz-last.txt", 1)]);
    let children: Vec<Entry> = (0..120)
        .map(|n| file(&format!("child{n:03}.txt"), 1))
        .collect();
    fs.insert_dir(root_dir.join("big"), children);

    let (view, cx, _motion) = setup_details_tree_motion(cx, fs, r"C:\tree-motion-it");
    // 1. Click `>`: chevron starts turning immediately, no generic ghost/slide.
    click_chevron_named(cx, "big");
    draw_list(cx);
    assert_no_generic_motion(&view, cx, "no generic motion on click");

    // 2. Async listing delivers all 120 children (well over the generic 32-item threshold).
    wait_until(cx, &view, "120 children listed", |v| {
        v.view()
            .is_some_and(|list| list.iter().any(|e| &*e.name == r"big\child119.txt"))
    });
    draw_list(cx);
    let (_, count, _, removed) = view
        .update(cx, |v, _| v.tree_frame_block_for_test())
        .expect("120-child expansion starts block reveal");
    assert_eq!((count, removed), (120, 0), "one clip block, no ghosts");
    std::thread::sleep(Duration::from_millis(230));
    draw_list(cx);
    assert!(
        view.update(cx, |v, _| v.tree_frame_block_for_test())
            .is_none()
    );

    // 3. Collapse: block starts on its first drawn frame, removed rows sit in its clip (never
    // generic ghosts), and the row below moves with the block's bottom edge, then settles.
    click_chevron_named(cx, "big");
    draw_list(cx);
    let (start, c_count, reveal, removed) = view
        .update(cx, |v, _| v.tree_frame_block_for_test())
        .expect("collapse starts block on its first drawn frame");
    assert_eq!((start, c_count, removed), (1, 120, 120));
    assert!(reveal > 0. && reveal <= 1., "initial reveal {reveal}");
    assert_no_generic_motion(&view, cx, "no generic ghosts on collapse");

    std::thread::sleep(Duration::from_millis(120));
    draw_list(cx);
    let mid = view
        .update(cx, |v, _| v.tree_frame_block_for_test())
        .expect("collapse still running mid-way");
    assert!(mid.2 < 1. && mid.2 > 0., "mid reveal {}", mid.2);
    let row_h = f32::from(view.update(cx, |v, _| v.row_height()));
    let mid_y = cx.debug_bounds("row-1").expect("zz-last drawn").origin.y;
    let big_bottom = cx.debug_bounds("row-0").expect("big drawn").bottom();
    let expected_block_bottom = f32::from(big_bottom) + mid.2 * c_count as f32 * row_h;
    assert!(
        (f32::from(mid_y) - expected_block_bottom).abs() < 3.,
        "below row flush at clip bottom: {mid_y} vs ~{expected_block_bottom}"
    );
    assert!(
        cx.debug_bounds("row-50").is_none(),
        "no live ids on removed rows"
    );

    std::thread::sleep(Duration::from_millis(200));
    draw_list(cx);
    assert!(
        view.update(cx, |v, _| v.tree_frame_block_for_test())
            .is_none()
    );
    let final_y = cx.debug_bounds("row-1").unwrap().origin.y;
    let big_bottom_final = cx.debug_bounds("row-0").unwrap().bottom();
    assert!(
        (f32::from(final_y) - f32::from(big_bottom_final)).abs() < 1.5,
        "zz-last rests directly below `big`: {final_y} vs {big_bottom_final}"
    );
    assert_no_generic_motion(&view, cx, "still zero generic ghosts after settle");
}

/// While an expand block opens, the row below the new children is already drawn (not left out
/// of `uniform_list`'s `visible_range`) and sits flush at the bottom of the growing block's clip.
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn inline_tree_expand_below_row_follows_block_bottom(cx: &mut TestAppContext) {
    let fs = FakeFs::new();
    let root_dir = std::path::Path::new(r"C:\tree-expand-geo");
    fs.insert_dir(
        root_dir,
        vec![file("a.txt", 1), dir("sub"), file("z.txt", 1)],
    );
    let children: Vec<Entry> = (0..40).map(|n| file(&format!("k{n:02}.txt"), 1)).collect();
    fs.insert_dir(root_dir.join("sub"), children);

    let (view, cx, _motion) = setup_details_tree_motion(cx, fs, r"C:\tree-expand-geo");
    click_chevron_named(cx, "sub");
    wait_until(cx, &view, "40 children listed", |v| {
        v.view()
            .is_some_and(|list| list.iter().any(|e| &*e.name == r"sub\k39.txt"))
    });
    draw_list(cx);

    let (start, count, reveal, removed) = view
        .update(cx, |v, _| v.tree_frame_block_for_test())
        .expect("expand block active on first frame after listing");
    assert!(start >= 1, "block sits below its parent row: start {start}");
    assert_eq!((count, removed), (40, 0));

    let below_sel: &'static str = Box::leak(format!("row-{}", start + count).into_boxed_str());
    let parent_sel: &'static str = Box::leak(format!("row-{}", start - 1).into_boxed_str());
    let z_bounds = cx
        .debug_bounds(below_sel)
        .expect("row below block is rendered while expand is still opening");
    let sub_bottom = cx
        .debug_bounds(parent_sel)
        .expect("parent row drawn")
        .bottom();
    let row_h = f32::from(view.update(cx, |v, _| v.row_height()));
    let expected_top = f32::from(sub_bottom) + reveal * count as f32 * row_h;
    assert!(
        (f32::from(z_bounds.origin.y) - expected_top).abs() < 3.,
        "below row flush with expand clip bottom: got {}, expected ~{expected_top}",
        f32::from(z_bounds.origin.y)
    );
    assert_no_generic_motion(&view, cx, "expand block uses no generic wrappers");
}

/// Entering a folder (double-click / Enter) unfolds its content through a growing clip curtain
/// like the inline `>` expand, without generic watcher-change ghosts; refreshing draws in place.
#[gpui::test]
#[cfg_attr(not(windows), ignore = "written with Windows paths")]
fn entering_a_folder_unfolds_content_with_a_clip_curtain(cx: &mut TestAppContext) {
    let fs = FakeFs::new();
    let root_dir = std::path::Path::new(r"C:\nav-in");
    fs.insert_dir(root_dir, vec![dir("sub"), file("a.txt", 1)]);
    let children: Vec<Entry> = (0..12).map(|n| file(&format!("f{n:02}.txt"), 1)).collect();
    fs.insert_dir(root_dir.join("sub"), children);

    let (view, cx) = setup(cx, Arc::clone(&fs), Arc::default(), r"C:\nav-in");
    wait_until(cx, &view, "load", loaded(r"C:\nav-in"));
    draw_list(cx);
    let _motion = Motion::on();
    draw_list(cx);

    // Enter on the folder row calls `open_index` -> `navigate(..., NavKind::New)`, the same path
    // as double-clicking a folder.
    cx.simulate_keystrokes("home enter");
    wait_until(cx, &view, "sub listed", |v| {
        v.current_path() == Some(std::path::Path::new(r"C:\nav-in\sub"))
            && v.view().is_some_and(|list| list.len() == 12)
    });
    draw_list(cx);

    let fade = view.update(cx, |v, _| v.nav_fade_for_test());
    assert!(
        fade.is_some_and(|f| f > 0.35 && f < 1.),
        "content is fading in: {fade:?}"
    );
    assert!(
        view.update(cx, |v, _| v.nav_offset_for_test()) > 0.,
        "content rises from below"
    );
    let curtain = view
        .update(cx, |v, _| v.nav_curtain_for_test())
        .expect("curtain active");
    assert!(
        curtain > 0. && curtain < 600.,
        "curtain unfolding: {curtain}"
    );

    // Native painted quads carry the curtain's content mask (clipping rows below the reveal
    // edge) — same single-layer clip mechanism as the `>` block animation.
    let scale = cx.update(|window, _| window.scale_factor());
    let list_h = f32::from(view.update(cx, |v, _| v.list_bounds_for_test().size.height));
    let clipped = cx
        .update(|window, _| window.painted_quads())
        .into_iter()
        .filter(|q| {
            let h = q.content_mask.bounds.size.height.0 / scale;
            h > 1. && h < list_h - 1.
        })
        .count();
    assert!(clipped > 0, "curtain clip is applied to painted rows");
    assert_no_generic_motion(&view, cx, "folder switch uses no watcher ghosts");

    std::thread::sleep(Duration::from_millis(300));
    draw_list(cx);
    assert!(
        view.update(cx, |v, _| v.nav_fade_for_test()).is_none(),
        "entrance settles cleanly"
    );
    assert_eq!(view.update(cx, |v, _| v.nav_offset_for_test()), 0.);
    assert!(view.update(cx, |v, _| v.nav_curtain_for_test()).is_none());

    // Refresh must not replay the entrance.
    view.update(cx, |v, cx| {
        v.navigate(
            std::path::PathBuf::from(r"C:\nav-in\sub"),
            arke_core::NavKind::Refresh,
            cx,
        );
    });
    wait_until(cx, &view, "refresh listed", loaded(r"C:\nav-in\sub"));
    draw_list(cx);
    assert!(
        view.update(cx, |v, _| v.nav_fade_for_test()).is_none(),
        "refresh draws in place"
    );
}
