//! Where an app's prompt shows in WaOS's own views: over each of the app's views, its windows
//! (`PromptWindows`) and its tabs of the deck alike, so its user sees it wherever they look at the
//! app, and answering it once answers it everywhere; and, for an app with no view, in a place of
//! its own of the kind apps open in now: a window of its own, which is a task on Android and a
//! scene on an iPad, or a tab of its own where apps open in the deck's tabs, as on an iPhone. So
//! Android shows the permission dialog in the app's own task, over the app. The same places are
//! where an app's file dialog shows (`state::file_dialogs`).
//!
//! The invariant: a prompt's tab of its own is open exactly while its prompt is shown, as its
//! window of its own is; it closes on the main thread once the prompt is taken away, wherever that
//! happens.

use std::rc::Rc;

use futures::StreamExt;
use futures::channel::mpsc::{self, UnboundedSender};
use futures::channel::oneshot;
use waft::ui::ViewId;
use waft::{App, Entity, WidgetRef};
use waos_engine::AppInstance;
use waos_package::ProgramId;
use waos_program_window::{PromptPlacement, PromptWindows, ShownPrompt};

use crate::logic::tab_list::TabId;
use crate::logic::window_manager::{LaunchContainer, PlacementPolicy};
use crate::state::ViewWindows;
use crate::state::deck::tabs::Tabs;

/// The placement of the apps' prompts in WaOS's own views, its windows and its deck's tabs.
pub(crate) struct AppPromptPlacement {
    windows: Rc<PromptWindows>,
    view_windows: Entity<ViewWindows>,
    /// The deck's tabs, where WaOS has a deck.
    tabs: Option<Entity<Tabs>>,
    /// Where apps open now, which says what kind of place of its own an app with no view gets.
    policy: PlacementPolicy,
    /// Where a prompt taken away says which tab of its own closes.
    taken_away: UnboundedSender<TabId>,
}

impl AppPromptPlacement {
    /// The placement over the apps' windows of `view_windows`, by `windows`, and over their tabs
    /// of `tabs`, where WaOS has a deck; an app with no view gets a place of the kind `policy` says
    /// apps open in.
    pub(crate) fn new(
        app: &mut App,
        windows: Rc<PromptWindows>,
        view_windows: Entity<ViewWindows>,
        tabs: Option<Entity<Tabs>>,
        policy: PlacementPolicy,
    ) -> AppPromptPlacement {
        let (taken_away, mut closing) = mpsc::unbounded();
        if let Some(tabs) = &tabs {
            let tabs = tabs.downgrade();
            app.spawn(async move |cx| {
                while let Some(tab) = closing.next().await {
                    let Some(tabs) = tabs.upgrade() else {
                        break;
                    };
                    cx.update(|app| tabs.update(app, |tabs, cx| tabs.prompt_taken_away(tab, cx)));
                }
            });
        }
        AppPromptPlacement {
            windows,
            view_windows,
            tabs,
            policy,
            taken_away,
        }
    }

    /// The Waft view a dialog of `program` shows over: its front window's, or else the deck's,
    /// where it shows in a tab; none where it has no view.
    pub(crate) fn screen_of(&self, app: &App, program: &AppInstance) -> Option<ViewId> {
        let window = self.view_windows.read(app).screen_of(program);
        window.or_else(|| {
            let id = program.name().parse::<ProgramId>().ok()?;
            let tabs = self.tabs.as_ref()?.read(app);
            tabs.list().tab_of(&id)?;
            Some(tabs.view()?.id())
        })
    }

    /// Shows `prompt` for the app `id`, which has no view, in a place of its own, and answers it
    /// with what resolves with the Waft view of that place once it arrives: the screen a dialog of
    /// an app with none is shown over, on a system that shows a dialog only over a screen.
    pub(crate) fn show_on_a_screen_of_its_own(
        &self,
        app: &mut App,
        id: &ProgramId,
        prompt: WidgetRef,
    ) -> (ShownPrompt, oneshot::Receiver<ViewId>) {
        let dismissed = Rc::new(|_: &mut App| {});
        match self.deck_for_a_place_of_its_own() {
            Some(tabs) => {
                let (arrival, arrived) = oneshot::channel();
                let shown = self.show_in_a_tab_of_its_own(app, tabs, id, prompt, dismissed);
                if let Some(view) = tabs.read(app).view() {
                    let _ = arrival.send(view.id());
                }
                (shown, arrived)
            }
            None => self
                .windows
                .show_on_a_screen_of_its_own(app, id, prompt, dismissed),
        }
    }

    /// Whether the app `id` shows a view, in a window or a tab.
    fn has_a_view(&self, app: &App, id: &ProgramId) -> bool {
        let in_a_window = self.view_windows.read(app).has_screen(id.as_str());
        let in_a_tab =
            (self.tabs.as_ref()).is_some_and(|tabs| tabs.read(app).list().tab_of(id).is_some());
        in_a_window || in_a_tab
    }

    /// The deck's tabs, where an app with no view has a tab of its own: where apps open in them.
    fn deck_for_a_place_of_its_own(&self) -> Option<&Entity<Tabs>> {
        (self.policy.container() == LaunchContainer::Tab)
            .then_some(self.tabs.as_ref())
            .flatten()
    }

    /// Shows `prompt` for the app `id` in a tab of its own of `tabs`, closing which is
    /// `dismissed`, the tab closed once the prompt is taken away.
    fn show_in_a_tab_of_its_own(
        &self,
        app: &mut App,
        tabs: &Entity<Tabs>,
        id: &ProgramId,
        prompt: WidgetRef,
        dismissed: Rc<dyn Fn(&mut App)>,
    ) -> ShownPrompt {
        let shown = self.windows.show_over_views(app, id, prompt);
        let tab = tabs.update(app, |tabs, cx| tabs.open_prompt(id, dismissed, cx));
        let taken_away = self.taken_away.clone();
        ShownPrompt::new(move || {
            drop(shown);
            let _ = taken_away.unbounded_send(tab);
        })
    }
}

impl PromptPlacement for AppPromptPlacement {
    /// Over each of the app's views, where it has any; else in a place of its own.
    fn show(
        &self,
        app: &mut App,
        id: &ProgramId,
        prompt: WidgetRef,
        dismissed: Rc<dyn Fn(&mut App)>,
    ) -> ShownPrompt {
        if self.has_a_view(app, id) {
            return self.windows.show_over_views(app, id, prompt);
        }
        match self.deck_for_a_place_of_its_own() {
            Some(tabs) => self.show_in_a_tab_of_its_own(app, tabs, id, prompt, dismissed),
            None => self.windows.show(app, id, prompt, dismissed),
        }
    }
}
