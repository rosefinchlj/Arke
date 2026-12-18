//! Mouse gestures on empty list space: navigation only once the opt-in setting is on, while plain
//! right clicks and right-button file drags keep their existing behavior.

use std::path::{Path, PathBuf};

use arke_core::NavKind;
use arke_core::fake::FakeFs;
use gpui::{
    Entity, Modifiers, MouseButton, Pixels, Point, TestAppContext, VisualTestContext, point, px,
};

use super::{dir, file, loaded, setup_workspace, wait_until};
use crate::explorer::Explorer;
use crate::settings::SettingsStore;

fn enable(cx: &mut VisualTestContext) {
    cx.update(|_, cx| {
        SettingsStore::global(cx).update(cx, |store, _| store.settings.mouse_gestures = true);
    });
    cx.run_until_parked();
}

fn enable_anywhere(cx: &mut VisualTestContext) {
    cx.update(|_, cx| {
        SettingsStore::global(cx).update(cx, |store, _| {
            store.settings.mouse_gestures = true;
            store.settings.mouse_gestures_anywhere = true;
        });
    });
    cx.run_until_parked();
}

fn blank(view: &Entity<Explorer>, cx: &mut VisualTestContext) -> Point<Pixels> {
    let bounds = view.update(cx, |view, _| view.list_bounds_for_test());
    point(bounds.left() + px(100.), bounds.bottom() - px(24.))
}

fn at(view: &Entity<Explorer>, cx: &mut VisualTestContext) -> Option<PathBuf> {
    cx.run_until_parked();
    view.update(cx, |view, _| view.display_path().map(Path::to_path_buf))
}

fn drag(cx: &mut VisualTestContext, from: Point<Pixels>, by: Point<Pixels>) {
    cx.simulate_mouse_down(from, MouseButton::Right, Modifiers::none());
    cx.run_until_parked();
    cx.simulate_mouse_move(from + by, Some(MouseButton::Right), Modifiers::none());
    cx.run_until_parked();
    cx.simulate_mouse_up(from + by, MouseButton::Right, Modifiers::none());
    cx.run_until_parked();
}

/// A right drag through these offsets from the press, one offset per leg.
fn drag_legs(cx: &mut VisualTestContext, from: Point<Pixels>, legs: &[Point<Pixels>]) {
    cx.simulate_mouse_down(from, MouseButton::Right, Modifiers::none());
    cx.run_until_parked();
    let mut at = from;
    for leg in legs {
        at = at + *leg;
        cx.simulate_mouse_move(at, Some(MouseButton::Right), Modifiers::none());
        cx.run_until_parked();
    }
    cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
    cx.run_until_parked();
}

/// The opt-in switch: off, every blank right click opens the folder menu at once and no gesture
/// navigates. On, a click still opens the menu on release, while left and right drags go through
/// history.
#[gpui::test]
fn mouse_gestures_are_opt_in_and_navigate(cx: &mut TestAppContext) {
    let fs = FakeFs::new();
    fs.insert_many(r"C:\a", 1);
    fs.insert_many(r"C:\b", 1);
    let (ws, cx) = setup_workspace(cx, fs, r"C:\a");
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "a", loaded(r"C:\a"));
    view.update(cx, |view, cx| {
        view.navigate(PathBuf::from(r"C:\b"), NavKind::New, cx);
    });
    wait_until(cx, &view, "b", loaded(r"C:\b"));
    cx.run_until_parked();
    let blank = blank(&view, cx);

    // Off: the folder menu is still made on the press.
    cx.simulate_mouse_down(blank, MouseButton::Right, Modifiers::none());
    cx.run_until_parked();
    assert!(
        view.update(cx, |view, _| view.context_menu.open.is_some()),
        "the setting is off, so the menu opens on the press"
    );
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();

    enable(cx);
    // On: a short release is a menu, but not before release.
    cx.simulate_mouse_down(blank, MouseButton::Right, Modifiers::none());
    cx.run_until_parked();
    assert!(
        view.update(cx, |view, _| view.context_menu.open.is_none()),
        "a gesture may still start"
    );
    cx.simulate_mouse_up(blank, MouseButton::Right, Modifiers::none());
    cx.run_until_parked();
    assert!(view.update(cx, |view, _| view.context_menu.open.is_some()));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();

    // Left: back to a, once, with no menu.
    drag(cx, blank, point(px(-80.), px(0.)));
    wait_until(cx, &view, "back to a", loaded(r"C:\a"));
    assert_eq!(at(&view, cx), Some(PathBuf::from(r"C:\a")));
    assert!(view.update(cx, |view, _| view.context_menu.open.is_none()));

    // Right: forward to b.
    drag(cx, blank, point(px(80.), px(0.)));
    wait_until(cx, &view, "forward to b", loaded(r"C:\b"));
    assert_eq!(at(&view, cx), Some(PathBuf::from(r"C:\b")));
    assert!(view.update(cx, |view, _| view.context_menu.open.is_none()));

    // Too short to name a direction: no navigation, and no menu after a drag attempt.
    drag(cx, blank, point(px(20.), px(0.)));
    assert_eq!(at(&view, cx), Some(PathBuf::from(r"C:\b")));
    assert!(view.update(cx, |view, _| view.context_menu.open.is_none()));
}

/// Up opens the parent folder, selecting the one just left, through the ordinary GoUp action.
#[gpui::test]
fn up_gesture_opens_the_parent(cx: &mut TestAppContext) {
    let fs = FakeFs::new();
    fs.insert_dir(r"C:\parent\child", vec![file("inside.txt", 1)]);
    let (ws, cx) = setup_workspace(cx, fs, r"C:\parent\child");
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "child", loaded(r"C:\parent\child"));
    cx.run_until_parked();
    enable(cx);
    let blank = blank(&view, cx);

    drag(cx, blank, point(px(0.), px(-80.)));
    wait_until(cx, &view, "parent", loaded(r"C:\parent"));
    assert_eq!(
        at(&view, cx),
        Some(PathBuf::from(r"C:\parent")),
        "Up goes to the parent folder"
    );
    assert_eq!(
        view.update(cx, |view, _| super::selected_name(view)),
        Some("child".to_owned())
    );
}

/// Esc abandons a gesture, while a release outside the window completes it: a downward drag
/// leaves the window on its way, and cancelling there would make Down nearly unusable.
#[gpui::test]
fn escape_cancels_and_an_outside_release_completes(cx: &mut TestAppContext) {
    let fs = FakeFs::new();
    fs.insert_many(r"C:\a", 1);
    fs.insert_many(r"C:\b", 1);
    let (ws, cx) = setup_workspace(cx, fs, r"C:\a");
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "a", loaded(r"C:\a"));
    view.update(cx, |view, cx| {
        view.navigate(PathBuf::from(r"C:\b"), NavKind::New, cx);
    });
    wait_until(cx, &view, "b", loaded(r"C:\b"));
    cx.run_until_parked();
    enable(cx);
    let blank = blank(&view, cx);
    let left = blank + point(px(-80.), px(0.));

    cx.simulate_mouse_down(blank, MouseButton::Right, Modifiers::none());
    cx.run_until_parked();
    cx.simulate_mouse_move(left, Some(MouseButton::Right), Modifiers::none());
    cx.run_until_parked();
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    cx.simulate_mouse_up(left, MouseButton::Right, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(at(&view, cx), Some(PathBuf::from(r"C:\b")), "Esc cancels");
    assert!(view.update(cx, |view, _| view.context_menu.open.is_none()));

    // Far outside the window: the gesture the pointer already drew still runs.
    cx.simulate_mouse_down(blank, MouseButton::Right, Modifiers::none());
    cx.run_until_parked();
    cx.simulate_mouse_move(left, Some(MouseButton::Right), Modifiers::none());
    cx.run_until_parked();
    cx.simulate_mouse_up(
        point(px(-100_000.), left.y),
        MouseButton::Right,
        Modifiers::none(),
    );
    cx.run_until_parked();
    wait_until(cx, &view, "back to a", loaded(r"C:\a"));
    assert_eq!(
        at(&view, cx),
        Some(PathBuf::from(r"C:\a")),
        "a release outside completes the gesture"
    );
    assert!(view.update(cx, |view, _| view.context_menu.open.is_none()));
}

/// With gestures on, an item's right press still belongs to the file drag code: the gesture state
/// must not swallow it or start navigating.
#[gpui::test]
fn item_right_drag_is_untouched_by_mouse_gestures(cx: &mut TestAppContext) {
    let fs = FakeFs::new();
    fs.insert_dir(r"C:\mg", vec![dir("sub"), file("a.txt", 1)]);
    fs.insert_dir(r"C:\mg\sub", vec![]);
    let (ws, cx) = setup_workspace(cx, fs, r"C:\mg");
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "load", loaded(r"C:\mg"));
    cx.run_until_parked();
    enable(cx);

    let (bounds, row) = view.update(cx, |view, _| {
        (view.list_bounds_for_test(), view.row_height())
    });
    let on_item = point(bounds.left() + px(60.), bounds.top() + row * 1.5);
    cx.simulate_mouse_down(on_item, MouseButton::Right, Modifiers::none());
    cx.run_until_parked();
    cx.simulate_mouse_move(
        on_item + point(px(30.), px(4.)),
        Some(MouseButton::Right),
        Modifiers::none(),
    );
    cx.run_until_parked();
    cx.update(|_, cx| {
        assert!(cx.has_active_drag());
        assert!(cx.has_global::<crate::explorer::RightDrag>());
    });
    assert_eq!(
        at(&view, cx),
        Some(PathBuf::from(r"C:\mg")),
        "a file drag never navigates"
    );
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    cx.update(|_, cx| assert!(!cx.has_active_drag()));
}

/// Anywhere gestures replace a file's right drag, without also starting GPUI/Shell drag and drop.
#[gpui::test]
fn anywhere_item_drag_is_a_gesture_not_file_drag(cx: &mut TestAppContext) {
    let fs = FakeFs::new();
    fs.insert_dir(r"C:\a", vec![file("a.txt", 1)]);
    fs.insert_dir(r"C:\b", vec![file("b.txt", 1)]);
    let (ws, cx) = setup_workspace(cx, fs, r"C:\a");
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "a", loaded(r"C:\a"));
    view.update(cx, |view, cx| {
        view.navigate(PathBuf::from(r"C:\b"), NavKind::New, cx);
    });
    wait_until(cx, &view, "b", loaded(r"C:\b"));
    enable_anywhere(cx);

    let (bounds, row) = view.update(cx, |view, _| {
        (view.list_bounds_for_test(), view.row_height())
    });
    let on_item = point(bounds.left() + px(100.), bounds.top() + row * 0.5);
    let to = on_item + point(px(-80.), px(0.));
    cx.simulate_mouse_down(on_item, MouseButton::Right, Modifiers::none());
    cx.run_until_parked();
    assert!(view.update(cx, |view, _| view.right_press.is_none()));
    cx.simulate_mouse_move(to, Some(MouseButton::Right), Modifiers::none());
    cx.run_until_parked();
    cx.update(|_, cx| {
        assert!(!cx.has_active_drag());
        assert!(!cx.has_global::<crate::explorer::RightDrag>());
    });
    assert_eq!(
        view.update(cx, |view, _| view.gesture_debug().0),
        Some(crate::explorer::mouse_gestures::Verdict::Action(
            crate::explorer::mouse_gestures::GestureAction::Back
        ))
    );
    cx.simulate_mouse_up(to, MouseButton::Right, Modifiers::none());
    wait_until(cx, &view, "back to a", loaded(r"C:\a"));
    assert_eq!(at(&view, cx), Some(PathBuf::from(r"C:\a")));
    assert!(view.update(cx, |view, _| view.context_menu.open.is_none()));
}

/// An item click keeps its selection and opens its menu, not the background menu. Esc drops both
/// an item gesture and any Shell menu prefetched for the click.
#[gpui::test]
fn anywhere_item_click_and_escape_keep_menu_semantics(cx: &mut TestAppContext) {
    let fs = FakeFs::new();
    fs.insert_dir(r"C:\mg", vec![dir("sub"), file("a.txt", 1)]);
    fs.insert_dir(r"C:\mg\sub", vec![]);
    let (ws, cx) = setup_workspace(cx, fs, r"C:\mg");
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "load", loaded(r"C:\mg"));
    enable_anywhere(cx);
    let (bounds, row) = view.update(cx, |view, _| {
        (view.list_bounds_for_test(), view.row_height())
    });
    let on_folder = point(bounds.left() + px(60.), bounds.top() + row * 0.5);

    cx.simulate_mouse_down(on_folder, MouseButton::Right, Modifiers::none());
    cx.run_until_parked();
    assert!(view.update(cx, |view, _| view.context_menu.open.is_none()));
    assert_eq!(
        view.update(cx, |view, _| super::selected_name(view)),
        Some("sub".to_owned())
    );
    cx.simulate_mouse_up(on_folder, MouseButton::Right, Modifiers::none());
    cx.run_until_parked();
    assert!(view.update(cx, |view, _| view.context_menu.open.is_some()));
    assert_eq!(
        view.update(cx, |view, _| super::selected_name(view)),
        Some("sub".to_owned()),
        "an item click must not take the blank-space path and clear the selection"
    );
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();

    cx.simulate_mouse_down(on_folder, MouseButton::Right, Modifiers::none());
    cx.run_until_parked();
    cx.simulate_mouse_move(
        on_folder + point(px(80.), px(0.)),
        Some(MouseButton::Right),
        Modifiers::none(),
    );
    cx.run_until_parked();
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(view.update(cx, |view, _| {
        view.context_menu.open.is_none()
            && view.context_menu.early.is_none()
            && view.right_press.is_none()
    }));
    cx.simulate_mouse_up(
        on_folder + point(px(80.), px(0.)),
        MouseButton::Right,
        Modifiers::none(),
    );
    cx.run_until_parked();
    assert_eq!(at(&view, cx), Some(PathBuf::from(r"C:\mg")));
    assert!(view.update(cx, |view, _| view.context_menu.open.is_none()));
}

/// Home's left drag goes back through the workspace, as the toolbar's Back does there.
#[gpui::test]
fn home_left_drag_goes_back(cx: &mut TestAppContext) {
    let fs = FakeFs::new();
    fs.insert_many(r"C:\a", 1);
    let (ws, cx) = setup_workspace(cx, fs, r"C:\a");
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "a", loaded(r"C:\a"));
    super::open_home(cx, false);
    cx.run_until_parked();
    enable(cx);

    drag(cx, point(px(400.), px(500.)), point(px(-80.), px(0.)));
    assert_eq!(
        at(&view, cx),
        Some(PathBuf::from(r"C:\a")),
        "back to the folder"
    );
    assert!(
        ws.update(cx, |ws, _| ws.home_page_for_test().is_none()),
        "back left Home"
    );
}

/// Home's blank space starts a gesture too: the press is tracked and a drag engages it.
#[gpui::test]
fn home_blank_right_press_starts_a_gesture(cx: &mut TestAppContext) {
    let fs = FakeFs::new();
    fs.insert_many(r"C:\a", 1);
    let (ws, cx) = setup_workspace(cx, fs, r"C:\a");
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "a", loaded(r"C:\a"));
    super::open_home(cx, false);
    cx.run_until_parked();
    enable(cx);
    let home = ws
        .update(cx, |ws, _| ws.home_page_for_test())
        .expect("Home is open");

    let at = point(px(400.), px(500.));
    cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    cx.run_until_parked();
    assert!(
        home.update(cx, |home, _| home.right_gesture.is_some()),
        "a blank right press on Home starts a gesture"
    );
    cx.simulate_mouse_move(
        at + point(px(60.), px(0.)),
        Some(MouseButton::Right),
        Modifiers::none(),
    );
    cx.run_until_parked();
    assert!(
        home.update(cx, |home, _| home
            .right_gesture
            .as_ref()
            .is_some_and(|g| g.engaged)),
        "the drag engages the gesture on Home"
    );
    cx.simulate_mouse_up(
        at + point(px(60.), px(0.)),
        MouseButton::Right,
        Modifiers::none(),
    );
    cx.run_until_parked();
    assert!(
        home.update(cx, |home, _| home.right_gesture.is_none()),
        "released"
    );
}

/// Down opens the selected folder; with no selection it does nothing.
#[gpui::test]
fn down_opens_the_selected_folder(cx: &mut TestAppContext) {
    let fs = FakeFs::new();
    fs.insert_dir(r"C:\w", vec![dir("sub"), file("a.txt", 1)]);
    fs.insert_dir(r"C:\w\sub", vec![]);
    let (ws, cx) = setup_workspace(cx, fs, r"C:\w");
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "w", loaded(r"C:\w"));
    cx.run_until_parked();
    enable(cx);
    let blank = blank(&view, cx);

    // No selection: Down opens nothing.
    drag(cx, blank, point(px(0.), px(80.)));
    assert_eq!(at(&view, cx), Some(PathBuf::from(r"C:\w")));

    // A click selects the folder's row; the gesture's press must not clear that.
    let (bounds, row) = view.update(cx, |view, _| {
        (view.list_bounds_for_test(), view.row_height())
    });
    let on_item = point(bounds.left() + px(60.), bounds.top() + row * 0.5);
    cx.simulate_mouse_down(on_item, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(on_item, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(
        view.update(cx, |view, _| super::selected_name(view)),
        Some("sub".to_owned())
    );

    let to = blank + point(px(0.), px(80.));
    cx.simulate_mouse_down(blank, MouseButton::Right, Modifiers::none());
    cx.run_until_parked();
    cx.simulate_mouse_move(to, Some(MouseButton::Right), Modifiers::none());
    cx.run_until_parked();
    let (verdict, folder) = view.update(cx, |view, _| view.gesture_debug());
    assert_eq!(
        verdict,
        Some(crate::explorer::mouse_gestures::Verdict::Action(
            crate::explorer::mouse_gestures::GestureAction::Into
        )),
        "down names Into"
    );
    assert_eq!(
        folder,
        Some(PathBuf::from(r"C:\w\sub")),
        "the gesture still sees the selected folder"
    );
    cx.simulate_mouse_up(to, MouseButton::Right, Modifiers::none());
    cx.run_until_parked();
    let here = view.update(cx, |view, _| view.current_path().map(Path::to_path_buf));
    assert_eq!(
        here,
        Some(PathBuf::from(r"C:\w\sub")),
        "the release navigated into the folder"
    );
    wait_until(cx, &view, "sub", loaded(r"C:\w\sub"));
    assert_eq!(at(&view, cx), Some(PathBuf::from(r"C:\w\sub")));
}

/// Down then right closes the tab; left then up brings it back.
#[gpui::test]
fn tab_gestures_close_and_reopen(cx: &mut TestAppContext) {
    let fs = FakeFs::new();
    fs.insert_many(r"C:\a", 1);
    fs.insert_many(r"C:\b", 1);
    let (ws, cx) = setup_workspace(cx, fs, r"C:\a");
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "a", loaded(r"C:\a"));
    ws.update_in(cx, |ws, window, cx| {
        let at = ws.tab_views().count();
        ws.open_tab(PathBuf::from(r"C:\b"), at, true, window, cx);
    });
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "b", loaded(r"C:\b"));
    enable(cx);
    assert_eq!(ws.update(cx, |ws, _| ws.tab_views().count()), 2);
    let from = blank(&view, cx);

    drag_legs(cx, from, &[point(px(0.), px(80.)), point(px(80.), px(0.))]);
    assert_eq!(
        ws.update(cx, |ws, _| ws.tab_views().count()),
        1,
        "down then right closed the tab"
    );

    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "a", loaded(r"C:\a"));
    let from = blank(&view, cx);
    drag_legs(
        cx,
        from,
        &[point(px(-80.), px(0.)), point(px(0.), px(-80.))],
    );
    assert_eq!(
        ws.update(cx, |ws, _| ws.tab_views().count()),
        2,
        "left then up reopened it"
    );
}

/// The action card is centred on the list while the gesture is drawn.
#[gpui::test]
fn the_card_centres_on_the_list(cx: &mut TestAppContext) {
    let fs = FakeFs::new();
    fs.insert_many(r"C:\a", 1);
    let (ws, cx) = setup_workspace(cx, fs, r"C:\a");
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "a", loaded(r"C:\a"));
    enable(cx);
    let blank = blank(&view, cx);
    let to = blank + point(px(80.), px(0.));
    cx.simulate_mouse_down(blank, MouseButton::Right, Modifiers::none());
    cx.run_until_parked();
    cx.simulate_mouse_move(to, Some(MouseButton::Right), Modifiers::none());
    cx.run_until_parked();
    let card = cx.debug_bounds("gesture-card").expect("the card is drawn");
    let list = view.update(cx, |view, _| view.list_bounds_for_test());
    let (card, list) = (card.center(), list.center());
    assert!(
        (card.x - list.x).abs() < px(2.) && (card.y - list.y).abs() < px(2.),
        "the card is centred on the list"
    );
    cx.simulate_mouse_up(to, MouseButton::Right, Modifiers::none());
    cx.run_until_parked();
}

/// Home's card is centred on the page too, not parked past the scrolling content.
#[gpui::test]
fn home_card_centres_on_the_page(cx: &mut TestAppContext) {
    let fs = FakeFs::new();
    fs.insert_many(r"C:\a", 1);
    let (ws, cx) = setup_workspace(cx, fs, r"C:\a");
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "a", loaded(r"C:\a"));
    // The area Home covers is the one the list had.
    let content = view.update(cx, |view, _| view.list_bounds_for_test());
    super::open_home(cx, false);
    cx.run_until_parked();
    enable(cx);
    let at = point(px(400.), px(500.));
    cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    cx.run_until_parked();
    cx.simulate_mouse_move(
        at + point(px(80.), px(0.)),
        Some(MouseButton::Right),
        Modifiers::none(),
    );
    cx.run_until_parked();
    let card = cx
        .debug_bounds("gesture-card")
        .expect("the card is drawn on Home");
    let (card, content) = (card.center(), content.center());
    assert!(
        (card.x - content.x).abs() < px(4.) && (card.y - content.y).abs() < px(4.),
        "the card is centred on Home: card {card:?}, content {content:?}"
    );
    cx.simulate_mouse_up(
        at + point(px(80.), px(0.)),
        MouseButton::Right,
        Modifiers::none(),
    );
    cx.run_until_parked();
}
