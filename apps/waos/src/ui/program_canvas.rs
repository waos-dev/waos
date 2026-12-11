//! Guest GPU canvas widget (`ProgramCanvas`) rendered inside Waft via [`CompositionLayerView`].
//!
//! Wraps a guest's hardware-composited [`CompositionLayer`] with Waft's standard `MouseRegion`,
//! `Focus`, and pointer `Listener`, so guest apps work identically in independent windows
//! (Coherence) and when composed inside a larger shell container.

use std::fmt;
use std::rc::Rc;

use waft::{
    App, BuildContext, CompositionLayerView, Focus, FocusNode, FocusNodeLeaf, Handle, IntoWidget,
    KeyEventResult, KeyRef, MouseRegion, PointerEvent as WaftPointerEvent, Ref, State, StateData,
    StatefulWidget, ValueKey, WidgetRef, state_accessors,
};
use waft_widgets::Listener as PointerListener;
use waos_cap_views::ViewEvent;

use crate::host::{from_gesture_pointer, from_waft_key};
use crate::state::guest_views::GuestViewHandle;

/// Waft widget displaying one WaOS guest view and forwarding pointer, key, focus, and cursor.
pub struct ProgramCanvas {
    key: KeyRef,
    handle: GuestViewHandle,
}

impl ProgramCanvas {
    pub fn new(handle: GuestViewHandle) -> Self {
        let key: KeyRef = ValueKey::new(handle.view_id.0).into();
        Self { key, handle }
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
        }
    }
}

pub struct ProgramCanvasState {
    state: StateData<ProgramCanvas>,
    focus: Option<Ref<FocusNode>>,
}

impl ProgramCanvasState {
    fn send_pointer(self: Handle<Self>, app: &App, event: WaftPointerEvent) {
        if let Some(ev) = from_gesture_pointer(&event) {
            let _ = self
                .widget(app)
                .handle
                .events_tx
                .send(ViewEvent::Pointer(ev));
        }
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
        app.get_mut(self).focus = Some(focus);
    }

    fn dispose(self: Handle<Self>, app: &mut App) {
        if let Some(focus) = app.get_mut(self).focus.take() {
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
            .child(picture);

        let focus_tx = handle.events_tx.clone();
        let key_tx = handle.events_tx;
        let focused = Focus::new(pointer)
            .focus_node(focus)
            .autofocus(true)
            .on_focus_change(move |_app, is_focused| {
                let _ = focus_tx.send(ViewEvent::Focus(is_focused));
            })
            .on_key_event(Rc::new(move |_app, _node, event| {
                let _ = key_tx.send(ViewEvent::Key(from_waft_key(event.to_key_data())));
                KeyEventResult::Handled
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
                .any(|e| matches!(e, ViewEvent::Key(k) if k.kind == KeyKind::Down)),
            "expected key down in {events:?}"
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, ViewEvent::Key(k) if k.kind == KeyKind::Up)),
            "expected key up in {events:?}"
        );
    }
}
