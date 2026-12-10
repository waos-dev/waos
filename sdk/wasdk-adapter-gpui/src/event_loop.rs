//! Cooperative single-threaded event loop driving GPUI over `wasdk` view streams and notices.
//!
//! All streams (`watch-views`, `watch-screens`, per-view `events`, and dispatcher `notices`) are multiplexed
//! directly inside `EventLoop::run()` with zero background `wasdk::spawn` tasks, so exiting the
//! loop drops every stream cleanly and lets `wasdk::block_on` return immediately.

use std::pin::Pin;
use std::rc::Rc;
use std::time::Instant;

use futures::channel::mpsc;
use futures::stream::{self, FusedStream, SelectAll};
use futures::{Stream, StreamExt};
use wasdk::StreamReader;
use wasdk::views::{View, ViewChange, ViewEvent};

use crate::platform::WasdkPlatform;

pub(crate) enum Notice {
    Wake,
    Realtime(Box<dyn FnOnce() + Send>),
    Quit,
}

enum ViewStreamItem {
    Event(u64, ViewEvent),
    Ended(u64),
}

type ViewEventsStream = Pin<Box<dyn Stream<Item = ViewStreamItem>>>;

pub(crate) struct EventLoop {
    platform: Rc<WasdkPlatform>,
    notices: mpsc::UnboundedReceiver<Notice>,
    view_changes: Pin<Box<dyn FusedStream<Item = ViewChange>>>,
    screen_changes: Pin<Box<dyn FusedStream<Item = ()>>>,
    system_changes: Pin<Box<dyn FusedStream<Item = ()>>>,
    view_events: SelectAll<ViewEventsStream>,
    quitting: bool,
}

impl EventLoop {
    pub(crate) fn new(
        platform: Rc<WasdkPlatform>,
        notices: mpsc::UnboundedReceiver<Notice>,
        view_changes: StreamReader<ViewChange>,
        screen_changes: StreamReader<()>,
        system_changes: StreamReader<()>,
    ) -> Self {
        Self {
            platform,
            notices,
            view_changes: Box::pin(into_stream(view_changes).fuse()),
            screen_changes: Box::pin(into_stream(screen_changes).fuse()),
            system_changes: Box::pin(into_stream(system_changes).fuse()),
            view_events: SelectAll::new(),
            quitting: false,
        }
    }

    pub(crate) async fn run(mut self) {
        while !self.quitting {
            self.drain_work();
            if self.quitting {
                break;
            }
            futures::select! {
                notice = self.notices.next() => match notice {
                    Some(n) => {
                        self.handle_notice(n);
                        self.drain_notices();
                    }
                    None => break,
                },
                change = self.view_changes.next() => match change {
                    Some(c) => self.handle_view_change(c),
                    None => {
                        if self.platform.windows.borrow().is_empty() {
                            break;
                        }
                    }
                },
                changed = self.screen_changes.next() => {
                    if changed.is_some() {
                        self.platform.displays_changed();
                    }
                },
                changed = self.system_changes.next() => {
                    if changed.is_some() {
                        self.platform.system_changed();
                    }
                },
                item = self.view_events.select_next_some() => {
                    self.handle_view_stream_item(item);
                }
            }
        }
    }

    fn drain_work(&mut self) {
        self.platform.dispatcher.take_wake();
        while let Some(runnable) = self.platform.dispatcher.next_work(Instant::now()) {
            runnable.run();
        }
        let _ = self.platform.dispatcher.next_deadline();
    }

    fn drain_notices(&mut self) {
        while !self.quitting {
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
                    let s = into_stream(reader)
                        .map(move |ev| ViewStreamItem::Event(id, ev))
                        .chain(stream::once(async move { ViewStreamItem::Ended(id) }));
                    self.view_events.push(Box::pin(s));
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

    fn handle_view_stream_item(&mut self, item: ViewStreamItem) {
        match item {
            ViewStreamItem::Event(id, ev) => {
                let window = self.platform.windows.borrow().get(&id).cloned();
                if let Some(window) = window {
                    if let ViewEvent::Focus(true) = &ev {
                        self.platform.set_active_window(Some(window.handle()));
                    }
                    window.view_event(ev);
                }
            }
            ViewStreamItem::Ended(id) => self.remove_view(id),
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

fn into_stream<T: 'static>(reader: StreamReader<T>) -> impl Stream<Item = T> {
    stream::unfold(reader, |mut r| async move {
        r.next().await.map(|item| (item, r))
    })
}
