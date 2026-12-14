//! UI event loop driving GPUI over `wasdk` streams and notices.
//!
//! All WIT streams (`watch-views`, `watch-screens`, `watch-system`, per-view `events`, ...) are
//! multiplexed into a single `SelectAll` inside `EventLoop::run()` with zero background
//! `wasdk::spawn` tasks, so exiting drops every stream cleanly and lets `wasdk::block_on` return.

use std::pin::Pin;
use std::rc::Rc;
use std::time::Instant;

use futures::channel::mpsc;
use futures::future::{self, Either};
use futures::stream::{self, SelectAll};
use futures::{FutureExt, Stream, StreamExt};
use wasdk::StreamReader;
use wasdk::views::{PointerPhase, View, ViewChange, ViewEvent};

use crate::platform::WasdkPlatform;

pub(crate) const MAX_WORK_PER_TURN: usize = 64;
const MAX_EVENTS_PER_TURN: usize = 64;
const WATCH_BATCH_CAPACITY: usize = 8;

/// Gives the host and this thread's other tasks a turn before more ready work runs.
pub(crate) async fn yield_turn() {
    // Inside `wasdk::block_on`, `yield_async()` alone only yields to local Rust tasks without
    // reaching Wasmtime; `yield_blocking()` gives the host, and the app's other threads, a turn to
    // progress pending stream reads first.
    wasdk::yield_blocking();
    wasdk::yield_async().await;
}

pub(crate) enum Notice {
    Wake,
    Realtime(Box<dyn FnOnce() + Send>),
    Quit,
}

enum StreamEvent {
    ViewChange(ViewChange),
    ViewChangesEnded,
    ScreensChanged,
    SystemChanged,
    ViewEvent(u64, ViewEvent),
    ViewEnded(u64),
}

type EventStream = Pin<Box<dyn Stream<Item = StreamEvent>>>;

pub(crate) struct EventLoop {
    platform: Rc<WasdkPlatform>,
    notices: mpsc::UnboundedReceiver<Notice>,
    streams: SelectAll<EventStream>,
    quitting: bool,
}

impl Drop for EventLoop {
    fn drop(&mut self) {
        self.platform.dispatcher.stop_workers();
    }
}

impl EventLoop {
    pub(crate) fn new(
        platform: Rc<WasdkPlatform>,
        notices: mpsc::UnboundedReceiver<Notice>,
    ) -> Self {
        Self {
            platform,
            notices,
            streams: SelectAll::new(),
            quitting: false,
        }
    }

    pub(crate) fn watch_views(&mut self, reader: StreamReader<ViewChange>) {
        let s = wasdk::stream::into_stream_with_capacity(reader, WATCH_BATCH_CAPACITY)
            .map(StreamEvent::ViewChange)
            .chain(stream::once(async { StreamEvent::ViewChangesEnded }));
        self.streams.push(Box::pin(s));
    }

    pub(crate) fn watch_screens(&mut self, reader: StreamReader<()>) {
        self.push_watch_stream(reader, |()| StreamEvent::ScreensChanged);
    }

    pub(crate) fn watch_system(&mut self, reader: StreamReader<()>) {
        self.push_watch_stream(reader, |()| StreamEvent::SystemChanged);
    }

    fn push_watch_stream<T: 'static>(
        &mut self,
        reader: StreamReader<T>,
        map: impl Fn(T) -> StreamEvent + 'static,
    ) {
        self.streams.push(Box::pin(
            wasdk::stream::into_stream_with_capacity(reader, WATCH_BATCH_CAPACITY).map(map),
        ));
    }

    pub(crate) async fn run(mut self) {
        while !self.quitting {
            let has_more_work = self.drain_work();
            if self.quitting {
                break;
            }
            if has_more_work {
                self.drain_notices();
                self.drain_ready_streams();
                yield_turn().await;
                continue;
            }
            let mut timer = match self.platform.dispatcher.next_deadline() {
                Some(deadline) => Either::Left(
                    Box::pin(wasdk::sleep(
                        deadline.saturating_duration_since(Instant::now()),
                    ))
                    .fuse(),
                ),
                None => Either::Right(future::pending::<()>()),
            };
            futures::select! {
                notice = self.notices.next() => match notice {
                    Some(n) => {
                        self.handle_notice(n);
                        self.drain_notices();
                    }
                    None => break,
                },
                event = self.streams.select_next_some() => {
                    let is_frame = matches!(event, StreamEvent::ViewEvent(_, ViewEvent::Frame(_)));
                    self.handle_stream_event(event);
                    if !is_frame {
                        self.drain_ready_streams();
                    }
                }
                () = timer => {}
            }
        }
    }

    /// Runs up to [`MAX_WORK_PER_TURN`] ready runnables/expired timers and reports whether more
    /// runnable work remains so the loop yields fairly instead of sleeping on a consumed wake.
    fn drain_work(&mut self) -> bool {
        self.platform.dispatcher.take_wake();
        for _ in 0..MAX_WORK_PER_TURN {
            if self.quitting {
                return false;
            }
            let Some(runnable) = self.platform.dispatcher.next_work(Instant::now()) else {
                return false;
            };
            runnable.run();
        }
        !self.quitting && self.platform.dispatcher.has_runnable_work(Instant::now())
    }

    fn drain_ready_streams(&mut self) {
        for _ in 0..MAX_EVENTS_PER_TURN {
            if self.quitting || self.streams.is_empty() {
                break;
            }
            let Some(event) = self.streams.next().now_or_never().flatten() else {
                break;
            };
            let is_frame = matches!(event, StreamEvent::ViewEvent(_, ViewEvent::Frame(_)));
            self.handle_stream_event(event);
            if is_frame {
                break;
            }
        }
    }

    fn drain_notices(&mut self) {
        for _ in 0..MAX_WORK_PER_TURN {
            if self.quitting {
                break;
            }
            match self.notices.try_recv() {
                Ok(next) => self.handle_notice(next),
                Err(_) => break,
            }
        }
    }

    fn handle_notice(&mut self, notice: Notice) {
        match notice {
            Notice::Wake => {}
            Notice::Realtime(f) => f(),
            Notice::Quit => {
                if self.platform.should_quit() {
                    self.quitting = true;
                }
            }
        }
    }

    fn handle_stream_event(&mut self, event: StreamEvent) {
        match event {
            StreamEvent::ViewChange(change) => self.handle_view_change(change),
            StreamEvent::ViewChangesEnded => {
                if self.platform.windows.borrow().is_empty() {
                    self.quitting = true;
                }
            }
            StreamEvent::ScreensChanged => self.platform.displays_changed(),
            StreamEvent::SystemChanged => self.platform.system_changed(),
            StreamEvent::ViewEvent(id, ev) => {
                let window = self.platform.windows.borrow().get(&id).cloned();
                if let Some(window) = window {
                    match &ev {
                        ViewEvent::Focus(true) => {
                            self.platform.set_active_window(Some(window.handle()));
                        }
                        ViewEvent::Pointer(p)
                            if matches!(
                                p.phase,
                                PointerPhase::Move | PointerPhase::Down | PointerPhase::Enter
                            ) =>
                        {
                            self.platform.mouse_moved();
                        }
                        _ => {}
                    }
                    window.view_event(ev);
                }
            }
            StreamEvent::ViewEnded(id) => self.remove_view(id),
        }
    }

    fn handle_view_change(&mut self, change: ViewChange) {
        match change {
            ViewChange::Added(raw) => {
                let view = View::new(raw);
                let req_id = view.request_id();
                let id = view.id();
                let Some(shared) = self.platform.pending_windows.borrow_mut().remove(&req_id)
                else {
                    log::warn!("received view {id} for unknown request {req_id}");
                    return;
                };
                let events = view.events();
                if let Err(err) = shared.attach(view) {
                    log::error!("failed to attach view {id}: {err:#}");
                    return;
                }
                self.platform.set_active_window(Some(shared.handle()));
                self.platform.windows.borrow_mut().insert(id, shared);
                if let Some(reader) = events {
                    let s = wasdk::stream::into_stream(reader)
                        .map(move |ev| StreamEvent::ViewEvent(id, ev))
                        .chain(stream::once(async move { StreamEvent::ViewEnded(id) }));
                    self.streams.push(Box::pin(s));
                }
            }
            ViewChange::Removed(id) => self.remove_view(id),
            ViewChange::RequestFailed(failure) => {
                log::error!(
                    "view request {} failed: {:?}",
                    failure.request,
                    failure.error
                );
                self.platform
                    .pending_windows
                    .borrow_mut()
                    .remove(&failure.request);
            }
        }
    }

    fn remove_view(&mut self, id: u64) {
        let Some(window) = self.platform.windows.borrow_mut().remove(&id) else {
            return;
        };
        window.view_closed();
        if self.platform.windows.borrow().is_empty()
            && self.platform.pending_windows.borrow().is_empty()
        {
            self.quitting = true;
        }
    }
}
