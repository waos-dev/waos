//! Reactive `Entity<DeckState>` owning the Safari-style Deck's open tabs, active page, overview
//! mode, search query, and host viewport metrics.

use waft::{Context, ViewId as WaftViewId};
use waos_cap_views::{ViewId, ViewMetrics};

use crate::logic::deck::{
    DeckMode, DeckModel, DeckPage, PHONE_WINDOW_SIZE, TabEntry, tab_page_metrics,
};

/// Waft entity managing the Deck shell's navigation and embedded-tab viewport geometry.
pub struct DeckState {
    model: DeckModel,
    search_query: String,
    host_view_id: Option<WaftViewId>,
    page_metrics: ViewMetrics,
}

impl DeckState {
    pub fn new() -> Self {
        Self {
            model: DeckModel::default(),
            search_query: String::new(),
            host_view_id: None,
            page_metrics: tab_page_metrics(PHONE_WINDOW_SIZE[0], PHONE_WINDOW_SIZE[1], 2.0),
        }
    }

    pub fn model(&self) -> &DeckModel {
        &self.model
    }

    pub fn search_query(&self) -> &str {
        &self.search_query
    }

    pub fn host_view_id(&self) -> Option<WaftViewId> {
        self.host_view_id
    }

    pub fn page_metrics(&self) -> ViewMetrics {
        self.page_metrics
    }

    pub fn set_host_view(&mut self, view_id: WaftViewId, metrics: ViewMetrics) {
        self.host_view_id = Some(view_id);
        self.page_metrics = metrics;
    }

    pub fn update_page_metrics(&mut self, metrics: ViewMetrics) -> bool {
        if self.page_metrics == metrics {
            return false;
        }
        self.page_metrics = metrics;
        true
    }

    pub fn open_tab(&mut self, entry: TabEntry, cx: &mut Context<Self>) {
        self.model.open_tab(entry);
        cx.notify();
    }

    pub fn focus_tab(&mut self, view_id: ViewId, cx: &mut Context<Self>) {
        if self.model.focus_tab(view_id) {
            cx.notify();
        }
    }

    pub fn remove_tab(&mut self, view_id: ViewId, cx: &mut Context<Self>) {
        if self.model.close_tab(view_id) {
            cx.notify();
        }
    }

    pub fn select_page(&mut self, page: DeckPage, cx: &mut Context<Self>) {
        if self.model.active != page || self.model.mode != DeckMode::Page {
            self.model.select_page(page);
            cx.notify();
        }
    }

    pub fn step_strip(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.model.step_strip(delta) {
            cx.notify();
        }
    }

    pub fn open_overview(&mut self, cx: &mut Context<Self>) {
        let prev = self.model.mode;
        self.model.open_overview();
        if self.model.mode != prev {
            cx.notify();
        }
    }

    pub fn close_overview(&mut self, cx: &mut Context<Self>) {
        if self.model.mode != DeckMode::Page {
            self.model.close_overview();
            cx.notify();
        }
    }

    pub fn toggle_overview(&mut self, cx: &mut Context<Self>) {
        let prev = self.model.mode;
        self.model.toggle_overview();
        if self.model.mode != prev {
            cx.notify();
        }
    }

    pub fn set_search_query(&mut self, query: String, cx: &mut Context<Self>) {
        if self.search_query != query {
            self.search_query = query;
            cx.notify();
        }
    }
}

impl Default for DeckState {
    fn default() -> Self {
        Self::new()
    }
}
