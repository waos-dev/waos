//! Single-threaded cooperative event loop multiplexing `wasdk` streams and Waft timers.

use std::ops::ControlFlow;
use std::pin::pin;
use std::rc::Rc;

use futures::StreamExt;
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender};
use futures::future::{self, Either};
use waft_embedder::{
    EmbedderClient, Frame, FrameVsync, PointerReport, RequestId, ViewFocusDirection,
    ViewFocusEvent, ViewFocusState, ViewId,
};
use waft_shell::Shell;
use wasdk::views::{KeyInput, ViewChange, ViewEvent};

use crate::dispatcher::wait_until;
use crate::keys::key_data_of;
use crate::platform::{WasdkPlatform, app_lifecycle_state_of};
use crate::pointer::PointerTracker;
use crate::system::{elapsed_now, elapsed_of};
use crate::text_input::{from_wit_action, from_wit_editing_value};
use crate::typing::ChordModifiers;
use crate::views::WasdkView;
use crate::windows::view_error_of;

pub(crate) enum Event {
    ViewChange(ViewChange),
    View(ViewId, ViewEvent),
    ScreensChanged,
    SystemChanged,
    LifecycleChanged,
    ClipboardChanged,
    WakeNow,
    TimerChanged,
    Quit,
}

pub(crate) struct EventLoop {
    platform: Rc<WasdkPlatform>,
    client: Shell,
    tx: UnboundedSender<Event>,
    rx: UnboundedReceiver<Event>,
    pointers: PointerTracker,
    chord_modifiers: ChordModifiers,
    had_views: bool,
}

pub(crate) struct GlobalStreams {
    views: wasdk::StreamReader<ViewChange>,
    screens: wasdk::StreamReader<()>,
    system: wasdk::StreamReader<()>,
    lifecycle: wasdk::StreamReader<()>,
    clipboard: wasdk::StreamReader<()>,
}

impl GlobalStreams {
    pub(crate) fn open() -> Self {
        Self {
            views: wasdk::views::watch_views(),
            screens: wasdk::screens::watch_screens(),
            system: wasdk::system::watch_system(),
            lifecycle: wasdk::lifecycle::watch_lifecycle(),
            clipboard: wasdk::clipboard::watch_clipboard(),
        }
    }
}

impl EventLoop {
    pub(crate) fn new(
        platform: Rc<WasdkPlatform>,
        client: Shell,
        tx: UnboundedSender<Event>,
        rx: UnboundedReceiver<Event>,
    ) -> Self {
        let had_views = platform.has_views();
        Self {
            platform,
            client,
            tx,
            rx,
            pointers: PointerTracker::default(),
            chord_modifiers: ChordModifiers::default(),
            had_views,
        }
    }

    /// Spawns reader tasks for global `wasdk` watch streams opened prior to `Shell::new`.
    pub(crate) fn spawn_global_watchers(&self, streams: GlobalStreams) {
        let GlobalStreams {
            views: mut views_stream,
            screens: mut screens_stream,
            system: mut system_stream,
            lifecycle: mut lifecycle_stream,
            clipboard: mut clip_stream,
        } = streams;

        let tx = self.tx.clone();
        wasdk::spawn(async move {
            while let Some(change) = views_stream.next().await {
                if tx.unbounded_send(Event::ViewChange(change)).is_err() {
                    break;
                }
            }
        });

        let tx = self.tx.clone();
        wasdk::spawn(async move {
            while screens_stream.next().await.is_some() {
                if tx.unbounded_send(Event::ScreensChanged).is_err() {
                    break;
                }
            }
        });

        let tx = self.tx.clone();
        wasdk::spawn(async move {
            while system_stream.next().await.is_some() {
                if tx.unbounded_send(Event::SystemChanged).is_err() {
                    break;
                }
            }
        });

        let tx = self.tx.clone();
        wasdk::spawn(async move {
            while lifecycle_stream.next().await.is_some() {
                if tx.unbounded_send(Event::LifecycleChanged).is_err() {
                    break;
                }
            }
        });

        let tx = self.tx.clone();
        wasdk::spawn(async move {
            while clip_stream.next().await.is_some() {
                if tx.unbounded_send(Event::ClipboardChanged).is_err() {
                    break;
                }
            }
        });
    }

    pub(crate) fn spawn_view_watcher(&self, view: &WasdkView) {
        let id = ViewId(view.platform_view().id());
        let Some(mut stream) = view.platform_view().events() else {
            return;
        };
        let tx = self.tx.clone();
        wasdk::spawn(async move {
            while let Some(ev) = stream.next().await {
                if tx.unbounded_send(Event::View(id, ev)).is_err() {
                    break;
                }
            }
        });
    }

    pub(crate) async fn run(&mut self) {
        let mut pending_pointers: Vec<PointerReport> = Vec::new();
        loop {
            let deadline = self.platform.wake().timer_wakeup();
            let flow = match future::select(pin!(self.rx.next()), pin!(wait_until(deadline))).await
            {
                Either::Left((Some(first), _)) => {
                    let mut flow = self.handle_event_batched(first, &mut pending_pointers);
                    while flow.is_continue() {
                        match self.rx.try_recv() {
                            Ok(next) => {
                                flow = self.handle_event_batched(next, &mut pending_pointers);
                            }
                            Err(futures::channel::mpsc::TryRecvError::Empty) => break,
                            Err(futures::channel::mpsc::TryRecvError::Closed) => {
                                flow = ControlFlow::Break(());
                            }
                        }
                    }
                    self.flush_pointers(&mut pending_pointers);
                    flow
                }
                Either::Left((None, _)) => ControlFlow::Break(()),
                Either::Right(((), _)) => {
                    self.platform.wake().clear_timer_wakeup();
                    self.client.wake(elapsed_now());
                    ControlFlow::Continue(())
                }
            };
            if flow.is_break() {
                return;
            }
            wasdk::yield_async().await;
        }
    }

    fn flush_pointers(&mut self, pending: &mut Vec<PointerReport>) {
        if !pending.is_empty() {
            self.client.pointer_reports(std::mem::take(pending));
        }
    }

    fn handle_event_batched(
        &mut self,
        event: Event,
        pending_pointers: &mut Vec<PointerReport>,
    ) -> ControlFlow<()> {
        if let Event::View(id, ViewEvent::Pointer(pointer)) = event {
            if let Some(view) = self.platform.get_view(id) {
                self.pointers
                    .push_reports(id, &pointer, view.scale(), pending_pointers);
            }
            return ControlFlow::Continue(());
        }
        self.flush_pointers(pending_pointers);
        self.handle_event(event)
    }

    fn handle_event(&mut self, event: Event) -> ControlFlow<()> {
        match event {
            Event::Quit => return ControlFlow::Break(()),
            Event::TimerChanged => {}
            Event::WakeNow => {
                self.platform.wake().clear_wake_pending();
                self.client.wake(elapsed_now());
            }
            Event::ScreensChanged => {
                self.platform.refresh_screens();
                self.client.screens_changed();
            }
            Event::SystemChanged => {
                let (brightness_changed, locales_changed) = self.platform.refresh_system();
                if brightness_changed {
                    self.client.platform_brightness_changed();
                }
                if locales_changed {
                    self.client.locales_changed();
                }
            }
            Event::LifecycleChanged => {
                self.client
                    .app_lifecycle_state_changed(app_lifecycle_state_of(wasdk::lifecycle::state()));
            }
            Event::ClipboardChanged => {
                self.client.clipboard_changed();
            }
            Event::ViewChange(change) => match change {
                ViewChange::Added(raw) => {
                    let raw_id = ViewId(raw.id());
                    if self.platform.get_view(raw_id).is_some() {
                        return ControlFlow::Continue(());
                    }
                    let view = self.platform.add_view(wasdk::views::View::new(raw));
                    let id = ViewId(view.platform_view().id());
                    self.had_views = true;
                    self.spawn_view_watcher(&view);
                    self.client.view_added(id);
                }
                ViewChange::Removed(raw_id) => {
                    let id = ViewId(raw_id);
                    self.pointers.remove_view(id);
                    if self.platform.remove_view(id) {
                        self.client.view_removed(id);
                    }
                    if self.had_views && !self.platform.has_views() {
                        return ControlFlow::Break(());
                    }
                }
                ViewChange::RequestFailed(failure) => {
                    let req = RequestId(failure.request);
                    self.platform.drop_request(req);
                    self.client
                        .view_request_failed(req, view_error_of(failure.error));
                }
            },
            Event::View(id, ev) => self.handle_view_event(id, ev),
        }
        ControlFlow::Continue(())
    }

    fn handle_view_event(&mut self, id: ViewId, ev: ViewEvent) {
        let Some(view) = self.platform.get_view(id) else {
            return;
        };
        match ev {
            ViewEvent::Frame(timestamp_ns) => {
                if !view.take_frame_requested() {
                    return;
                }
                let elapsed = elapsed_now();
                let start = elapsed_of(timestamp_ns);
                self.client.frame(
                    &[id],
                    Frame {
                        elapsed,
                        vsync: Some(FrameVsync {
                            start,
                            target: start,
                        }),
                    },
                );
            }
            ViewEvent::Metrics(metrics) => {
                view.set_metrics(metrics, self.platform.primary_screen_id());
                self.client.view_metrics_changed(id);
            }
            ViewEvent::Pointer(pointer) => {
                let mut batch = Vec::with_capacity(2);
                self.pointers
                    .push_reports(id, &pointer, view.scale(), &mut batch);
                self.client.pointer_reports(batch);
            }
            ViewEvent::Key(KeyInput { event, reply }) => {
                let data = key_data_of(event);
                self.chord_modifiers.record(&data);
                let mut handled = self.client.key_data(data.clone());
                if !handled && let Some(ti) = view.wasdk_text_input() {
                    let typed = ti.type_key(&data, self.chord_modifiers.any_held());
                    if let Some(edited) = typed.edited {
                        self.client.text_input_editing_value(id, edited);
                        handled = true;
                    }
                    if let Some(action) = typed.action {
                        self.client.text_input_action(id, action);
                        handled = true;
                    }
                }
                reply.handled(handled);
            }
            ViewEvent::Focus(focused) => {
                self.client.view_focus_changed(ViewFocusEvent {
                    view_id: id,
                    state: if focused {
                        ViewFocusState::Focused
                    } else {
                        ViewFocusState::Unfocused
                    },
                    direction: ViewFocusDirection::Undefined,
                });
            }
            ViewEvent::TextInputEditingValue(value) => {
                let value = from_wit_editing_value(value);
                if let Some(ti) = view.wasdk_text_input() {
                    ti.platform_edited(&value);
                }
                self.client.text_input_editing_value(id, value);
            }
            ViewEvent::TextInputAction(action) => {
                self.client.text_input_action(id, from_wit_action(action));
            }
            ViewEvent::TextInputClosed => {
                if let Some(ti) = view.wasdk_text_input() {
                    ti.platform_ended_editing();
                }
                self.client.text_input_closed(id);
            }
            ViewEvent::CloseRequested => {
                self.client.view_close_requested(id);
            }
            ViewEvent::PopRoute => {
                let _ = self.client.pop_route(id);
            }
            ViewEvent::WindowChanged => {
                self.client.window_changed(id);
            }
        }
    }
}
