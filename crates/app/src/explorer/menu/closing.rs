//! Submenus that closed while their menu stayed open: their last rows fade out in their own
//! popup windows over `motion::EXIT` instead of vanishing, and reopening one within that fade
//! brings its window back. Kept in its own file so the upstream menu code only holds a few
//! one-line hooks (`render.rs`, `build.rs`, `keys.rs`, `menu.rs`).

use std::sync::atomic::{AtomicU64, Ordering};

use gpui::{AnyElement, App, Context, ElementId, Pixels, SharedString, Window};

use super::{ContextMenu, LevelPopup, MenuEntry};
use crate::explorer::Explorer;

/// Numbers the closes of submenus, so each fade's timer drops only the submenus it closed.
static NEXT_CLOSING_BATCH: AtomicU64 = AtomicU64::new(1);

/// A submenu level that closed while its menu stayed open: the rows it showed and its window,
/// kept to fade out over `motion::EXIT` instead of vanishing.
pub(super) struct ClosingSubmenu {
    /// The parent path (the parent row index at each level), as [`LevelPopup::path`].
    path: Vec<usize>,
    /// The rows it showed when it closed.
    entries: Vec<MenuEntry>,
    /// Its window, kept until the fade is over.
    popup: LevelPopup,
    /// The close this submenu went with: its timer drops exactly these when the fade is over.
    batch: u64,
}

/// The fade plus a frame of slack.
fn fade_window() -> std::time::Duration {
    crate::motion::EXIT + std::time::Duration::from_millis(20)
}

/// What `menu.popups.truncate(still)` does, with the closed submenu levels kept as fading ghosts
/// when motion is on: their rows and windows are remembered and dropped after `EXIT`. With motion
/// off (or nothing to show) they close at once, as before.
pub(super) fn truncate_popups(
    menu: &mut ContextMenu,
    closing_submenus: &mut Vec<ClosingSubmenu>,
    still: usize,
    cx: &mut Context<Explorer>,
) {
    if still >= menu.popups.len() {
        return;
    }
    let removed = menu.popups.split_off(still);
    if !crate::motion::enabled() {
        return;
    }
    let batch = NEXT_CLOSING_BATCH.fetch_add(1, Ordering::Relaxed);
    let mut added = false;
    for popup in removed {
        // The rows as they were: the entries tree keeps closed submenus until the menu closes.
        let entries = menu.level_at(&popup.path).to_vec();
        if entries.is_empty() {
            continue;
        }
        closing_submenus.push(ClosingSubmenu {
            path: popup.path.clone(),
            entries,
            popup,
            batch,
        });
        added = true;
    }
    if added {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(fade_window()).await;
            let _ = this.update(cx, |this, cx| {
                if this.prune_closing_submenus(batch) {
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

impl ContextMenu {
    /// Entries at the level the parent rows `path` name, whether or not that submenu is open now.
    fn level_at(&self, path: &[usize]) -> &[MenuEntry] {
        let mut entries = self.entries.as_slice();
        for &ix in path {
            match entries.get(ix) {
                Some(MenuEntry::Submenu { children, .. }) => entries = children,
                _ => return &[],
            }
        }
        entries
    }
}

impl Explorer {
    /// Drops the closed submenus of `batch`, whose fade is over (their windows go once their
    /// content is `None`). Returns whether any went.
    fn prune_closing_submenus(&mut self, batch: u64) -> bool {
        let before = self.context_menu.closing_submenus.len();
        self.context_menu
            .closing_submenus
            .retain(|closing| closing.batch != batch);
        before != self.context_menu.closing_submenus.len()
    }

    /// Reopens the submenu at `path` while it is still fading out: its window stays and its
    /// entrance plays again. Returns whether a closing submenu was waiting.
    pub(super) fn revive_closing_submenu(&mut self, path: &[usize]) -> bool {
        let Some(ix) = self
            .context_menu
            .closing_submenus
            .iter()
            .position(|closing| closing.path == path)
        else {
            return false;
        };
        let closing = self.context_menu.closing_submenus.remove(ix);
        let Some(menu) = self.context_menu.open.as_mut() else {
            return false;
        };
        closing.popup.state.restart_entrance();
        menu.popups.push(closing.popup);
        true
    }

    /// Forgets closed submenus still fading out (the menu closed or another opened): their
    /// windows close on their next draw.
    pub(super) fn forget_closing_submenus(&mut self) {
        self.context_menu.closing_submenus.clear();
    }

    /// Starts opening a menu's first level now (after this update) instead of after the next
    /// redraw, so the menu is under the pointer at once.
    pub(super) fn start_opening_menu_popups(&mut self, cx: &mut Context<Self>) {
        self.context_menu.closing_submenus.clear();
        if let Some(menu) = self.context_menu.open.as_mut() {
            menu.opening = true;
        }
        let this = cx.weak_entity();
        App::defer(cx, move |cx| Self::open_menu_popups(&this, cx));
    }

    /// The panel of a submenu `path` that closed while its menu stayed open, fading out in its
    /// window and letting presses through; `None` when there is none.
    pub(super) fn render_closing_submenu(
        &self,
        serial: u64,
        path: &[usize],
        pinned: &[String],
        max_h: Pixels,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let open_menu = self
            .context_menu
            .open
            .as_ref()
            .filter(|menu| menu.serial == serial)?;
        let closing = self
            .context_menu
            .closing_submenus
            .iter()
            .find(|closing| closing.path == path)?;
        crate::popup::pass_mouse_through(window);
        let ghost = ghost_menu(open_menu, closing.entries.clone(), cx);
        let panel = Self::render_menu_panel(&ghost, 1, pinned, max_h, window, cx);
        let id = path
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(".");
        Some(crate::motion::leave(
            panel,
            ElementId::Name(format!("menu-{serial}-{id}-leave").into()),
            0.,
            0.,
        ))
    }
}

/// A throwaway menu with one level holding `entries`, so the upstream `render_menu_panel` draws
/// a closed submenu's last rows through the same code as a live one. Its rows are inert: the
/// window lets presses through and the fading panel is wrapped in [`crate::motion::leave`].
fn ghost_menu(
    menu: &ContextMenu,
    entries: Vec<MenuEntry>,
    cx: &mut Context<Explorer>,
) -> ContextMenu {
    let mut ghost = ContextMenu::new(
        menu.position,
        Vec::new(),
        cx.focus_handle(),
        menu.targets.clone(),
        None,
    );
    ghost.entries = vec![MenuEntry::Submenu {
        label: SharedString::default(),
        access: None,
        enabled: true,
        icon: None,
        glyph: None,
        children: entries,
        shell: false,
        lazy: None,
        key: None,
        pin: None,
    }];
    ghost.open = vec![0];
    ghost.owner = menu.owner;
    ghost.serial = menu.serial;
    ghost.group = menu.group.clone();
    ghost.cues = menu.cues;
    ghost
}
