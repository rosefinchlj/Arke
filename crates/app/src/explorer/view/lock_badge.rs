//! The mark of a DLP-encrypted file ([`arke_core::dlp`]): a solid gold padlock with an
//! outline in the theme's ink. The padlock is one filled shape with no thin lines to lose
//! when small, and the outline is whatever color the text is, so the lock stands off its
//! gold in either theme. In a list row it follows the file's name ([`after_name`]), where it
//! hides nothing; over a tile's large icon it takes the bottom-right corner ([`over_icon`]),
//! where File Explorer shows encryption overlays.

use arke_core::Entry;
use arke_core::thumbs::link_overlay_side;
use gpui::{div, prelude::*, px, svg, AnyElement, Pixels};

use crate::{assets::Icon, theme};

/// How much of the icon it sits on the lock takes in the Icons view.
const SHARE: f32 = 0.45;

/// The lock after the name of an encrypted file; `None` for any other item.
pub(crate) fn after_name(entry: &Entry) -> Option<AnyElement> {
    entry.is_dlp().then(|| {
        div()
            .debug_selector(|| "dlp-lock-badge".to_owned())
            .flex_none()
            .ml(theme::s_6())
            .flex()
            .items_center()
            .child(lock(theme::icon()))
            .into_any_element()
    })
}

/// `visual`, a tile's icon or thumbnail `side` pixels wide, with the lock over its
/// bottom-right corner. For the Icons view, whose icons are large; list rows show the lock
/// after the name instead.
pub(super) fn over_icon(visual: AnyElement, side: Pixels) -> AnyElement {
    let size = px(link_overlay_side(f32::from(side)) * SHARE).max(theme::scaled_px(16.));
    div()
        .relative()
        .flex_none()
        .child(visual)
        .child(
            div()
                .debug_selector(|| "dlp-lock-badge".to_owned())
                .absolute()
                .right(px(-1.))
                .bottom(px(-1.))
                .size(size)
                .child(lock(size)),
        )
        .into_any_element()
}

/// The padlock in a `size` square: a gold shape inside its outline in the ink. Both are
/// drawn at the same size in the same place, so the outline is one unit wide all around
/// (a shrunken copy of the shape would leave it narrower near the middle).
fn lock(size: Pixels) -> AnyElement {
    let layer = |icon: Icon, color: gpui::Rgba| {
        svg()
            .absolute()
            .top_0()
            .left_0()
            .size(size)
            .path(icon.path())
            .text_color(color)
    };
    div()
        .relative()
        .flex_none()
        .size(size)
        .child(layer(Icon::LockBadgeOutline, theme::text()))
        .child(layer(Icon::LockBadge, theme::uac_gold()))
        .into_any_element()
}
