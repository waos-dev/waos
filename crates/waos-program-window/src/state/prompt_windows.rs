//! WaOS's prompts placed in WaOS's own windows: over each of the app's windows, dimming it, where
//! WaOS shows the app's windows itself, the window reserved for its first request among them, found
//! by the name the app's instance runs under, its id; and, for an app with none of them, running or
//! not, in a window of its own, with the app's name, icon and identity, as its own windows have
//! them, whose closing dismisses the prompt, which Waft is
//! asked for, noted by what Waft answers, and which arrives as every view does, carrying
//! [`PROMPT_WINDOW`] as its initial data. Whoever builds the process's views puts the prompt in it
//! ([`PromptWindows::content_of`]), and over the views of the app's that are not WaOS's windows,
//! as a tab of a deck is, the app's prompt ([`PromptWindows::over_app`]). A prompt is taken away, and its window of its own closed, on
//! the main thread once its answer is dropped, wherever that happens.
//!
//! The invariant: a window of a prompt's own is open exactly while its prompt is shown, one that
//! arrives after its prompt was taken away, or that the system restored with no prompt behind it,
//! closing unseen; and the prompts notify when one comes or goes, or its window arrives, so the
//! windows and the sheets over the programs' windows rebuild then.

use std::rc::Rc;

use futures::StreamExt;
use futures::channel::mpsc::{self, UnboundedSender};
use futures::channel::oneshot;
use waft::ui::{RequestId, ViewId, ViewRef};
use waft::{
    App, Context, Entity, IntoWidget, LinuxWindowConfig, WeakEntity, WidgetRef, WidgetsBinding,
    WidgetsBindingObserver, WindowConfig,
};
use waos_engine::AppInstance;
use waos_package::ProgramId;

use crate::link::ProgramFace;
use crate::logic::window_config::windows_config_of;
use crate::prompt_placement::{PROMPT_WIDTH, PromptPlacement, ShownPrompt};
use crate::state::view_windows::ViewWindows;
use crate::ui::program_windows::OverWindow;
use crate::ui::prompt_windows::PromptOver;

/// The initial data of a prompt's window of its own, which tells it from the other views.
pub const PROMPT_WINDOW: &str = "waos-prompt";

/// How tall a prompt's window of its own is, in logical pixels. *Today:* it keeps this height
/// whatever its prompt's content, where a macOS dialog takes its content's (`prompt_dialogs`).
const PROMPT_WINDOW_HEIGHT: f64 = 320.0;

/// The placement of the prompts in WaOS's own windows.
#[derive(Debug)]
pub struct PromptWindows {
    shown: Entity<ShownPrompts>,
    /// Where an answer dropped says which prompt to take away.
    hidden: UnboundedSender<PromptId>,
}

/// Names a prompt shown.
type PromptId = u64;

/// The prompts shown, in the order shown.
pub(crate) struct ShownPrompts {
    view_windows: Entity<ViewWindows<AppInstance>>,
    /// What a prompt's window of its own shows of its app: its name, as its user knows it, its
    /// icon and its identity.
    face_of: Rc<dyn Fn(&ProgramId) -> ProgramFace>,
    prompts: Vec<Shown>,
    last_id: PromptId,
}

/// A prompt shown, for its app.
pub(crate) struct Shown {
    id: PromptId,
    pub(crate) app: ProgramId,
    pub(crate) prompt: WidgetRef,
    /// Its window of its own, where its program had no window to show it over.
    pub(crate) window: Option<OwnWindow>,
}

/// A prompt's window of its own.
pub(crate) struct OwnWindow {
    /// What Waft answered the request for the window with, which its view arrives carrying.
    asked: RequestId,
    /// The window's view, once it arrived.
    view: Option<ViewRef>,
    /// What closing the window does: dismisses the prompt.
    dismissed: Rc<dyn Fn(&mut App)>,
    /// Who waits for the window's view, until it arrives.
    arrival: Option<oneshot::Sender<ViewId>>,
}

impl PromptWindows {
    /// The placement, over the apps' windows of `view_windows`, its windows of their own showing
    /// the app as `face_of` says.
    pub fn new(
        app: &mut App,
        view_windows: Entity<ViewWindows<AppInstance>>,
        face_of: Rc<dyn Fn(&ProgramId) -> ProgramFace>,
    ) -> PromptWindows {
        let shown = app.new_entity(|_| ShownPrompts {
            view_windows,
            face_of,
            prompts: Vec::new(),
            last_id: 0,
        });
        let arrivals = Rc::new(WindowArrivals {
            shown: shown.downgrade(),
        });
        WidgetsBinding::instance(app).add_observer(app, arrivals);
        let (hidden, mut taken_away) = mpsc::unbounded();
        let shown_prompts = shown.downgrade();
        app.spawn(async move |cx| {
            while let Some(id) = taken_away.next().await {
                let Some(shown) = shown_prompts.upgrade() else {
                    break;
                };
                cx.update(|app| shown.update(app, |shown, cx| shown.hide(id, cx)));
            }
        });
        PromptWindows { shown, hidden }
    }

    /// Shows `prompt` for the app `id`, as [`PromptPlacement::show`] does, and answers it with
    /// what resolves with the Waft view of the window of its own it is shown in, once that
    /// arrives: the screen a dialog of an app with none of its own is shown over, on a system that
    /// shows a dialog only over a screen. It resolves with nothing where the app has a screen
    /// after all, or Waft makes no window.
    pub fn show_on_a_screen_of_its_own(
        &self,
        app: &mut App,
        id: &ProgramId,
        prompt: WidgetRef,
        dismissed: Rc<dyn Fn(&mut App)>,
    ) -> (ShownPrompt, oneshot::Receiver<ViewId>) {
        let (arrival, arrived) = oneshot::channel();
        let shown_id = self.shown.update(app, |shown, cx| {
            shown.show_with(id, prompt, dismissed, Some(arrival), cx)
        });
        let hidden = self.hidden.clone();
        let shown = ShownPrompt::new(move || {
            let _ = hidden.unbounded_send(shown_id);
        });
        (shown, arrived)
    }

    /// Shows `prompt` for the app `id` over each of the app's views, as [`PromptPlacement::show`]
    /// does, but in no window of its own where the app has none of WaOS's windows: for an app
    /// whose views are elsewhere, as in a deck's tabs, or whose place of its own is.
    pub fn show_over_views(&self, app: &mut App, id: &ProgramId, prompt: WidgetRef) -> ShownPrompt {
        let shown_id = self
            .shown
            .update(app, |shown, cx| shown.add(id, prompt, None, cx));
        let hidden = self.hidden.clone();
        ShownPrompt::new(move || {
            let _ = hidden.unbounded_send(shown_id);
        })
    }

    /// What `ProgramWindows` puts over each of an app's windows: its prompt shown, if any, found
    /// by the name its instance runs under.
    pub fn over_window(&self) -> OverWindow<AppInstance> {
        let shown = self.shown.clone();
        Rc::new(move |_app, program| over_app_named(&shown, program.name()))
    }

    /// What goes over a view of the app `id` that is not one of WaOS's windows, as a tab of a
    /// deck: its prompt shown, if any, as over its windows.
    pub fn over_app(&self, id: &ProgramId) -> WidgetRef {
        over_app_named(&self.shown, id.as_str())
    }

    /// What goes in the window of `view`, where it is a prompt's window of its own: the prompt;
    /// none for any other view.
    pub fn content_of(&self, app: &App, view: &ViewRef) -> Option<WidgetRef> {
        let shown = self.shown.read(app);
        let prompt = shown.shown_in(view.id())?;
        Some(prompt.prompt.clone())
    }

    /// The user asked to close the window of `view`: where it is a prompt's window of its own, the
    /// prompt is dismissed. Answers whether it was.
    pub fn close_requested(&self, app: &mut App, view: ViewId) -> bool {
        let dismissed = self
            .shown
            .read(app)
            .shown_in(view)
            .and_then(|shown| shown.window.as_ref())
            .map(|window| Rc::clone(&window.dismissed));
        if let Some(dismissed) = &dismissed {
            dismissed(app);
        }
        dismissed.is_some()
    }
}

/// The prompt shown for the app running as `name`, as it goes over the app's views.
fn over_app_named(shown: &Entity<ShownPrompts>, name: &str) -> WidgetRef {
    PromptOver {
        shown: shown.clone(),
        app: name.to_owned(),
    }
    .into_widget()
}

impl PromptPlacement for PromptWindows {
    /// Over the app's windows where WaOS shows some; in a window of its own where it shows none.
    fn show(
        &self,
        app: &mut App,
        id: &ProgramId,
        prompt: WidgetRef,
        dismissed: Rc<dyn Fn(&mut App)>,
    ) -> ShownPrompt {
        let shown_id = self
            .shown
            .update(app, |shown, cx| shown.show(id, prompt, dismissed, cx));
        let hidden = self.hidden.clone();
        ShownPrompt::new(move || {
            let _ = hidden.unbounded_send(shown_id);
        })
    }
}

impl ShownPrompts {
    /// Each prompt shown, in the order shown.
    pub(crate) fn prompts(&self) -> &[Shown] {
        &self.prompts
    }

    /// The prompt shown in the window of `view`, its own.
    fn shown_in(&self, view: ViewId) -> Option<&Shown> {
        self.prompts.iter().find(|shown| {
            let own = shown
                .window
                .as_ref()
                .and_then(|window| window.view.as_ref());
            own.is_some_and(|own| own.id() == view)
        })
    }

    fn show(
        &mut self,
        app: &ProgramId,
        prompt: WidgetRef,
        dismissed: Rc<dyn Fn(&mut App)>,
        cx: &mut Context<ShownPrompts>,
    ) -> PromptId {
        self.show_with(app, prompt, dismissed, None, cx)
    }

    /// Shows `prompt` as `show` does, `arrival` hearing the view of its window of its own once it
    /// arrives, where it has one.
    fn show_with(
        &mut self,
        app: &ProgramId,
        prompt: WidgetRef,
        dismissed: Rc<dyn Fn(&mut App)>,
        arrival: Option<oneshot::Sender<ViewId>>,
        cx: &mut Context<ShownPrompts>,
    ) -> PromptId {
        let window = if self.view_windows.read(cx).has_screen(app.as_str()) {
            None
        } else {
            self.open_window(app, dismissed, arrival, cx)
        };
        self.add(app, prompt, window, cx)
    }

    /// Adds `prompt` for the app `app`, in `window`, its own, where it has one.
    fn add(
        &mut self,
        app: &ProgramId,
        prompt: WidgetRef,
        window: Option<OwnWindow>,
        cx: &mut Context<ShownPrompts>,
    ) -> PromptId {
        self.last_id += 1;
        self.prompts.push(Shown {
            id: self.last_id,
            app: app.clone(),
            prompt,
            window,
        });
        cx.notify();
        self.last_id
    }

    /// Asks for a window of a prompt's own, for the app `app`; closing it is `dismissed`. None
    /// where Waft makes no window, the prompt then shown nowhere until it is answered elsewhere.
    fn open_window(
        &self,
        app: &ProgramId,
        dismissed: Rc<dyn Fn(&mut App)>,
        arrival: Option<oneshot::Sender<ViewId>>,
        cx: &mut Context<ShownPrompts>,
    ) -> Option<OwnWindow> {
        let face = (self.face_of)(app);
        let identity = face.identity.as_ref();
        let config = WindowConfig {
            title: face.name.clone(),
            size: [PROMPT_WIDTH, PROMPT_WINDOW_HEIGHT],
            resizable: false,
            icon: face.icon.clone(),
            windows: windows_config_of(identity),
            linux: LinuxWindowConfig {
                app_id: identity.map(|identity| identity.app_id.clone()),
                activation_token: None,
            },
            ..WindowConfig::default()
        };
        match cx
            .platform()
            .request_view(config, Some(PROMPT_WINDOW.to_owned()))
        {
            Ok(asked) => Some(OwnWindow {
                asked,
                view: None,
                dismissed,
                arrival,
            }),
            Err(error) => {
                tracing::warn!(%error, "a prompt's window of its own was refused");
                None
            }
        }
    }

    /// Waft added `view`: a prompt's window of its own shows its prompt from now on; one whose
    /// prompt was taken away, or that answers no request of this process, closes unseen.
    fn view_added(&mut self, view: &ViewRef, cx: &mut Context<ShownPrompts>) {
        if view.initial_data().as_deref() != Some(PROMPT_WINDOW) {
            return;
        }
        let asked = view.request_id();
        let own = self
            .prompts
            .iter_mut()
            .filter_map(|shown| shown.window.as_mut())
            .find(|window| Some(window.asked) == asked);
        match own {
            Some(own) => {
                own.view = Some(Rc::clone(view));
                if let Some(arrival) = own.arrival.take() {
                    // Whoever waited may have stopped waiting.
                    let _ = arrival.send(view.id());
                }
                cx.notify();
            }
            None => close_window_of(view),
        }
    }

    /// Waft removed `view`: where it was a prompt's window of its own, the prompt stays shown with
    /// no window until it is answered elsewhere.
    fn view_removed(&mut self, view: ViewId, cx: &mut Context<ShownPrompts>) {
        let own = self
            .prompts
            .iter_mut()
            .filter_map(|shown| shown.window.as_mut())
            .find(|window| window.view.as_ref().is_some_and(|own| own.id() == view));
        if let Some(own) = own {
            own.view = None;
            cx.notify();
        }
    }

    /// Takes the prompt `id` away, closing its window of its own, or leaving one still coming to
    /// close as it arrives.
    fn hide(&mut self, id: PromptId, cx: &mut Context<ShownPrompts>) {
        let Some(index) = self.prompts.iter().position(|shown| shown.id == id) else {
            return;
        };
        let hidden = self.prompts.remove(index);
        if let Some(view) = hidden.window.and_then(|window| window.view) {
            close_window_of(&view);
        }
        cx.notify();
    }
}

/// Closes the window `view` is in, where it is in one.
fn close_window_of(view: &ViewRef) {
    if let Some(window) = view.window() {
        window.close();
    }
}

/// What Waft reports of the views added and removed, passed on to the prompts.
struct WindowArrivals {
    shown: WeakEntity<ShownPrompts>,
}

impl WidgetsBindingObserver for WindowArrivals {
    fn did_add_view(&self, app: &mut App, view: &ViewRef) {
        if let Some(shown) = self.shown.upgrade() {
            shown.update(app, |shown, cx| shown.view_added(view, cx));
        }
    }

    fn did_remove_view(&self, app: &mut App, view: ViewId) {
        if let Some(shown) = self.shown.upgrade() {
            shown.update(app, |shown, cx| shown.view_removed(view, cx));
        }
    }
}
