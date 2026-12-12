//! Guest GPU canvas widget (`ProgramCanvas`) rendered inside Waft via [`CompositionLayerView`].
//!
//! Wraps a guest's hardware-composited [`CompositionLayer`] with Waft's standard `MouseRegion`,
//! `Focus`, and pointer `Listener`, so guest apps work identically in independent windows
//! (Coherence) and when composed inside a larger shell container.
//!
//! Synchronizes unseen modifier key changes (e.g. `Cmd+Tab` focus switches or holding `Shift`
//! while clicking) from Waft's [`HardwareKeyboard`] by emitting synthesized key events ahead of
//! pointer/key/focus delivery.

use std::collections::BTreeMap;
use std::fmt;
use std::rc::Rc;
use std::sync::atomic::Ordering;

use waft::{
    App, BuildContext, CompositionLayerView, Focus, FocusNode, FocusNodeLeaf, Handle, IntoWidget,
    KeyEventResult, KeyRef, MouseRegion, PointerEvent as WaftPointerEvent, Ref, State, StateData,
    StatefulWidget, ValueKey, WidgetRef, state_accessors,
};
use waft_embedder::{KeyData, KeyEventType};
use waft_services::{HardwareKeyboard, LogicalKeyboardKey};
use waft_widgets::Listener as PointerListener;
use waos_cap_clocks::MonotonicClock;
use waos_cap_views::{KeyEvent, KeyHandledFuture, KeyInput, KeyKind, KeyReply, ViewEvent};

use super::text_input::ProgramTextInput;
use crate::host::{from_gesture_pointer, from_waft_key};
use crate::state::guest_views::GuestViewHandle;

/// Waft widget displaying one WaOS guest view and forwarding pointer, key, focus, and cursor.
pub struct ProgramCanvas {
    key: KeyRef,
    handle: GuestViewHandle,
    autofocus: bool,
}

impl ProgramCanvas {
    pub fn new(handle: GuestViewHandle) -> Self {
        let key: KeyRef = ValueKey::new(handle.view_id.0).into();
        Self {
            key,
            handle,
            autofocus: true,
        }
    }

    pub fn autofocus(mut self, autofocus: bool) -> Self {
        self.autofocus = autofocus;
        self
    }
}

impl fmt::Debug for ProgramCanvas {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProgramCanvas")
            .field("view_id", &self.handle.view_id)
            .finish()
    }
}

impl StatefulWidget for ProgramCanvas {
    type State = ProgramCanvasState;

    fn key(&self) -> Option<&KeyRef> {
        Some(&self.key)
    }

    fn create_state(&self) -> ProgramCanvasState {
        ProgramCanvasState {
            state: StateData::new(),
            focus: None,
            held_modifiers: BTreeMap::new(),
            text_input: None,
        }
    }
}

pub struct ProgramCanvasState {
    state: StateData<ProgramCanvas>,
    focus: Option<Ref<FocusNode>>,
    /// Modifier keys `(physical_usage -> logical_key_id)` last reported as held to this guest.
    held_modifiers: BTreeMap<u64, u64>,
    text_input: Option<Ref<ProgramTextInput>>,
}

impl ProgramCanvasState {
    fn sync_modifiers(self: Handle<Self>, app: &mut App, skip_physical: Option<u64>) {
        let live = current_hardware_modifiers(app);
        let prev = app.get(self).held_modifiers.clone();
        if prev == live {
            return;
        }

        let tx = self.widget(app).handle.events_tx.clone();
        for (&physical, &logical) in &prev {
            if Some(physical) != skip_physical && !live.contains_key(&physical) {
                let _ = tx.send(ViewEvent::Key(KeyInput::unheard(synthesized_key(
                    KeyKind::Up,
                    physical,
                    logical,
                ))));
            }
        }
        for (&physical, &logical) in &live {
            if Some(physical) != skip_physical && !prev.contains_key(&physical) {
                let _ = tx.send(ViewEvent::Key(KeyInput::unheard(synthesized_key(
                    KeyKind::Down,
                    physical,
                    logical,
                ))));
            }
        }
        app.get_mut(self).held_modifiers = live;
    }

    fn send_pointer(self: Handle<Self>, app: &mut App, event: WaftPointerEvent) {
        self.sync_modifiers(app, None);
        if let Some(mut ev) = from_gesture_pointer(&event) {
            let handle = &self.widget(app).handle;
            let raw = std::time::Duration::from_nanos(ev.timestamp_ns);
            ev.timestamp_ns = handle
                .pointer_clock
                .to_host_nanos(raw, handle.clock.now_nanos());
            let _ = handle.events_tx.send(ViewEvent::Pointer(ev));
        }
    }

    fn deliver_key(self: Handle<Self>, app: &mut App, waft_key: KeyData) -> KeyEventResult {
        if !self.widget(app).handle.events_taken.load(Ordering::Acquire) {
            return KeyEventResult::Ignored;
        }
        let mut key = from_waft_key(waft_key.clone());
        {
            let handle = &self.widget(app).handle;
            key.timestamp_ns = handle
                .key_clock
                .to_host_nanos(waft_key.time_stamp, handle.clock.now_nanos());
        }
        let skip = is_modifier_logical(key.logical).then_some(key.physical);
        self.sync_modifiers(app, skip);
        if is_modifier_logical(key.logical) {
            let held = &mut app.get_mut(self).held_modifiers;
            if key.kind == KeyKind::Up {
                held.remove(&key.physical);
            } else {
                held.insert(key.physical, key.logical);
            }
        }
        let (reply, handled) = KeyReply::awaited();
        let _ = self
            .widget(app)
            .handle
            .events_tx
            .send(ViewEvent::Key(KeyInput::new(key, reply)));
        offer_to_menu_bar_if_left(app, waft_key, handled);
        KeyEventResult::Handled
    }

    fn send_focus(self: Handle<Self>, app: &mut App, is_focused: bool) {
        if is_focused {
            self.sync_modifiers(app, None);
        } else {
            app.get_mut(self).held_modifiers.clear();
        }
        let _ = self
            .widget(app)
            .handle
            .events_tx
            .send(ViewEvent::Focus(is_focused));
    }

    fn take_focus(self: Handle<Self>, app: &mut App) {
        if let Some(focus) = app.get(self).focus.as_ref().map(|r| r.handle()) {
            focus.request_focus(app, None);
        }
    }
}

impl State for ProgramCanvasState {
    type Widget = ProgramCanvas;
    state_accessors!();

    fn init_state(self: Handle<Self>, app: &mut App) {
        let focus = FocusNode::new(app);
        let handle = self.widget(app).handle.clone();
        let text_input = handle
            .text_input_rx
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()
            .map(|rx| {
                ProgramTextInput::open(
                    app,
                    handle.view_id,
                    handle.events_tx,
                    handle.metrics,
                    rx,
                    self.context(app),
                )
            });
        let st = app.get_mut(self);
        st.focus = Some(focus);
        st.text_input = text_input;
    }

    fn dispose(self: Handle<Self>, app: &mut App) {
        let (focus, text_input) = {
            let st = app.get_mut(self);
            (st.focus.take(), st.text_input.take())
        };
        if let Some(text_input) = text_input {
            text_input.close(app);
        }
        if let Some(focus) = focus {
            focus.dispose(app);
        }
    }

    fn build(self: Handle<Self>, app: &mut App, _context: BuildContext) -> WidgetRef {
        let handle = self.widget(app).handle.clone();
        let focus = app
            .get(self)
            .focus
            .as_ref()
            .expect("init_state initializes FocusNode")
            .erase();

        let picture = CompositionLayerView::new(handle.layer).into_widget();
        let pointer = PointerListener::new()
            .on_pointer_down(Rc::new(move |app, event| {
                self.take_focus(app);
                self.send_pointer(app, WaftPointerEvent::Down(event));
            }))
            .on_pointer_move(Rc::new(move |app, event| {
                self.send_pointer(app, WaftPointerEvent::Move(event));
            }))
            .on_pointer_up(Rc::new(move |app, event| {
                self.send_pointer(app, WaftPointerEvent::Up(event));
            }))
            .on_pointer_hover(Rc::new(move |app, event| {
                self.send_pointer(app, WaftPointerEvent::Hover(event));
            }))
            .on_pointer_cancel(Rc::new(move |app, event| {
                self.send_pointer(app, WaftPointerEvent::Cancel(event));
            }))
            .on_pointer_signal(Rc::new(move |app, event| {
                self.send_pointer(app, event);
            }))
            .on_pointer_pan_zoom_start(Rc::new(move |app, event| {
                self.send_pointer(app, WaftPointerEvent::PanZoomStart(event));
            }))
            .on_pointer_pan_zoom_update(Rc::new(move |app, event| {
                self.send_pointer(app, WaftPointerEvent::PanZoomUpdate(event));
            }))
            .on_pointer_pan_zoom_end(Rc::new(move |app, event| {
                self.send_pointer(app, WaftPointerEvent::PanZoomEnd(event));
            }))
            .child(picture);

        let autofocus = self.widget(app).autofocus;
        let focused = Focus::new(pointer)
            .focus_node(focus)
            .autofocus(autofocus)
            .on_focus_change(move |app, is_focused| {
                self.send_focus(app, is_focused);
            })
            .on_key_event(Rc::new(move |app, _node, event| {
                self.deliver_key(app, event.to_key_data())
            }));

        MouseRegion::new()
            .cursor(handle.cursor.into())
            .on_enter(Rc::new(move |app, event| {
                self.send_pointer(app, WaftPointerEvent::Enter(event));
            }))
            .on_exit(Rc::new(move |app, event| {
                self.send_pointer(app, WaftPointerEvent::Exit(event));
            }))
            .child(focused)
            .into_widget()
    }
}

fn current_hardware_modifiers(app: &mut App) -> BTreeMap<u64, u64> {
    let keyboard = HardwareKeyboard::instance(app);
    keyboard
        .physical_keys_pressed(app)
        .into_iter()
        .filter_map(|physical| {
            let logical = keyboard.look_up_layout(app, physical)?;
            is_modifier_logical(logical.key_id).then_some((physical.usb_hid_usage, logical.key_id))
        })
        .collect()
}

/// Offers a non-release key the guest did not handle back to the platform menu bar
/// (e.g. macOS `Cmd+Q`, `Cmd+H`, `Cmd+M`), using the original `NSEvent` kept by Waft.
fn offer_to_menu_bar_if_left(app: &mut App, key: KeyData, reply: KeyHandledFuture) {
    if key.event_type == KeyEventType::Up || key.synthesized {
        return;
    }
    app.spawn(async move |cx| {
        if reply.await {
            return;
        }
        cx.update(|app| {
            if let Some(menu_bar) = app.platform().menu_bar() {
                menu_bar.perform_key_equivalent(&key);
            }
        });
    });
}

fn is_modifier_logical(key_id: u64) -> bool {
    matches!(
        key_id,
        id if id == LogicalKeyboardKey::CONTROL_LEFT.key_id
            || id == LogicalKeyboardKey::CONTROL_RIGHT.key_id
            || id == LogicalKeyboardKey::SHIFT_LEFT.key_id
            || id == LogicalKeyboardKey::SHIFT_RIGHT.key_id
            || id == LogicalKeyboardKey::ALT_LEFT.key_id
            || id == LogicalKeyboardKey::ALT_RIGHT.key_id
            || id == LogicalKeyboardKey::META_LEFT.key_id
            || id == LogicalKeyboardKey::META_RIGHT.key_id
    )
}

fn synthesized_key(kind: KeyKind, physical: u64, logical: u64) -> KeyEvent {
    KeyEvent {
        timestamp_ns: 0,
        kind,
        physical,
        logical,
        character: None,
        synthesized: true,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use tokio::sync::mpsc;
    use waft::testing::{WidgetTester, find};
    use waft::ui::{TargetPlatform, ViewId};
    use waft_embedder::{CompositionLayer, HardwareBuffer, LayerPicture, Placement};
    use waft_services::{LogicalKeyboardKey, PhysicalKeyboardKey, SystemMouseCursors};
    use waft_test::{TestPlatform, TestView};
    use waos_cap_views::{KeyKind, PointerPhase};

    use super::*;

    struct DummyLayer;

    impl CompositionLayer for DummyLayer {
        fn present(
            &self,
            _buffer: Arc<dyn HardwareBuffer>,
            _children: Vec<(Arc<dyn CompositionLayer>, Placement)>,
            released: Box<dyn FnOnce() + Send + Sync>,
        ) {
            released();
        }

        fn current_picture(&self) -> Option<LayerPicture> {
            None
        }
    }

    #[test]
    fn forwards_pointer_tap_and_key_events_to_guest_channel() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let handle = GuestViewHandle {
            view_id: ViewId(1),
            layer: Arc::new(DummyLayer),
            cursor: SystemMouseCursors::BASIC,
            events_tx: tx,
            events_taken: Arc::new(std::sync::atomic::AtomicBool::new(true)),
            metrics: Arc::new(std::sync::Mutex::new(waos_cap_views::ViewMetrics::default())),
            text_input_rx: Arc::new(std::sync::Mutex::new(None)),
            clock: Arc::new(waos_cap_clocks::HostClock::new()),
            pointer_clock: Arc::new(crate::host::EventClock::new()),
            key_clock: Arc::new(crate::host::EventClock::new()),
        };

        let mut tester = WidgetTester::with_view(
            TestPlatform::new().on(TargetPlatform::MacOS),
            TestView::new(320.0, 240.0),
        );
        tester.pump_widget(ProgramCanvas::new(handle));
        tester.pump();

        tester.tap(find::by_type::<ProgramCanvas>());
        tester.send_key_down_event(PhysicalKeyboardKey::KEY_A, LogicalKeyboardKey::KEY_A);
        tester.send_key_up_event(PhysicalKeyboardKey::KEY_A, LogicalKeyboardKey::KEY_A);
        tester.pump();

        let mut events = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            events.push(ev);
        }

        assert!(
            events
                .iter()
                .any(|e| matches!(e, ViewEvent::Pointer(p) if p.phase == PointerPhase::Down)),
            "expected pointer down in {events:?}"
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, ViewEvent::Pointer(p) if p.phase == PointerPhase::Up)),
            "expected pointer up in {events:?}"
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, ViewEvent::Key(k) if k.event.kind == KeyKind::Down)),
            "expected key down in {events:?}"
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, ViewEvent::Key(k) if k.event.kind == KeyKind::Up)),
            "expected key up in {events:?}"
        );
    }

    #[test]
    fn ignores_keys_when_guest_has_not_subscribed_to_events() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let handle = GuestViewHandle {
            view_id: ViewId(2),
            layer: Arc::new(DummyLayer),
            cursor: SystemMouseCursors::BASIC,
            events_tx: tx,
            events_taken: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            metrics: Arc::new(std::sync::Mutex::new(waos_cap_views::ViewMetrics::default())),
            text_input_rx: Arc::new(std::sync::Mutex::new(None)),
            clock: Arc::new(waos_cap_clocks::HostClock::new()),
            pointer_clock: Arc::new(crate::host::EventClock::new()),
            key_clock: Arc::new(crate::host::EventClock::new()),
        };

        let mut tester = WidgetTester::with_view(
            TestPlatform::new().on(TargetPlatform::MacOS),
            TestView::new(320.0, 240.0),
        );
        tester.pump_widget(ProgramCanvas::new(handle));
        tester.pump();

        tester.tap(find::by_type::<ProgramCanvas>());
        tester.send_key_down_event(PhysicalKeyboardKey::KEY_A, LogicalKeyboardKey::KEY_A);
        tester.pump();

        let mut key_events = 0;
        while let Ok(ev) = rx.try_recv() {
            if matches!(ev, ViewEvent::Key(_)) {
                key_events += 1;
            }
        }
        assert_eq!(key_events, 0, "unsubscribed view should not receive keys");
    }
}
