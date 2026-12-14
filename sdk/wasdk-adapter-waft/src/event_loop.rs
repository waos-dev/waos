//! Single-threaded cooperative event loop multiplexing `wasdk` streams and Waft timers.
//!
//! All WIT streams (`watch-views`, `watch-screens`, `watch-system`, `watch-lifecycle`,
//! `watch-clipboard`, and per-view `events`) are owned inside a single [`SelectAll`] with zero
//! detached `wasdk::spawn` tasks, so returning from `EventLoop::run(mut self)` cancels and drops
//! every host stream waitable cleanly.

use std::ops::ControlFlow;
use std::pin::{Pin, pin};
use std::rc::Rc;

use futures::channel::mpsc::UnboundedReceiver;
use futures::future::{self, Either};
use futures::stream::{SelectAll, Stream};
use futures::{FutureExt, StreamExt};
use waft_embedder::{
    EmbedderClient, Frame, FrameVsync, PointerReport, RequestId, ViewFocusDirection,
    ViewFocusEvent, ViewFocusState, ViewId,
};
use waft_shell::Shell;
use wasdk::StreamReader;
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

type EventStream = Pin<Box<dyn Stream<Item = Event>>>;

const MAX_EVENTS_PER_TURN: usize = 64;
const WATCH_BATCH_CAPACITY: usize = 8;

pub(crate) struct EventLoop {
    platform: Rc<WasdkPlatform>,
    client: Shell,
    rx: UnboundedReceiver<Event>,
    streams: SelectAll<EventStream>,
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
        rx: UnboundedReceiver<Event>,
    ) -> Self {
        let had_views = platform.has_views();
        Self {
            platform,
            client,
            rx,
            streams: SelectAll::new(),
            pointers: PointerTracker::default(),
            chord_modifiers: ChordModifiers::default(),
            had_views,
        }
    }

    /// Registers global `wasdk` watch streams opened prior to `Shell::new` into this loop's owned
    /// [`SelectAll`], avoiding detached `wasdk::spawn` tasks.
    pub(crate) fn attach_global_watchers(&mut self, streams: GlobalStreams) {
        self.push_stream(streams.views, WATCH_BATCH_CAPACITY, Event::ViewChange);
        self.push_stream(streams.screens, WATCH_BATCH_CAPACITY, |()| {
            Event::ScreensChanged
        });
        self.push_stream(streams.system, WATCH_BATCH_CAPACITY, |()| {
            Event::SystemChanged
        });
        self.push_stream(streams.lifecycle, WATCH_BATCH_CAPACITY, |()| {
            Event::LifecycleChanged
        });
        self.push_stream(streams.clipboard, WATCH_BATCH_CAPACITY, |()| {
            Event::ClipboardChanged
        });
    }

    pub(crate) fn attach_view_watcher(&mut self, view: &WasdkView) {
        let id = ViewId(view.platform_view().id());
        let Some(stream) = view.platform_view().events() else {
            return;
        };
        self.push_stream(stream, wasdk::stream::DEFAULT_BATCH_CAPACITY, move |ev| {
            Event::View(id, ev)
        });
    }

    fn push_stream<T: 'static>(
        &mut self,
        reader: StreamReader<T>,
        batch_capacity: usize,
        map: impl Fn(T) -> Event + 'static,
    ) {
        self.streams.push(Box::pin(
            wasdk::stream::into_stream_with_capacity(reader, batch_capacity).map(map),
        ));
    }

    pub(crate) async fn run(mut self) {
        let mut pending_pointers: Vec<PointerReport> = Vec::new();
        loop {
            if self.fire_expired_timer() {
                if self.drain_ready_events(&mut pending_pointers).is_break() {
                    return;
                }
                wasdk::yield_blocking();
                wasdk::yield_async().await;
                continue;
            }
            let deadline = self.platform.wake().timer_wakeup();
            let wakeup =
                match future::select(pin!(self.next_event()), pin!(wait_until(deadline))).await {
                    Either::Left((ev, _)) => Either::Left(ev),
                    Either::Right(((), _)) => Either::Right(()),
                };
            let flow = match wakeup {
                Either::Left(Some(first)) => self.process_turn(first, &mut pending_pointers),
                Either::Left(None) => ControlFlow::Break(()),
                Either::Right(()) => {
                    self.platform.wake().clear_timer_wakeup();
                    self.client.wake(elapsed_now());
                    ControlFlow::Continue(())
                }
            };
            if flow.is_break() {
                return;
            }
            wasdk::yield_blocking();
            wasdk::yield_async().await;
        }
    }

    fn fire_expired_timer(&mut self) -> bool {
        let Some(deadline) = self.platform.wake().timer_wakeup() else {
            return false;
        };
        if deadline > web_time::Instant::now() {
            return false;
        }
        self.platform.wake().clear_timer_wakeup();
        self.client.wake(elapsed_now());
        true
    }

    fn process_turn(
        &mut self,
        first: Event,
        pending_pointers: &mut Vec<PointerReport>,
    ) -> ControlFlow<()> {
        let is_frame = matches!(first, Event::View(_, ViewEvent::Frame(_)));
        let mut flow = self.handle_event_batched(first, pending_pointers);
        if flow.is_continue() && !is_frame {
            flow = self.drain_ready_events_inner(pending_pointers, MAX_EVENTS_PER_TURN - 1);
        }
        self.flush_pointers(pending_pointers);
        flow
    }

    fn drain_ready_events(&mut self, pending_pointers: &mut Vec<PointerReport>) -> ControlFlow<()> {
        let flow = self.drain_ready_events_inner(pending_pointers, MAX_EVENTS_PER_TURN);
        self.flush_pointers(pending_pointers);
        flow
    }

    fn drain_ready_events_inner(
        &mut self,
        pending_pointers: &mut Vec<PointerReport>,
        budget: usize,
    ) -> ControlFlow<()> {
        let mut flow = ControlFlow::Continue(());
        for _ in 0..budget {
            let Some(next) = self.try_next_event() else {
                break;
            };
            let is_frame = matches!(next, Event::View(_, ViewEvent::Frame(_)));
            flow = self.handle_event_batched(next, pending_pointers);
            if flow.is_break() || is_frame {
                break;
            }
        }
        flow
    }

    async fn next_event(&mut self) -> Option<Event> {
        if self.streams.is_empty() {
            return self.rx.next().await;
        }
        match future::select(pin!(self.rx.next()), pin!(self.streams.next())).await {
            Either::Left((ev, _)) => ev,
            Either::Right((Some(ev), _)) => Some(ev),
            Either::Right((None, _)) => self.rx.next().await,
        }
    }

    fn try_next_event(&mut self) -> Option<Event> {
        if let Ok(ev) = self.rx.try_recv() {
            return Some(ev);
        }
        if self.streams.is_empty() {
            return None;
        }
        self.streams.next().now_or_never().flatten()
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
        if let Event::View(id, ref view_event) = event
            && let Some(view) = self.platform.get_view(id)
        {
            match view_event {
                ViewEvent::Pointer(pointer) => {
                    self.pointers
                        .push_pointer_reports(id, pointer, view.scale(), pending_pointers);
                    return ControlFlow::Continue(());
                }
                ViewEvent::Scroll(scroll) => {
                    self.pointers
                        .push_scroll_reports(id, scroll, view.scale(), pending_pointers);
                    return ControlFlow::Continue(());
                }
                ViewEvent::Pinch(pinch) => {
                    self.pointers
                        .push_pinch_reports(id, pinch, view.scale(), pending_pointers);
                    return ControlFlow::Continue(());
                }
                ViewEvent::Rotate(rotate) => {
                    self.pointers
                        .push_rotate_reports(id, rotate, view.scale(), pending_pointers);
                    return ControlFlow::Continue(());
                }
                ViewEvent::ScrollInertiaCancel => {
                    self.pointers
                        .push_scroll_inertia_cancel(id, pending_pointers);
                    return ControlFlow::Continue(());
                }
                _ => {}
            }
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
                    self.attach_view_watcher(&view);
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
                    .push_pointer_reports(id, &pointer, view.scale(), &mut batch);
                self.client.pointer_reports(batch);
            }
            ViewEvent::Scroll(scroll) => {
                let mut batch = Vec::with_capacity(2);
                self.pointers
                    .push_scroll_reports(id, &scroll, view.scale(), &mut batch);
                if !batch.is_empty() {
                    self.client.pointer_reports(batch);
                }
            }
            ViewEvent::Pinch(pinch) => {
                let mut batch = Vec::with_capacity(2);
                self.pointers
                    .push_pinch_reports(id, &pinch, view.scale(), &mut batch);
                if !batch.is_empty() {
                    self.client.pointer_reports(batch);
                }
            }
            ViewEvent::Rotate(rotate) => {
                let mut batch = Vec::with_capacity(2);
                self.pointers
                    .push_rotate_reports(id, &rotate, view.scale(), &mut batch);
                if !batch.is_empty() {
                    self.client.pointer_reports(batch);
                }
            }
            ViewEvent::ScrollInertiaCancel => {
                let mut batch = Vec::with_capacity(1);
                self.pointers.push_scroll_inertia_cancel(id, &mut batch);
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
