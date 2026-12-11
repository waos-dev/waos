//! Pure tab-list state machine, page geometry, and search filtering for the Safari-style Deck.

use waft::ViewId as WaftViewId;
use waos_cap_views::{Insets, ViewMetrics};

use crate::logic::launcher::AppRowModel;

/// Default logical dimensions for the `--phone` preview window on desktop (iPhone 15/16 logical).
pub const PHONE_WINDOW_SIZE: [f64; 2] = [393.0, 852.0];

/// Height of the Safari-style bottom pill bar in logical pixels.
pub const DECK_BAR_HEIGHT: f64 = 64.0;

/// Minimum logical tab page dimension so guests never receive a 0×0 surface.
const MIN_PAGE_DIM: f64 = 1.0;

/// One open guest view tab hosted inside the Deck.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabEntry {
    pub view_id: WaftViewId,
    pub app_id: String,
    pub title: String,
}

impl TabEntry {
    pub fn display_title(&self) -> &str {
        if self.title.trim().is_empty() {
            &self.app_id
        } else {
            &self.title
        }
    }
}

/// Which page sits at the front of the Deck's horizontal strip.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DeckPage {
    #[default]
    Home,
    Tab(WaftViewId),
}

/// Whether the Deck is showing the active page full-bleed or the Safari card overview grid.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DeckMode {
    #[default]
    Page,
    Overview,
}

/// Pure, immutable-friendly model of the Deck's tabs, active page, and overview mode.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeckModel {
    pub tabs: Vec<TabEntry>,
    pub active: DeckPage,
    pub mode: DeckMode,
}

impl DeckModel {
    /// Opens `entry` (or focuses it if already present) and exits overview mode.
    pub fn open_tab(&mut self, entry: TabEntry) {
        let id = entry.view_id;
        if let Some(existing) = self.tabs.iter_mut().find(|t| t.view_id == id) {
            if !entry.title.is_empty() {
                existing.title = entry.title;
            }
        } else {
            self.tabs.push(entry);
        }
        self.active = DeckPage::Tab(id);
        self.mode = DeckMode::Page;
    }

    /// Updates a tab's title if present; returns `true` if changed.
    pub fn set_title(&mut self, view_id: WaftViewId, title: String) -> bool {
        let Some(tab) = self.tabs.iter_mut().find(|t| t.view_id == view_id) else {
            return false;
        };
        if tab.title == title {
            return false;
        }
        tab.title = title;
        true
    }

    /// Removes `view_id` from the tab list, moving selection to an adjacent tab or `Home`.
    pub fn close_tab(&mut self, view_id: WaftViewId) -> bool {
        let Some(idx) = self.tabs.iter().position(|t| t.view_id == view_id) else {
            return false;
        };
        self.tabs.remove(idx);
        if self.active == DeckPage::Tab(view_id) {
            self.active = self
                .tabs
                .get(idx)
                .or_else(|| idx.checked_sub(1).and_then(|prev| self.tabs.get(prev)))
                .map(|t| DeckPage::Tab(t.view_id))
                .unwrap_or(DeckPage::Home);
        }
        if self.tabs.is_empty() && self.mode == DeckMode::Overview {
            self.mode = DeckMode::Page;
            self.active = DeckPage::Home;
        }
        true
    }

    /// Selects `page` and returns to `DeckMode::Page`.
    pub fn select_page(&mut self, page: DeckPage) {
        match page {
            DeckPage::Home => {
                self.active = DeckPage::Home;
                self.mode = DeckMode::Page;
            }
            DeckPage::Tab(id) if self.tabs.iter().any(|t| t.view_id == id) => {
                self.active = DeckPage::Tab(id);
                self.mode = DeckMode::Page;
            }
            DeckPage::Tab(_) => {}
        }
    }

    pub fn focus_tab(&mut self, view_id: WaftViewId) -> bool {
        if self.tabs.iter().any(|t| t.view_id == view_id) {
            self.active = DeckPage::Tab(view_id);
            self.mode = DeckMode::Page;
            true
        } else {
            false
        }
    }

    pub fn open_overview(&mut self) {
        if !self.tabs.is_empty() {
            self.mode = DeckMode::Overview;
        }
    }

    pub fn close_overview(&mut self) {
        self.mode = DeckMode::Page;
    }

    pub fn toggle_overview(&mut self) {
        match self.mode {
            DeckMode::Page => self.open_overview(),
            DeckMode::Overview => self.close_overview(),
        }
    }

    /// Index along the strip `[Home, tabs[0], tabs[1], ...]`.
    pub fn active_strip_index(&self) -> usize {
        match self.active {
            DeckPage::Home => 0,
            DeckPage::Tab(id) => self
                .tabs
                .iter()
                .position(|t| t.view_id == id)
                .map(|i| i + 1)
                .unwrap_or(0),
        }
    }

    /// Total pages along the horizontal strip (`Home` + open tabs).
    pub fn strip_len(&self) -> usize {
        1 + self.tabs.len()
    }

    /// Moves `delta` steps along `[Home, tabs[0], ...]` (used by horizontal pill swipes).
    /// Returns `true` if the active page changed.
    pub fn step_strip(&mut self, delta: isize) -> bool {
        let current = self.active_strip_index() as isize;
        let max = self.tabs.len() as isize;
        let next = (current + delta).clamp(0, max) as usize;
        let next_page = if next == 0 {
            DeckPage::Home
        } else {
            DeckPage::Tab(self.tabs[next - 1].view_id)
        };
        if next_page == self.active {
            return false;
        }
        self.active = next_page;
        self.mode = DeckMode::Page;
        true
    }

    /// Returns the active tab entry if a tab is currently selected.
    pub fn active_tab(&self) -> Option<&TabEntry> {
        let DeckPage::Tab(id) = self.active else {
            return None;
        };
        self.tabs.iter().find(|t| t.view_id == id)
    }
}

/// Computes the exact logical viewport `(width, height)` for a guest tab page above the bottom bar.
pub fn tab_page_logical_size(deck_width: f64, deck_height: f64) -> (f64, f64) {
    let w = deck_width.max(MIN_PAGE_DIM);
    let h = (deck_height - DECK_BAR_HEIGHT).max(MIN_PAGE_DIM);
    (w, h)
}

/// Converts a Deck window's logical size and DPI scale into physical `ViewMetrics` for embedded
/// guest tabs.
pub fn tab_page_metrics(deck_width: f64, deck_height: f64, scale: f64) -> ViewMetrics {
    let scale = scale.max(1.0);
    let (logical_w, logical_h) = tab_page_logical_size(deck_width, deck_height);
    ViewMetrics {
        width: (logical_w * scale).round().max(1.0) as u32,
        height: (logical_h * scale).round().max(1.0) as u32,
        scale,
        padding: Insets::default(),
        view_insets: Insets::default(),
    }
}

/// Filters app rows by case-insensitive substring match on name, id, or source path.
pub fn filter_apps<'a>(apps: &'a [AppRowModel], query: &str) -> Vec<&'a AppRowModel> {
    let needle = query.trim().to_ascii_lowercase();
    if needle.is_empty() {
        return apps.iter().collect();
    }
    apps.iter()
        .filter(|app| {
            app.name.to_ascii_lowercase().contains(&needle)
                || app.id.to_ascii_lowercase().contains(&needle)
                || app.source_label.to_ascii_lowercase().contains(&needle)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab(id: u64, app: &str) -> TabEntry {
        TabEntry {
            view_id: WaftViewId(id),
            app_id: app.to_owned(),
            title: app.to_owned(),
        }
    }

    #[test]
    fn open_swipe_overview_and_close_tabs() {
        let mut deck = DeckModel::default();
        assert_eq!(deck.active, DeckPage::Home);
        assert_eq!(deck.active_strip_index(), 0);

        deck.open_tab(tab(10, "zed"));
        deck.open_tab(tab(11, "hummingbird"));
        assert_eq!(deck.active, DeckPage::Tab(WaftViewId(11)));
        assert_eq!(deck.active_strip_index(), 2);

        // Swipe left toward previous tab and Home.
        assert!(deck.step_strip(-1));
        assert_eq!(deck.active, DeckPage::Tab(WaftViewId(10)));
        assert!(deck.step_strip(-1));
        assert_eq!(deck.active, DeckPage::Home);
        assert!(!deck.step_strip(-1));

        // Overview opens when tabs exist and exits back to Home when last tab closes.
        deck.open_overview();
        assert_eq!(deck.mode, DeckMode::Overview);
        assert!(deck.close_tab(WaftViewId(10)));
        assert_eq!(deck.mode, DeckMode::Overview);
        assert!(deck.close_tab(WaftViewId(11)));
        assert_eq!(deck.mode, DeckMode::Page);
        assert_eq!(deck.active, DeckPage::Home);
    }

    #[test]
    fn tab_page_metrics_reserves_bottom_bar_height() {
        let metrics = tab_page_metrics(393.0, 852.0, 2.0);
        assert_eq!(metrics.width, 786);
        assert_eq!(metrics.height, ((852.0 - DECK_BAR_HEIGHT) * 2.0) as u32);
        assert_eq!(metrics.scale, 2.0);
    }
}
