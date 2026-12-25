//! GPUI test for the menu row wash (`explorer/menu/highlight.rs`): hovering a row paints its wash
//! over the rows' shared starting point instead of nothing or a jump.

use std::time::Duration;

use gpui::{AnyWindowHandle, Modifiers, Pixels};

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

/// The flood of the menu row background painted under `row` at the moment (0 when none):
/// the least alpha above zero of quads whose bounds are the row's.
fn row_wash_alpha(popup_cx: &mut VisualTestContext, row: gpui::Bounds<Pixels>) -> Option<f32> {
    let scale = popup_cx.update(|window, _| window.scale_factor());
    let target = row.scale(scale);
    let near = |a: f32, b: f32| (a - b).abs() <= 1.5;
    popup_cx
        .update(|window, _| window.painted_quads())
        .into_iter()
        .filter(|q| {
            near(q.bounds.origin.x.0, target.origin.x.0)
                && near(q.bounds.origin.y.0, target.origin.y.0)
                && near(q.bounds.size.width.0, target.size.width.0)
                && near(q.bounds.size.height.0, target.size.height.0)
        })
        .map(|q| q.background.as_solid().map_or(0., |color| color.a))
        .filter(|a| *a > 0.)
        .fold(None, |least: Option<f32>, a| {
            Some(least.map_or(a, |l| l.min(a)))
        })
}

/// Hovering a menu row paints its wash, in part way through the fade and at the hover strength
/// once the fade is over (not nothing, and not all at once).
#[gpui::test]
fn hovering_a_menu_row_fades_its_wash_in(cx: &mut TestAppContext) {
    let _motion = Motion::on();
    let fs = FakeFs::new();
    fs.insert_dir(r"C:\h", vec![file("a.txt", 1)]);
    let (view, cx) = setup(cx, fs, Arc::default(), r"C:\h");
    wait_until(cx, &view, "load", loaded(r"C:\h"));
    right_click(&view, cx, None);

    let popup = cx
        .update(|_, cx| crate::popup::open_popups(cx).into_iter().next())
        .expect("a popup window");
    let popup: AnyWindowHandle = popup.into();
    let mut popup_cx = VisualTestContext::from_window(popup, &cx.cx);
    popup_cx.update(|window, _| window.refresh());
    popup_cx.run_until_parked();

    let row = view
        .update(&mut popup_cx, |v, _| {
            v.context_menu
                .open
                .as_ref()
                .and_then(|m| m.row_drawn_for_test(0, 0))
        })
        .expect("the first row is drawn");
    assert_eq!(
        row_wash_alpha(&mut popup_cx, row),
        None,
        "no wash before the pointer is on the row"
    );

    popup_cx.simulate_mouse_move(row.center(), None, Modifiers::none());
    std::thread::sleep(Duration::from_millis(50));
    popup_cx.update(|window, cx| {
        window.simulate_next_frame(cx);
    });
    popup_cx.update(|window, _| window.refresh());
    popup_cx.run_until_parked();
    let partway = row_wash_alpha(&mut popup_cx, row).expect("wash is painted part way in");
    assert!(
        partway > 0. && partway < crate::theme::signal_wash().a,
        "part way in: {partway} of {}",
        crate::theme::signal_wash().a
    );

    std::thread::sleep(Duration::from_millis(150));
    popup_cx.update(|window, cx| {
        window.simulate_next_frame(cx);
    });
    popup_cx.update(|window, _| window.refresh());
    popup_cx.run_until_parked();
    let done = row_wash_alpha(&mut popup_cx, row).expect("wash stays painted");
    assert!(
        (done - crate::theme::signal_wash().a).abs() < 0.002,
        "at the hover wash: {done} vs {}",
        crate::theme::signal_wash().a
    );
}
