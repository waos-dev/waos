//! WaOS's prompts on macOS, each in a dialog window of its own in the app's window process and
//! drawn by WaOS: for each prompt WaOS makes a composition layer, places it in a layer context of
//! its own, and asks the app's window process, by the app's id, for a dialog showing that context
//! (`logic::macos_shell`); once the dialog reports its size and scale, WaOS asks Waft's view
//! embedder for a view drawing into the layer (`ViewEmbedder::add_view`), its initial data naming
//! the prompt ([`dialog_data`]), and the dialog holds the view's handle, which removes the view as
//! the dialog goes; the view arrives as every view does, and WaOS's one builder builds the prompt's
//! widget in it from that data ([`ShownDialogs::content_of`], `ui::every_window`), and WaOS hands
//! it what the dialog reports: its metrics and whether it is in sight, through the handle from the
//! moment it is asked for (`EmbeddedView::set_metrics`, the layer placed again at them, and
//! `set_in_sight`), its pointers (`send_pointer_reports`, each device under a number of WaOS's own,
//! `logic::forwarded_pointers`), its keys (the framework's own entry,
//! `KeyEventManager::handle_key_data`, as Waft's shell hands it its host's keys, so they go where
//! the framework's focus is) and its focus (`send_view_focus_event`). The view's cursor and focus
//! requests go to the dialog ([`DialogHost`]); it takes no text. It lays out at the dialog's width
//! and at its content's height between the dialog's bounds; the size it laid out at, which it says
//! as it draws a frame of it, it takes as its size from then on, and the dialog's window is asked
//! to take it (`PromptCall::ResizeDueToAutoResize`), as Chromium resizes a widget in auto-resize
//! mode. An app whose window process does not run has it launched for the prompt, with no window
//! and in the background, whether or not an instance of the app runs, and its dialog is shown there
//! once it said hello; a prompt whose window process never comes is put away unanswered, as one
//! whose dialog went.
//!
//! The invariant a later editor will break: a prompt's layer, context and view are kept from the
//! moment it is shown until its answer is dropped, when the view is removed with its handle, the
//! dialog hidden and the context let go, once; a prompt whose answer is dropped while its window
//! process comes is never shown there; the focus a dialog reports before its view arrives is
//! kept, and given to the view as it arrives.

use std::rc::Rc;
use std::sync::Arc;

use futures::StreamExt;
use futures::channel::mpsc::{self, UnboundedReceiver, UnboundedSender};
use waft::ui::{
    CompositionLayer, Compositor, EmbeddedView, KeyData, PointerReport, RequestId,
    SystemMouseCursorKind, TextInputHost, ViewConstraints, ViewError, ViewFocusDirection,
    ViewFocusEvent, ViewFocusState, ViewHost, ViewId, ViewMetrics, ViewRef,
};
use waft::{
    App, Context, Entity, Size, WeakEntity, WidgetRef, WidgetsBinding, WidgetsBindingObserver,
};
use waft_services::KeyEventManager;
use waos_package::ProgramId;
use waos_program_window::{PROMPT_WIDTH, PromptPlacement, ShownPrompt};
use waos_window_messages::{HostedLayers, PromptCall, PromptId, PromptReport};

use crate::logic::forwarded_pointers::ForwardedDevices;
use crate::logic::macos_shell::{CanvasPlace, DialogReport, WindowProcesses};
use crate::os::LayerContext;
use crate::state::macos_shell::place_in_context;

/// What the initial data of a prompt's view starts with, the prompt's id following.
const DIALOG_DATA: &str = "waos-prompt-dialog:";

/// The fewest logical points tall a prompt's dialog is: macOS's own shortest alert, a title over
/// two buttons, as `NSAlert` lays one out (176 points).
const DIALOG_MIN_HEIGHT: f64 = 176.0;

/// The most logical points tall a prompt's dialog is, its content scrolling past it: as tall as
/// fits, with the menu bar and the Dock, on the shortest screen a Mac has had for years (800
/// points), as macOS keeps an alert on its screen.
const DIALOG_MAX_HEIGHT: f64 = 600.0;

/// The placement of the apps' prompts on macOS.
pub(crate) struct PromptDialogs {
    /// What each prompt's layer is made on.
    compositor: Arc<dyn Compositor>,
    shown: Entity<ShownDialogs>,
    /// Where an answer dropped says which dialog to take away.
    hidden: UnboundedSender<PromptId>,
}

/// The prompts shown in dialogs, in the order shown.
pub(crate) struct ShownDialogs {
    /// Where each prompt's dialog is shown, by its app's id.
    window_processes: Arc<WindowProcesses>,
    dialogs: Vec<Dialog>,
    last_prompt: PromptId,
    /// Where each prompt's view says the size it laid out at, on its way to the main thread.
    view_sizes: UnboundedSender<ViewSize>,
}

/// The size a prompt's view laid out at within its constraints, its content's, in physical
/// pixels, as it said it (`ViewHost::view_size_changed`).
struct ViewSize {
    prompt: PromptId,
    size: Size,
}

/// A prompt shown in a dialog of its app's window process, or to be once that is there.
struct Dialog {
    prompt: PromptId,
    app: ProgramId,
    content: WidgetRef,
    dismissed: Rc<dyn Fn(&mut App)>,
    layer: Arc<dyn CompositionLayer>,
    context: LayerContext,
    /// The view the prompt is drawn in, as WaOS holds it, asked for once the dialog said its size:
    /// dropped with the dialog, it removes the view.
    embedded: Option<EmbeddedView>,
    /// The view, once it arrived, which its pointers and its focus name.
    view: Option<ViewRef>,
    /// What the dialog reported last: its metrics, which the view is asked for at, and whether it
    /// is in sight, which the view is told as it is asked for.
    metrics: Option<ViewMetrics>,
    /// The size the view laid out at within the dialog's width and heights, its content's, in
    /// physical pixels, as it last said; none before it said one, and since the dialog's scale
    /// changed.
    content_size: Option<Size>,
    in_sight: bool,
    /// The dialog's focus, which the view is given as it arrives.
    focus: Option<ViewFocusEvent>,
    devices: ForwardedDevices,
}

/// What is left to do once a dialog's report is taken, outside the dialogs.
enum Afterwards {
    Nothing,
    /// Hand the key to the framework.
    Key(KeyData),
    /// The prompt was put away unanswered.
    Dismiss(Rc<dyn Fn(&mut App)>),
}

impl PromptDialogs {
    /// The placement, over the apps' window processes `window_processes` reach, each prompt's
    /// layer made on `compositor`, whose dialogs' reports arrive on `reports`.
    pub(crate) fn new(
        app: &mut App,
        window_processes: Arc<WindowProcesses>,
        compositor: Arc<dyn Compositor>,
        reports: UnboundedReceiver<DialogReport>,
    ) -> PromptDialogs {
        let (view_sizes, sized) = mpsc::unbounded();
        let shown = app.new_entity(|_| ShownDialogs {
            window_processes,
            dialogs: Vec::new(),
            last_prompt: 0,
            view_sizes,
        });
        take_reports(app, &shown, reports);
        take_view_sizes(app, &shown, sized);
        let arrivals = Rc::new(DialogViews {
            shown: shown.downgrade(),
        });
        WidgetsBinding::instance(app).add_observer(app, arrivals);
        let (hidden, taken_away) = mpsc::unbounded();
        take_away_when_dropped(app, &shown, taken_away);
        PromptDialogs {
            compositor,
            shown,
            hidden,
        }
    }

    /// The prompts shown in dialogs, which their views' content is built from.
    pub(crate) fn shown(&self) -> Entity<ShownDialogs> {
        self.shown.clone()
    }
}

/// The initial data of the view `prompt` is drawn in, which names it.
pub(crate) fn dialog_data(prompt: PromptId) -> String {
    format!("{DIALOG_DATA}{prompt}")
}

/// The prompt `view` is drawn in, by its initial data; none for any other view.
fn prompt_of(view: &ViewRef) -> Option<PromptId> {
    view.initial_data()?.strip_prefix(DIALOG_DATA)?.parse().ok()
}

impl PromptPlacement for PromptDialogs {
    /// In a dialog of the app's window process, launched for the prompt where it does not run.
    fn show(
        &self,
        app: &mut App,
        id: &ProgramId,
        prompt: WidgetRef,
        dismissed: Rc<dyn Fn(&mut App)>,
    ) -> ShownPrompt {
        let compositor = Arc::clone(&self.compositor);
        let shown = self.shown.update(app, |shown, cx| {
            shown.show(id.clone(), &*compositor, prompt, dismissed, cx)
        });
        let hidden = self.hidden.clone();
        ShownPrompt::new(move || {
            let _ = hidden.unbounded_send(shown);
        })
    }
}

impl ShownDialogs {
    /// What goes in `view`, where it is a prompt's: the prompt's widget; none for any other view.
    pub(crate) fn content_of(&self, view: &ViewRef) -> Option<WidgetRef> {
        let prompt = prompt_of(view)?;
        let dialog = self.dialogs.iter().find(|dialog| dialog.prompt == prompt)?;
        dialog
            .view
            .as_ref()
            .is_some_and(|own| own.id() == view.id())
            .then(|| dialog.content.clone())
    }

    /// Shows `content`, a prompt for the app `app`, in a dialog of the app's window process, its
    /// layer made by `compositor`; answers the prompt's id.
    fn show(
        &mut self,
        app: ProgramId,
        compositor: &dyn Compositor,
        content: WidgetRef,
        dismissed: Rc<dyn Fn(&mut App)>,
        cx: &mut Context<ShownDialogs>,
    ) -> PromptId {
        self.last_prompt += 1;
        let prompt = self.last_prompt;
        let context = LayerContext::new();
        let layers = HostedLayers {
            context_id: context.id(),
        };
        tracing::info!(
            %app,
            prompt,
            context = layers.context_id,
            "a prompt is shown in a dialog of the app's window process"
        );
        self.window_processes
            .show_prompt(&app, prompt, [PROMPT_WIDTH, DIALOG_MIN_HEIGHT], layers);
        self.dialogs.push(Dialog {
            prompt,
            app,
            content,
            dismissed,
            layer: compositor.make_layer(false),
            context,
            embedded: None,
            view: None,
            metrics: None,
            content_size: None,
            in_sight: true,
            focus: None,
            devices: ForwardedDevices::default(),
        });
        cx.notify();
        prompt
    }

    /// The answer to `prompt` was dropped: its view is removed with the dialog's handle, its
    /// dialog hidden and its context let go; one still waiting for its window process is never
    /// shown there.
    fn hide(&mut self, prompt: PromptId, cx: &mut Context<ShownDialogs>) {
        let Some(index) = self.index_of(prompt) else {
            return;
        };
        let dialog = self.dialogs.remove(index);
        self.window_processes.hide_prompt(&dialog.app, prompt);
        cx.notify();
    }

    /// Takes what the dialog of `prompt` reported; answers what is left to do.
    fn reported(
        &mut self,
        prompt: PromptId,
        report: PromptReport,
        cx: &mut Context<ShownDialogs>,
    ) -> Afterwards {
        let Some(index) = self.index_of(prompt) else {
            return Afterwards::Nothing;
        };
        let dialog = &mut self.dialogs[index];
        match report {
            PromptReport::Shown(metrics) => {
                dialog.resized(metrics, cx);
                return self.ask_for_view(index, cx);
            }
            PromptReport::MetricsChanged(metrics) => dialog.resized(metrics, cx),
            PromptReport::InSight(in_sight) => dialog.set_in_sight(in_sight),
            PromptReport::Pointer(pointer) => dialog.pointer(&pointer, cx),
            PromptReport::Focus(event) => dialog.focus(event, cx),
            PromptReport::Key(key) if dialog.view.is_some() => return Afterwards::Key(key),
            PromptReport::Key(_) => {}
            PromptReport::Closed => return Afterwards::Dismiss(Rc::clone(&dialog.dismissed)),
        }
        Afterwards::Nothing
    }

    /// Asks Waft for the view the prompt at `index` is drawn in, at the size its dialog said, its
    /// initial data naming the prompt, out of sight where the dialog said so; it arrives as every
    /// view does.
    fn ask_for_view(&mut self, index: usize, cx: &mut Context<ShownDialogs>) -> Afterwards {
        let dialog = &mut self.dialogs[index];
        let (Some(metrics), None) = (dialog.view_metrics(), &dialog.embedded) else {
            return Afterwards::Nothing;
        };
        let host = Rc::new(DialogHost {
            window_processes: Arc::clone(&self.window_processes),
            app: dialog.app.clone(),
            prompt: dialog.prompt,
            view_sizes: self.view_sizes.clone(),
        });
        let platform = cx.platform();
        let Some(embedder) = platform.view_embedder() else {
            tracing::warn!(
                "Waft's platform adds no view of the app's own, so a prompt is not shown"
            );
            return Afterwards::Dismiss(Rc::clone(&dialog.dismissed));
        };
        let data = Some(dialog_data(dialog.prompt));
        match embedder.add_view(&dialog.layer, metrics, host, data) {
            Ok(embedded) => {
                if !dialog.in_sight {
                    embedded.set_in_sight(false);
                }
                dialog.embedded = Some(embedded);
                Afterwards::Nothing
            }
            Err(error) => {
                tracing::warn!(prompt = dialog.prompt, %error, "no view for a prompt");
                Afterwards::Dismiss(Rc::clone(&dialog.dismissed))
            }
        }
    }

    /// Waft added `view`: where it is a shown prompt's, it is given the focus the dialog reported
    /// while it was asked for, and shows the prompt from now on. One whose prompt went meanwhile
    /// was removed with its dialog's handle.
    fn view_added(&mut self, view: &ViewRef, cx: &mut Context<ShownDialogs>) {
        let Some(index) = prompt_of(view).and_then(|prompt| self.index_of(prompt)) else {
            return;
        };
        let dialog = &mut self.dialogs[index];
        dialog.view = Some(Rc::clone(view));
        dialog.give_focus(view, cx);
        cx.notify();
    }

    /// Waft removed `view`: where it was a prompt's, the prompt has no view from now on.
    fn view_removed(&mut self, view: ViewId, cx: &mut Context<ShownDialogs>) {
        let dialog = self
            .dialogs
            .iter_mut()
            .find(|dialog| dialog.view.as_ref().is_some_and(|own| own.id() == view));
        if let Some(dialog) = dialog {
            dialog.view = None;
            cx.notify();
        }
    }

    /// The view of `prompt` laid out at `size`, its content's: the view takes it as its size, and
    /// the dialog's window is asked to take it too.
    fn view_sized(&mut self, prompt: PromptId, size: Size, app: &App) {
        let Some(index) = self.index_of(prompt) else {
            return;
        };
        let dialog = &mut self.dialogs[index];
        let Some(ratio) = dialog.content_sized(size, app) else {
            return;
        };
        let logical = [size.width() / ratio, size.height() / ratio];
        let call = PromptCall::ResizeDueToAutoResize(logical);
        self.window_processes.call_prompt(&dialog.app, prompt, call);
    }

    /// Waft made no view for `asked`: where it was a prompt's, the prompt is put away unanswered.
    fn view_request_failed(&self, asked: RequestId, error: &ViewError) -> Afterwards {
        let Some(dialog) = self.dialogs.iter().find(|dialog| {
            (dialog.embedded.as_ref()).is_some_and(|embedded| embedded.request_id() == asked)
        }) else {
            return Afterwards::Nothing;
        };
        tracing::warn!(prompt = dialog.prompt, %error, "no view for a prompt");
        Afterwards::Dismiss(Rc::clone(&dialog.dismissed))
    }

    fn index_of(&self, prompt: PromptId) -> Option<usize> {
        self.dialogs
            .iter()
            .position(|dialog| dialog.prompt == prompt)
    }
}

impl Dialog {
    /// The dialog is `metrics` now: the view takes them, within the dialog's width and heights,
    /// at the size it laid out at while it is at the same scale.
    fn resized(&mut self, metrics: ViewMetrics, app: &App) {
        let rescaled = (self.metrics)
            .is_some_and(|before| before.device_pixel_ratio != metrics.device_pixel_ratio);
        if rescaled {
            self.content_size = None;
        }
        self.metrics = Some(metrics);
        self.give_metrics(app);
    }

    /// The view laid out at `size`, its content's: it takes that size from now on, as Waft asks
    /// of whoever sets a view's size, so its surface is not drawn at another until its next
    /// frame. Answers the dialog's pixels per point; none before the dialog said its metrics.
    fn content_sized(&mut self, size: Size, app: &App) -> Option<f64> {
        let ratio = self.metrics?.device_pixel_ratio;
        self.content_size = Some(size);
        self.give_metrics(app);
        Some(ratio)
    }

    /// Places the layer at the view's size, and gives the view its metrics.
    fn give_metrics(&self, app: &App) {
        let Some(metrics) = self.view_metrics() else {
            return;
        };
        let place = CanvasPlace::filling(metrics.physical_size, metrics.device_pixel_ratio);
        place_in_context(app, &self.context, &self.layer, &place, None, || {});
        if let Some(embedded) = &self.embedded {
            embedded.set_metrics(metrics);
        }
    }

    /// The metrics the view takes: the dialog's, the view laying out at the dialog's width and at
    /// its content's height between the dialog's bounds, as Flutter's view takes constraints, and
    /// at the size it laid out at once it said one.
    fn view_metrics(&self) -> Option<ViewMetrics> {
        let metrics = self.metrics?;
        let ratio = metrics.device_pixel_ratio;
        let width = PROMPT_WIDTH * ratio;
        let (min_height, max_height) = (DIALOG_MIN_HEIGHT * ratio, DIALOG_MAX_HEIGHT * ratio);
        let physical_size =
            (self.content_size).map_or(metrics.physical_size, |size| [size.width(), size.height()]);
        Some(ViewMetrics {
            physical_size,
            physical_constraints: ViewConstraints::new(width, width, min_height, max_height),
            ..metrics
        })
    }

    fn set_in_sight(&mut self, in_sight: bool) {
        self.in_sight = in_sight;
        if let Some(embedded) = &self.embedded {
            embedded.set_in_sight(in_sight);
        }
    }

    /// A pointer over the dialog, reported for the view under the number WaOS gives its device.
    fn pointer(&mut self, pointer: &PointerReport, app: &App) {
        let Some(view) = &self.view else {
            return;
        };
        let Some(device) = self.devices.number(pointer.device, &pointer.change) else {
            return;
        };
        if let Some(embedder) = app.platform().view_embedder() {
            embedder.send_pointer_reports(vec![PointerReport {
                view_id: view.id(),
                device,
                ..*pointer
            }]);
        }
    }

    fn focus(&mut self, event: ViewFocusEvent, app: &App) {
        self.focus = Some(event);
        if let Some(view) = &self.view {
            send_focus(app, view, event);
        }
    }

    /// Gives `view`, just arrived, the focus the dialog reported while it was asked for.
    fn give_focus(&self, view: &ViewRef, app: &App) {
        if let Some(event) = self.focus {
            send_focus(app, view, event);
        }
    }
}

impl Afterwards {
    fn carry_out(self, app: &mut App) {
        match self {
            Afterwards::Nothing => {}
            Afterwards::Key(key) => {
                KeyEventManager::instance(app).handle_key_data(app, key);
            }
            Afterwards::Dismiss(dismissed) => dismissed(app),
        }
    }
}

/// What WaOS's view of a prompt asks of the system, as its dialog answers it: its cursor and its
/// focus are the dialog's; it takes no text, and has no system bars over it.
struct DialogHost {
    window_processes: Arc<WindowProcesses>,
    app: ProgramId,
    prompt: PromptId,
    /// Where the size the view laid out at goes, for the dialog to take.
    view_sizes: UnboundedSender<ViewSize>,
}

impl DialogHost {
    fn call(&self, call: PromptCall) {
        self.window_processes
            .call_prompt(&self.app, self.prompt, call);
    }
}

impl ViewHost for DialogHost {
    fn text_input(&self) -> Option<&dyn TextInputHost> {
        None
    }

    /// The dialog's, whichever device asks: its app has one cursor.
    fn activate_system_cursor(&self, _device: i64, kind: SystemMouseCursorKind) {
        self.call(PromptCall::SetCursor(kind));
    }

    fn request_focus_change(&self, state: ViewFocusState, direction: ViewFocusDirection) {
        self.call(PromptCall::ChangeFocus { state, direction });
    }

    fn system_bars(&self) -> Option<&dyn waft::ui::SystemBars> {
        None
    }

    /// The view laid out at `size` within the dialog's width and heights: the dialog takes it,
    /// on the main thread.
    fn view_size_changed(&self, size: Size) {
        let said = ViewSize {
            prompt: self.prompt,
            size,
        };
        // The dialogs gone, nothing takes it.
        let _ = self.view_sizes.unbounded_send(said);
    }
}

/// `event`, which the dialog reported of its own view, for `view`.
fn send_focus(app: &App, view: &ViewRef, event: ViewFocusEvent) {
    if let Some(embedder) = app.platform().view_embedder() {
        embedder.send_view_focus_event(ViewFocusEvent {
            view_id: view.id(),
            ..event
        });
    }
}

/// What Waft reports of the views, passed on to the dialogs.
struct DialogViews {
    shown: WeakEntity<ShownDialogs>,
}

impl WidgetsBindingObserver for DialogViews {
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

    fn did_fail_view_request(&self, app: &mut App, request: RequestId, error: &ViewError) {
        if let Some(shown) = self.shown.upgrade() {
            let afterwards =
                shown.update(app, |shown, _| shown.view_request_failed(request, error));
            afterwards.carry_out(app);
        }
    }
}

/// One task takes what every dialog reports, on the main thread, for as long as the dialogs are
/// there.
fn take_reports(
    app: &mut App,
    shown: &Entity<ShownDialogs>,
    mut reports: UnboundedReceiver<DialogReport>,
) {
    let shown = shown.downgrade();
    app.spawn(async move |cx| {
        while let Some(DialogReport { prompt, report }) = reports.next().await {
            let Some(shown) = shown.upgrade() else {
                break;
            };
            cx.update(|app| {
                let afterwards = shown.update(app, |shown, cx| shown.reported(prompt, report, cx));
                afterwards.carry_out(app);
            });
        }
    });
}

/// One task takes the size each prompt's view said it laid out at, on the main thread, for as
/// long as the dialogs are there.
fn take_view_sizes(
    app: &mut App,
    shown: &Entity<ShownDialogs>,
    mut view_sizes: UnboundedReceiver<ViewSize>,
) {
    let shown = shown.downgrade();
    app.spawn(async move |cx| {
        while let Some(ViewSize { prompt, size }) = view_sizes.next().await {
            let Some(shown) = shown.upgrade() else {
                break;
            };
            cx.update(|app| shown.update(app, |shown, cx| shown.view_sized(prompt, size, cx)));
        }
    });
}

/// One task takes each prompt away once its answer is dropped, on the main thread, wherever that
/// happens.
fn take_away_when_dropped(
    app: &mut App,
    shown: &Entity<ShownDialogs>,
    mut taken_away: UnboundedReceiver<PromptId>,
) {
    let shown = shown.downgrade();
    app.spawn(async move |cx| {
        while let Some(prompt) = taken_away.next().await {
            let Some(shown) = shown.upgrade() else {
                break;
            };
            cx.update(|app| shown.update(app, |shown, cx| shown.hide(prompt, cx)));
        }
    });
}

#[cfg(test)]
mod tests;
