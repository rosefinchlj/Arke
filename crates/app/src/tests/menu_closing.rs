//! GPUI tests for closed submenus fading out in their own popup windows while the menu stays
//! open (`explorer/menu/closing.rs`), and for reopening one bringing its window back.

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

/// Past the exit fade (and the ghost's frame of slack).
fn after_exit(cx: &mut VisualTestContext) {
    cx.executor()
        .advance_clock(crate::motion::EXIT + Duration::from_millis(60));
    cx.run_until_parked();
}

/// The popup windows open now (menu levels and submenus fading out).
fn popup_count(cx: &mut VisualTestContext) -> usize {
    cx.update(|_, cx| crate::popup::open_popups(cx).len())
}

/// How many menu levels and submenus are open (0 when no menu is).
#[expect(
    clippy::redundant_closure_for_method_calls,
    reason = "ContextMenu lives in a private explorer submodule, so `depth` can't be named by path"
)]
fn menu_depth(view: &Entity<Explorer>, cx: &mut VisualTestContext) -> usize {
    view.update(cx, |v, _| {
        v.context_menu.open.as_ref().map_or(0, |m| m.depth())
    })
}

/// A submenu closed while its menu stays open fades out in its own window for `EXIT` instead
/// of vanishing; reopening it during the fade brings the same window back, not a second one.
#[gpui::test]
fn a_closed_submenu_fades_out_and_reopening_reuses_its_window(cx: &mut TestAppContext) {
    let _motion = Motion::on();
    let fs = FakeFs::new();
    fs.insert_dir(r"C:\s", vec![file("a.txt", 1)]);
    let (view, cx) = setup(cx, fs, Arc::default(), r"C:\s");
    wait_until(cx, &view, "load", loaded(r"C:\s"));

    right_click(&view, cx, None);
    super::popup_menus::highlight_row(cx, &t!("menu.view"));
    cx.simulate_keystrokes("right");
    cx.run_until_parked();
    assert_eq!(menu_depth(&view, cx), 1, "the submenu is open");
    assert_eq!(popup_count(cx), 2, "root and submenu windows");

    // Left closes the submenu: the menu stays, its window fades out.
    cx.simulate_keystrokes("left");
    cx.run_until_parked();
    assert_eq!(menu_depth(&view, cx), 0);
    assert_eq!(
        popup_count(cx),
        2,
        "the closed submenu's window still fades"
    );

    // Right again during the fade: its window comes back instead of a third one opening.
    cx.simulate_keystrokes("right");
    cx.run_until_parked();
    assert_eq!(menu_depth(&view, cx), 1);
    assert_eq!(popup_count(cx), 2, "no second window for the same submenu");

    // Closed for good, it fades out and its window goes after EXIT.
    cx.simulate_keystrokes("left");
    cx.run_until_parked();
    assert_eq!(menu_depth(&view, cx), 0);
    assert_eq!(popup_count(cx), 2, "fading");
    after_exit(cx);
    assert_eq!(popup_count(cx), 1, "gone after the fade");
}
