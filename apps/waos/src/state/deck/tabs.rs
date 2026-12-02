//! The deck's tabs, on the main thread: the list of them (`logic::tab_list`, which has the rules of
//! what a tab is, their order, the current one and the overview), how far each program's tab got,
//! and what each program is told of its view (`logic::tab_stages`). A program the user opens from
//! the deck, where programs open in tabs, gets its tab at once, the home's where the home is open,
//! as a phone shell shows an app it opens: the tab shows the program starting, its screen measured
//! as a tab's page in the deck's view (`TabView`, `logic::tab_page`) and waiting for the program's
//! first view, however long that takes; it says why where WaOS could not open the program, and how
//! it ended where it ends before its first view. A program's first view the shell puts in the deck
//! without such a tab (`logic::window_manager`), as `waos launch` runs one, gets its tab then. Once
//! the program ends on its own the tab keeps its view, which holds its last picture, and says how
//! it ended, until the user closes it. Each view the program asks for after its first is a tab of
//! its own, beside its others; each tab is a window: closing one takes its view away, and closing
//! a program's last tab stops the program without asking, as a phone's switcher ends an app. A
//! program opened again has the deck head to its tab. A prompt of an app with no view is a tab of
//! its own while it is shown, as a window of its own is on a desktop: closing it dismisses the
//! prompt.
//!
//! The tabs know nothing of how the deck moves: whoever moves it says where it heads
//! (`show_page`, `set_overview_open`, `go_home`) and that it got there (`arrived`).
//!
//! The invariant, a program's presence: its view is on screen exactly while its page is in sight,
//! which is while the deck heads to its page or rests on it, and, for the page the deck last
//! rested on, until the deck arrives somewhere else, another page or the overview; it is focused
//! exactly while the deck rests on its page and the deck's view has the input focus. So nothing
//! changes while a finger drags the deck, a release that heads elsewhere puts the page headed to
//! on screen at once and takes the focus from the page left, and the arrival takes the page left
//! off screen and gives the page arrived at the focus. In the overview, at rest, no view is on
//! screen. A view holds the keyboard, its canvas having the input focus, only while the deck
//! rests on its page. A running tab's view measures the page at every change of the deck's view, and a tab
//! ended or closed tells its program nothing again.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use waft::ui::{ViewFocusEvent, ViewFocusState, ViewRef};
use waft::{
    App, Context, Entity, FrameCallback, SchedulerBinding, WeakEntity, WidgetsBinding,
    WidgetsBindingObserver,
};
use waos::WaOSHandle;
use waos_engine::bindings::wasdk::platform::views::ViewError;
use waos_engine::{
    AppInstance, ExitStatus, PlacedView, Presence, ProgramView, ViewPlacement, ViewRequest,
};
use waos_package::ProgramId;
use waos_program_window::{ShownView, activate_application};

use super::tab_view::TabView;
use crate::logic::tab_list::{TabId, TabKind, TabList};
use crate::logic::tab_page::page_metrics;
use crate::logic::tab_stages::TabStages;
use crate::logic::window_manager::{LaunchContainer, PlacementPolicy};
use waos_thread_bound::{ThreadBound, ThreadBoundCalls};

use waos_program_window::{AppEntity, serve_on_main_thread};

/// What dismisses a prompt shown in a tab of its own, as closing the tab does.
type Dismissal = Rc<dyn Fn(&mut App)>;

pub(crate) struct Tabs {
    list: TabList,
    /// How far the program of each program's tab got.
    stages: TabStages<Entity<ShownView>>,
    /// The Waft view the deck is in, once the platform has given it.
    view: Option<ViewRef>,
    /// Whether the deck's view has the input focus, as Waft last said; so until it says.
    focused: bool,
    /// The view each running tab shows, which closing the tab takes away from its program.
    views: HashMap<TabId, ProgramView>,
    /// The screen of each tab whose program has not asked for its first view yet, which that
    /// request takes.
    screens: HashMap<TabId, (TabView, PlacedView)>,
    /// Where the apps the user opens show, which says whether a program opened gets a tab.
    policy: PlacementPolicy,
    /// The programs whose tab the user closed while WaOS opened them, stopped once it answers.
    unwanted: HashSet<ProgramId>,
    /// What closing each prompt's tab of its own does: dismisses the prompt.
    prompts: HashMap<TabId, Dismissal>,
    /// What runs, which a tab closed stops.
    waos: WaOSHandle,
}

/// One tab, as the deck shows it.
pub(crate) struct Tab<'a> {
    pub(crate) id: TabId,
    pub(crate) content: TabContent<'a>,
}

/// What a tab holds.
pub(crate) enum TabContent<'a> {
    /// The home: the library's programs, to open one from.
    Home,
    /// A program, and how far it got.
    Program {
        id: &'a ProgramId,
        stage: &'a TabStage,
    },
    /// The prompt of a program with no view to show it over.
    Prompt { id: &'a ProgramId },
}

/// How far a program's tab got, its view shown in the deck.
pub(crate) type TabStage = crate::logic::tab_stages::TabStage<Entity<ShownView>>;

impl Tabs {
    /// The home alone, closing a tab's program in `waos`, opening a tab at once for a program
    /// opened where `policy` says apps open in tabs, following what Waft reports of the
    /// deck's view from now on, and answering each request posted through `requests` with a tab.
    pub(crate) fn listen(
        app: &mut App,
        waos: WaOSHandle,
        policy: PlacementPolicy,
        requests: ThreadBoundCalls<AppEntity<Tabs>>,
    ) -> Entity<Tabs> {
        let tabs = app.new_entity(|_| Tabs {
            list: TabList::new(),
            stages: TabStages::default(),
            view: None,
            focused: true,
            views: HashMap::new(),
            screens: HashMap::new(),
            policy,
            unwanted: HashSet::new(),
            prompts: HashMap::new(),
            waos,
        });
        let reports = Rc::new(DeckViewReports {
            tabs: tabs.downgrade(),
        });
        WidgetsBinding::instance(app).add_observer(app, reports);
        serve_on_main_thread(app, requests, AppEntity::new(app, tabs.clone()));
        tabs
    }

    /// `program` asked for a view: its first takes the screen of the tab it was opened in, where
    /// it has one; any other is a tab of its own, which the deck heads to, the home's for a first
    /// view where the home is open, each later one beside the program's others; the request fails
    /// where the program is not an app's, or the deck can show none.
    fn view_requested(
        &mut self,
        program: AppInstance,
        request: ViewRequest,
        cx: &mut Context<Tabs>,
    ) {
        let waiting = (program.name().parse::<ProgramId>().ok())
            .and_then(|id| self.list.tab_of(&id))
            .and_then(|tab| Some((tab, self.screens.remove(&tab)?)));
        if let Some((tab, (tab_view, placed))) = waiting {
            let view = program.add_view(request.id, placed);
            tracing::info!(program = program.name(), ?tab, "its first view, in its tab");
            self.show(tab, tab_view, program, view, cx);
            return;
        }
        let opened = (program.name().parse::<ProgramId>())
            .map_err(|_| "it is not an app WaOS installed")
            .map(|id| match self.list.tab_of(&id) {
                Some(_) => self.list.open_another_view(&id),
                None => Some(self.list.open_program(&id).tab()),
            })
            .and_then(|tab| tab.ok_or("the program has no tab to open another beside"))
            .and_then(|tab| match self.tab_view(tab, cx) {
                Ok(tab_view) => Ok((tab, tab_view)),
                Err(why) => {
                    self.did_not_show(tab, cx);
                    Err(why)
                }
            });
        let (tab, (tab_view, placed)) = match opened {
            Ok(opened) => opened,
            Err(why) => {
                tracing::warn!(program = program.name(), why, "no tab for its view");
                program.view_request_failed(request.id, ViewError::Failed(why.to_owned()));
                return;
            }
        };
        let view = program.add_view(request.id, placed);
        tracing::info!(
            program = program.name(),
            ?tab,
            "a view, in a tab of its own"
        );
        self.show(tab, tab_view, program, view, cx);
    }

    /// The user opened the program `id`, from the deck's home or a shortcut: where it has a tab,
    /// the deck heads to it; where programs open in tabs and it does not run, it gets one now,
    /// which the deck heads to, showing it starting, its screen waiting for its first view. Why
    /// not, where the deck has no view yet or the system no compositor; WaOS opens it all the
    /// same, and its first view gets its tab then.
    pub(crate) fn program_opened(&mut self, id: &ProgramId, cx: &mut Context<Tabs>) {
        // Opened again, it is wanted again, whatever tab of it was closed as it opened.
        self.unwanted.remove(id);
        if let Some(tab) = self.list.tab_of(id) {
            self.show_page(tab, cx);
            return;
        }
        let runs = (self.waos.apps().ok()).is_some_and(|apps| apps.instance(id).is_some());
        if runs || self.policy.container() != LaunchContainer::Tab {
            return;
        }
        let tab = self.list.open_program(id).tab();
        match self.tab_view(tab, cx) {
            Ok(screen) => {
                self.stages.opening(tab);
                self.screens.insert(tab, screen);
                tracing::info!(%id, ?tab, "a tab for it, as it opens");
            }
            Err(why) => {
                tracing::warn!(%id, why, "no tab for it yet");
                self.list.program_did_not_start(tab);
            }
        }
        self.changed(cx);
    }

    /// WaOS answered the open of the program `id`, as `answer` says: a tab opened for it waits
    /// for its first view, and says how it ended where it ends before it; or says why it could not
    /// be opened. A program whose tab was closed meanwhile is stopped.
    pub(crate) fn open_answered(
        &mut self,
        id: &ProgramId,
        answer: Result<(), Arc<anyhow::Error>>,
        cx: &mut Context<Tabs>,
    ) {
        if self.unwanted.remove(id) {
            if answer.is_ok() {
                tracing::info!(%id, "its tab was closed as it opened: stopped");
                self.stop(id, cx);
            }
            return;
        }
        let starting = (self.list.tab_of(id))
            .filter(|tab| matches!(self.stages.get(*tab), Some(TabStage::Starting)));
        let Some(tab) = starting else {
            return;
        };
        if answer.is_err() {
            self.screens.remove(&tab);
        } else if let Some(program) = (self.waos.apps().ok()).and_then(|apps| apps.instance(id)) {
            end_while_waiting(cx, tab, &program);
        }
        self.stages.open_answered(tab, answer);
        cx.notify();
    }

    /// Brings the deck's window forward, and WaOS with it, as Android brings WaOS's own task
    /// forward while a window of WaOS's is in sight; nothing before the platform gives the deck
    /// its view, nor where the deck's view is in no window the app manages, as an iPhone's screen.
    pub(crate) fn bring_forward(&self, app: &App) {
        if let Some(window) = self.view.as_ref().and_then(|view| view.window()) {
            window.activate();
            activate_application(app);
        }
    }

    /// The deck is shown in `view`, which its tabs' pages are measured in.
    pub(crate) fn shown_in(&mut self, view: ViewRef) {
        self.view = Some(view);
    }

    /// Whether the platform has given the deck its view.
    pub(crate) fn is_shown(&self) -> bool {
        self.view.is_some()
    }

    /// The Waft view the deck is in, once the platform has given it.
    pub(crate) fn view(&self) -> Option<&ViewRef> {
        self.view.as_ref()
    }

    /// The prompt of the program `id`, which has no view, is shown: in a tab of its own, which
    /// the deck heads to, closing which is `dismissed`. Answers the tab.
    pub(crate) fn open_prompt(
        &mut self,
        id: &ProgramId,
        dismissed: Dismissal,
        cx: &mut Context<Tabs>,
    ) -> TabId {
        let tab = self.list.open_prompt(id);
        self.prompts.insert(tab, dismissed);
        tracing::info!(%id, ?tab, "its prompt, in a tab of its own");
        self.changed(cx);
        tab
    }

    /// The prompt of `tab`, its own, was taken away: the tab closes.
    pub(crate) fn prompt_taken_away(&mut self, tab: TabId, cx: &mut Context<Tabs>) {
        if self.prompts.remove(&tab).is_some() {
            self.list.close(tab);
            self.changed(cx);
        }
    }

    /// Each tab, in order.
    pub(crate) fn tabs(&self) -> impl Iterator<Item = Tab<'_>> {
        self.list.tabs().iter().map(|listed| Tab {
            id: listed.id,
            content: match &listed.kind {
                TabKind::Home => TabContent::Home,
                TabKind::Program(id) => TabContent::Program {
                    id,
                    stage: self
                        .stages
                        .get(listed.id)
                        .expect("a program's tab has a stage"),
                },
                TabKind::Prompt(id) => TabContent::Prompt { id },
            },
        })
    }

    /// The tab the deck is on, or heads to.
    pub(crate) fn current_tab(&self) -> Tab<'_> {
        let current = self.list.current();
        self.tabs()
            .find(|tab| tab.id == current)
            .expect("the current tab is open")
    }

    /// The list: the tabs' order, the current one, the overview, and what is in sight.
    pub(crate) fn list(&self) -> &TabList {
        &self.list
    }

    /// The screen of `tab`, measured as a page of the deck's view, with the view as the engine is
    /// handed it; why not, where the deck has no view yet or the system no compositor to make the
    /// tab's canvas on.
    fn tab_view(
        &self,
        tab: TabId,
        cx: &mut Context<Tabs>,
    ) -> Result<(TabView, PlacedView), &'static str> {
        let view = self
            .view
            .as_ref()
            .ok_or("WaOS has no screen to show the program on yet")?;
        let compositor = cx
            .platform()
            .compositor()
            .ok_or("this system shows no composition layers, which a program's view is")?;
        let metrics = page_metrics(&view.metrics());
        let bars = view.host().system_bars().is_some();
        Ok(TabView::make(
            &*compositor,
            &metrics,
            self.presence(tab),
            bars,
        ))
    }

    /// `tab` shows `view` of `program` on `tab_view`, its screen, from now on.
    fn show(
        &mut self,
        tab: TabId,
        tab_view: TabView,
        program: AppInstance,
        view: ProgramView,
        cx: &mut Context<Tabs>,
    ) {
        let Some(waft_view) = self.view.clone() else {
            tracing::warn!(
                ?tab,
                "the deck lost its view as the program asked: the tab goes"
            );
            self.stop_program_of(&program, cx);
            self.did_not_show(tab, cx);
            return;
        };
        self.views.insert(tab, view.clone());
        let shown = tab_view.show(
            cx,
            view,
            Rc::clone(&waft_view),
            page_metrics(&waft_view.metrics()),
            self.presence(tab),
        );
        tracing::info!(?tab, "the program shows in its tab");
        end_when_ended(cx, tab, &program, shown.downgrade());
        shown.update(cx, |shown, cx| shown.set_holds_keyboard(false, cx));
        self.stages.shown(tab, shown);
        self.restand_after_the_next_frame(cx);
        cx.notify();
    }

    /// Once the next frame has shown what changed, every running tab's program hears how its view
    /// stands. A view's canvas takes the keyboard only once it is in the frame, so a tab that
    /// just came to show its program gives it the keyboard then.
    fn restand_after_the_next_frame(&self, cx: &mut Context<Tabs>) {
        let tabs = cx.weak_entity();
        SchedulerBinding::add_post_frame_callback(
            cx,
            FrameCallback::new(move |app, _| {
                if let Some(tabs) = tabs.upgrade() {
                    tabs.update(app, |tabs, cx| tabs.restand(cx));
                }
            }),
            None,
        );
    }

    /// The deck heads to the page of `tab`.
    pub(crate) fn show_page(&mut self, tab: TabId, cx: &mut Context<Tabs>) {
        self.list.show_page(tab);
        self.changed(cx);
    }

    /// The deck heads to its overview, or back to the page of the current tab.
    pub(crate) fn set_overview_open(&mut self, open: bool, cx: &mut Context<Tabs>) {
        self.list.set_overview_open(open);
        self.changed(cx);
    }

    /// The deck heads to the home's page, the home made at the end where none is open; answers
    /// its tab.
    pub(crate) fn go_home(&mut self, cx: &mut Context<Tabs>) -> TabId {
        let home = self.list.go_home();
        self.changed(cx);
        home
    }

    /// The deck rests where it was heading.
    pub(crate) fn arrived(&mut self, cx: &mut Context<Tabs>) {
        if !self.list.has_arrived() {
            self.list.arrived();
            self.changed(cx);
        }
    }

    /// Closes `tab`, as a window closes: its program's view goes, and its program, where this was
    /// its last tab, is stopped without asking; a prompt's tab of its own dismisses its prompt; the
    /// home alone stays.
    pub(crate) fn close(&mut self, tab: TabId, cx: &mut Context<Tabs>) {
        match self.list.close(tab) {
            Some(TabKind::Program(id)) => self.program_tab_closed(tab, id, cx),
            Some(TabKind::Prompt(_)) => {
                if let Some(dismissed) = self.prompts.remove(&tab) {
                    dismissed(cx);
                }
                self.changed(cx);
            }
            Some(TabKind::Home) | None => self.changed(cx),
        }
    }

    /// `tab`, of the program `id`, was closed: its view goes, and its program, where this was its
    /// last tab, is stopped without asking.
    fn program_tab_closed(&mut self, tab: TabId, id: ProgramId, cx: &mut Context<Tabs>) {
        let stage = self.stages.remove(tab);
        let view = self.views.remove(&tab);
        self.screens.remove(&tab);
        if let Some(TabStage::Running(shown)) = &stage {
            shown.read(cx).gone();
        }
        if let Some(TabStage::Starting) = stage {
            self.unwanted.insert(id.clone());
        }
        if let Some(TabStage::Running(_) | TabStage::Waiting) = stage {
            let last = self.list.tab_of(&id).is_none();
            let waos = self.waos.clone();
            cx.spawn(async move |_cx| {
                let Ok(apps) = waos.apps() else {
                    return;
                };
                let Some(program) = apps.instance(&id) else {
                    return;
                };
                match view {
                    Some(view) if !last => {
                        tracing::info!(%id, "one of its tabs was closed: its view goes");
                        program.remove_view(view.id());
                    }
                    _ => {
                        tracing::info!(%id, "its last tab was closed: stopped");
                        apps.stop(&id).await;
                    }
                }
            });
        }
        self.changed(cx);
    }

    /// Stops the program `id`, without waiting for it to end.
    fn stop(&self, id: &ProgramId, cx: &mut Context<Tabs>) {
        let (waos, id) = (self.waos.clone(), id.clone());
        cx.spawn(async move |_cx| {
            if let Ok(apps) = waos.apps() {
                apps.stop(&id).await;
            }
        });
    }

    /// Stops `program`, the instance of the program it runs as, without waiting for it to end.
    fn stop_program_of(&self, program: &AppInstance, cx: &mut Context<Tabs>) {
        if let Ok(id) = program.name().parse::<ProgramId>() {
            self.stop(&id, cx);
        }
    }

    /// Closes every tab of the program `id`, which stops it.
    pub(crate) fn close_program(&mut self, id: &ProgramId, cx: &mut Context<Tabs>) {
        while let Some(tab) = self.list.tab_of(id) {
            self.close(tab, cx);
        }
    }

    /// The view of `tab` could not be shown: the tab is the home again, or goes, as the tab list
    /// says.
    fn did_not_show(&mut self, tab: TabId, cx: &mut Context<Tabs>) {
        self.stages.remove(tab);
        self.screens.remove(&tab);
        self.list.program_did_not_start(tab);
        self.changed(cx);
    }

    /// The program of `tab`, showing `shown`, or before its first view where it is none, ended
    /// on its own, `end` saying how.
    fn ended(&mut self, tab: TabId, shown: Option<&Entity<ShownView>>, end: ExitStatus, app: &App) {
        if let (Some(TabStage::Running(running)), Some(shown)) = (self.stages.get(tab), shown)
            && running == shown
        {
            shown.read(app).gone();
        }
        tracing::info!(?tab, ?end, "the program in a tab ended");
        self.screens.remove(&tab);
        self.stages.ended(tab, shown, end);
    }

    /// How the view of `tab`'s program stands now: the module's invariant.
    fn presence(&self, tab: TabId) -> Presence {
        Presence {
            on_screen: self.list.in_sight(tab),
            occluded: false,
            focused: self.focused && self.list.rests_on(tab),
        }
    }

    /// The list changed: every running program hears how its view stands now, and whoever shows
    /// the tabs hears of the change.
    fn changed(&mut self, cx: &mut Context<Tabs>) {
        self.restand(cx);
        cx.notify();
    }

    /// Every running tab's program hears how its view stands now, and its view holds the
    /// keyboard only while the deck rests on its page.
    fn restand(&self, app: &mut App) {
        for (tab, stage) in self.stages.iter() {
            if let TabStage::Running(shown) = stage {
                let presence = self.presence(tab);
                let rested_on = self.list.rests_on(tab);
                shown.update(app, |shown, cx| {
                    shown.set_presence(presence);
                    shown.set_holds_keyboard(rested_on, cx);
                });
            }
        }
    }

    /// The deck's view changed its metrics: every running tab's page is measured again.
    fn metrics_changed(&mut self, cx: &mut Context<Tabs>) {
        let Some(view) = &self.view else {
            return;
        };
        let metrics = page_metrics(&view.metrics());
        for (_, stage) in self.stages.iter() {
            if let TabStage::Running(shown) = stage {
                shown.update(cx, |shown, _| shown.set_metrics(metrics));
            }
        }
    }

    /// Waft says a view gained or lost the input focus: the deck's, the page it rests on hears it.
    fn view_focus_changed(&mut self, event: ViewFocusEvent, cx: &mut Context<Tabs>) {
        let Some(view) = &self.view else {
            return;
        };
        if view.id() != event.view_id {
            return;
        }
        self.focused = event.state == ViewFocusState::Focused;
        self.restand(cx);
    }
}

/// The deck's tabs, as the engine reaches them from any thread: each view an app asks for in a
/// tab is posted to the main thread, where the deck opens a tab for it; refused where WaOS is
/// quitting.
#[derive(Clone)]
pub(crate) struct DeckTabs(ThreadBound<AppEntity<Tabs>>);

impl DeckTabs {
    /// The deck's tabs, and the requests for them, which [`Tabs::listen`] takes on the main
    /// thread; where no deck takes them, every request is refused.
    pub(crate) fn new() -> (DeckTabs, ThreadBoundCalls<AppEntity<Tabs>>) {
        let (tabs, requests) = ThreadBound::new();
        (DeckTabs(tabs), requests)
    }
}

impl ViewPlacement for DeckTabs {
    fn view_requested(&self, program: &AppInstance, request: ViewRequest) -> Result<(), ViewError> {
        let name = program.name().to_owned();
        let program = program.clone();
        let posted = self.0.post(move |tabs| {
            tabs.update(|tabs, cx| tabs.view_requested(program, request, cx));
        });
        posted.map_err(|_| ViewError::Unsupported)?;
        tracing::info!(program = name, "a tab was asked for");
        Ok(())
    }
}

/// Marks `tab` ended once `program` ends on its own, while the tab shows `shown`.
fn end_when_ended(
    cx: &mut Context<Tabs>,
    tab: TabId,
    program: &AppInstance,
    shown: WeakEntity<ShownView>,
) {
    let ended = program.wait();
    let tabs = cx.weak_entity();
    cx.spawn(async move |cx| {
        let end = ended.await;
        cx.update(|app| {
            let (Some(tabs), Some(shown)) = (tabs.upgrade(), shown.upgrade()) else {
                return;
            };
            tabs.update(app, |tabs, cx| {
                tabs.ended(tab, Some(&shown), end, cx);
                cx.notify();
            });
        });
    });
}

/// Marks `tab` ended, with no picture, once `program` ends on its own while the tab waits for its
/// first view.
fn end_while_waiting(cx: &mut Context<Tabs>, tab: TabId, program: &AppInstance) {
    let ended = program.wait();
    let tabs = cx.weak_entity();
    cx.spawn(async move |cx| {
        let end = ended.await;
        cx.update(|app| {
            if let Some(tabs) = tabs.upgrade() {
                tabs.update(app, |tabs, cx| {
                    tabs.ended(tab, None, end, cx);
                    cx.notify();
                });
            }
        });
    });
}

/// What Waft reports of the views, passed on to the tabs.
struct DeckViewReports {
    tabs: WeakEntity<Tabs>,
}

impl DeckViewReports {
    fn update(&self, app: &mut App, f: impl FnOnce(&mut Tabs, &mut Context<Tabs>)) {
        if let Some(tabs) = self.tabs.upgrade() {
            tabs.update(app, f);
        }
    }
}

impl WidgetsBindingObserver for DeckViewReports {
    fn did_change_metrics(&self, app: &mut App) {
        self.update(app, Tabs::metrics_changed);
    }

    fn did_change_view_focus(&self, app: &mut App, event: ViewFocusEvent) {
        self.update(app, |tabs, cx| tabs.view_focus_changed(event, cx));
    }
}
