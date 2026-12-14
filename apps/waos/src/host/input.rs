//! Per-view guest input router owning all host-to-guest input protocol state.
//!
//! Keeps durable protocol state (opaque pointer IDs, active contacts, held modifiers, timestamp
//! calibration) attached to the logical guest view rather than to a disposable UI widget mount.
//! That guarantees consistent contact/modifier lifecycles across widget remounts, multiple windows
//! of the same app, and future synthetic injection.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use waft::PointerEvent as WaftPointerEvent;
use waft_embedder::KeyData;
use waft_services::LogicalKeyboardKey;
use waos_cap_clocks::{HostClock, MonotonicClock};
use waos_cap_views::{
    Delta2D, GesturePhase, KeyEvent, KeyHandledFuture, KeyInput, KeyKind, KeyReply, PinchEvent,
    PointerContact, PointerDeviceKind, PointerEvent, PointerPhase, RotateEvent, ScrollDelta,
    ScrollEvent, ScrollSource, TextEditingValue, TextInputAction, ViewEvent, ViewEventSender,
};

use super::convert::{
    EventClock, from_gesture_pointer, from_momentum_phase, from_waft_device_kind, from_waft_key,
};

/// Stable `device_id` reported for all touchscreen contacts (individual fingers use `pointer_id`).
const TOUCHSCREEN_DEVICE_ID: u32 = 0;

/// Raw device token reserved for synthetic mouse events injected via `ext.waos.input` so they
/// allocate a distinct app-scoped opaque `u32` ID and never collide with physical pointers.
const SYNTHETIC_MOUSE_DEVICE: i64 = i64::MIN;

/// Shared monotonic host clock and timestamp rebasing domains for pointer and key events.
pub struct InputClocks {
    host: Arc<HostClock>,
    pointer: EventClock,
    key: EventClock,
}

impl InputClocks {
    pub fn new(host: Arc<HostClock>) -> Self {
        Self {
            host,
            pointer: EventClock::new(),
            key: EventClock::new(),
        }
    }

    pub fn now_nanos(&self) -> u64 {
        self.host.now_nanos()
    }

    fn pointer_nanos(&self, raw: Duration) -> u64 {
        self.pointer.to_host_nanos(raw, self.host.now_nanos())
    }

    fn key_nanos(&self, raw: Duration) -> u64 {
        self.key.to_host_nanos(raw, self.host.now_nanos())
    }
}

/// App-scoped allocator translating raw platform device/contact tokens (such as 64-bit iOS
/// `UITouch*` heap pointers) into opaque, collision-free `u32` pointer IDs.
///
/// Scoped per receiving app rather than per view so multi-window guests whose framework shares a
/// single pointer converter (e.g., Waft's `PointerDataPacketConverter`) never collide on ID `1`.
#[derive(Default)]
pub struct PointerIdAllocator {
    inner: Mutex<PointerIdTable>,
}

#[derive(Default)]
struct PointerIdTable {
    next_id: u32,
    active: HashMap<(PointerDeviceKind, i64), u32>,
}

impl PointerIdAllocator {
    pub fn new() -> Self {
        Self::default()
    }

    /// Resolves `(kind, raw_device)` to an opaque non-zero `u32`, releasing transient touch
    /// contacts once their `Up` / `Cancel` event completes.
    pub fn resolve(&self, kind: PointerDeviceKind, raw_device: i64, phase: PointerPhase) -> u32 {
        let mut table = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let key = (kind, raw_device);
        let id = if let Some(&existing) = table.active.get(&key) {
            existing
        } else {
            let mut candidate = table.next_id.max(1);
            while table.active.values().any(|&v| v == candidate) {
                candidate = candidate.wrapping_add(1).max(1);
            }
            table.next_id = candidate.wrapping_add(1).max(1);
            table.active.insert(key, candidate);
            candidate
        };
        if kind == PointerDeviceKind::Touch
            && matches!(phase, PointerPhase::Up | PointerPhase::Cancel)
        {
            table.active.remove(&key);
        }
        id
    }

    /// Releases an opaque touch contact ID after a synthesized cancel.
    fn release_touch(&self, pointer_id: u32) {
        let mut table = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        table
            .active
            .retain(|&(kind, _), &mut id| !(kind == PointerDeviceKind::Touch && id == pointer_id));
    }
}

#[derive(Clone, Copy)]
struct ActiveContact {
    device_kind: PointerDeviceKind,
    device_id: u32,
    x: f64,
    y: f64,
}

/// Per-view trackpad gesture state converting Waft's cumulative `PanZoomUpdate` scale/rotation
/// into step deltas for `wasdk:views@0.2.0`'s independent `Scroll`, `Pinch`, and `Rotate` events.
struct TrackpadGestureState {
    prev_scale: f64,
    prev_rotation: f64,
    pinch_started: bool,
    rotate_started: bool,
}

impl Default for TrackpadGestureState {
    fn default() -> Self {
        Self {
            prev_scale: 1.0,
            prev_rotation: 0.0,
            pinch_started: false,
            rotate_started: false,
        }
    }
}

#[derive(Default)]
struct RouterState {
    /// Modifier keys `(physical_usage -> logical_key_id)` currently believed held by the guest.
    held_modifiers: BTreeMap<u64, u64>,
    /// Contacts that received `Down` on this view without a matching `Up` or `Cancel`.
    active_contacts: HashMap<u32, ActiveContact>,
    /// Active trackpad pan/pinch/rotate gesture tracking.
    trackpad: TrackpadGestureState,
    /// When `true`, physical user pointer/key/IME events from the host canvas are ignored while
    /// synthetic `inject_*` automation input continues to work.
    ignore_physical_input: bool,
    /// Authoritative host-reported focus state (independent of any active `focus_override`).
    physical_focused: bool,
    /// Optional CDP-style focus emulation override (`None` follows `physical_focused`).
    focus_override: Option<bool>,
}

impl RouterState {
    fn effective_focused(&self) -> bool {
        self.focus_override.unwrap_or(self.physical_focused)
    }
}

/// Authoritative per-view input router converting host input into WaOS [`ViewEvent`]s.
pub struct InputRouter {
    events_tx: ViewEventSender,
    events_taken: Arc<AtomicBool>,
    clocks: Arc<InputClocks>,
    pointer_ids: Arc<PointerIdAllocator>,
    state: Mutex<RouterState>,
}

impl InputRouter {
    pub fn new(
        events_tx: ViewEventSender,
        events_taken: Arc<AtomicBool>,
        clocks: Arc<InputClocks>,
        pointer_ids: Arc<PointerIdAllocator>,
    ) -> Self {
        Self::with_initial_focus(events_tx, events_taken, clocks, pointer_ids, false)
    }

    pub fn with_initial_focus(
        events_tx: ViewEventSender,
        events_taken: Arc<AtomicBool>,
        clocks: Arc<InputClocks>,
        pointer_ids: Arc<PointerIdAllocator>,
        initial_focused: bool,
    ) -> Self {
        Self {
            events_tx,
            events_taken,
            clocks,
            pointer_ids,
            state: Mutex::new(RouterState {
                physical_focused: initial_focused,
                ..RouterState::default()
            }),
        }
    }

    pub fn ignore_physical_input(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .ignore_physical_input
    }

    /// Enables or disables physical user input filtering (CDP `Input.setIgnoreInputEvents`).
    ///
    /// Enabling cancels any in-flight physical contacts and releases held physical modifiers so
    /// partial drags or chords never stick while synthetic CLI input drives the view.
    pub fn set_ignore_physical_input(&self, ignore: bool) {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if state.ignore_physical_input == ignore {
            return;
        }
        state.ignore_physical_input = ignore;
        if ignore {
            self.detach_locked(&mut state);
        }
    }

    pub fn focus_override(&self) -> Option<bool> {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .focus_override
    }

    /// Returns the effective focus state presented to the guest (`focus_override` if set,
    /// otherwise the host's physical focus).
    pub fn is_focused(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .effective_focused()
    }

    /// Updates the host-tracked physical focus flag without emitting a `ViewEvent::Focus` (used
    /// by `ViewRegistry` focus bookkeeping outside canvas `on_focus_change`).
    pub fn set_physical_focused(&self, focused: bool) {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .physical_focused = focused;
    }

    /// Overrides the focus state presented to the guest (CDP `Emulation.setFocusEmulationEnabled`).
    ///
    /// Emits `ViewEvent::Focus` whenever the effective focus state transitions, and restores the
    /// true physical focus state when cleared back to `None`.
    pub fn set_focus_override(&self, override_focused: Option<bool>) {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let before = state.effective_focused();
        state.focus_override = override_focused;
        let after = state.effective_focused();
        if before != after {
            if !after {
                self.release_held_modifiers(&mut state);
            }
            let _ = self.events_tx.send(ViewEvent::Focus(after));
        }
    }

    /// Reconciles unseen modifier changes and delivers one Waft pointer/scroll/gesture event to
    /// the guest.
    pub fn pointer(&self, event: &WaftPointerEvent, live_modifiers: &BTreeMap<u64, u64>) {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if state.ignore_physical_input {
            return;
        }
        self.reconcile_modifiers(&mut state, live_modifiers, None);
        let timestamp_ns = self.clocks.pointer_nanos(event.time_stamp());

        match event {
            WaftPointerEvent::Scroll(e) => {
                let pos = e.local_position();
                let _ = self.events_tx.send(ViewEvent::Scroll(ScrollEvent {
                    x: pos.dx(),
                    y: pos.dy(),
                    delta: ScrollDelta::Pixels(Delta2D {
                        x: e.scroll_delta.dx(),
                        y: e.scroll_delta.dy(),
                    }),
                    source: ScrollSource::Wheel,
                    phase: GesturePhase::None,
                    timestamp_ns,
                }));
            }
            WaftPointerEvent::ScrollMomentum(e) => {
                let pos = e.local_position();
                let _ = self.events_tx.send(ViewEvent::Scroll(ScrollEvent {
                    x: pos.dx(),
                    y: pos.dy(),
                    delta: ScrollDelta::Pixels(Delta2D {
                        x: e.scroll_delta.dx(),
                        y: e.scroll_delta.dy(),
                    }),
                    source: ScrollSource::Momentum,
                    phase: from_momentum_phase(e.phase),
                    timestamp_ns,
                }));
            }
            WaftPointerEvent::ScrollInertiaCancel(_) => {
                let _ = self.events_tx.send(ViewEvent::ScrollInertiaCancel);
            }
            WaftPointerEvent::Scale(e) => {
                let pos = e.local_position();
                let _ = self.events_tx.send(ViewEvent::Pinch(PinchEvent {
                    x: pos.dx(),
                    y: pos.dy(),
                    delta: e.scale - 1.0,
                    phase: GesturePhase::None,
                    timestamp_ns,
                }));
            }
            WaftPointerEvent::PanZoomStart(e) => {
                state.trackpad = TrackpadGestureState::default();
                let pos = e.local_position();
                let _ = self.events_tx.send(ViewEvent::Scroll(ScrollEvent {
                    x: pos.dx(),
                    y: pos.dy(),
                    delta: ScrollDelta::Pixels(Delta2D::default()),
                    source: ScrollSource::Trackpad,
                    phase: GesturePhase::Started,
                    timestamp_ns,
                }));
            }
            WaftPointerEvent::PanZoomUpdate(e) => {
                self.dispatch_pan_zoom_update(&mut state.trackpad, e, timestamp_ns);
            }
            WaftPointerEvent::PanZoomEnd(e) => {
                self.dispatch_pan_zoom_end(&mut state.trackpad, e, timestamp_ns);
            }
            _ => {
                let kind = from_waft_device_kind(event.kind());
                let phase = match event {
                    WaftPointerEvent::Down(_) => PointerPhase::Down,
                    WaftPointerEvent::Up(_) => PointerPhase::Up,
                    WaftPointerEvent::Cancel(_) => PointerPhase::Cancel,
                    _ => PointerPhase::Move,
                };
                let pointer_id = self.pointer_ids.resolve(kind, event.device(), phase);
                let device_id = if kind == PointerDeviceKind::Touch {
                    TOUCHSCREEN_DEVICE_ID
                } else {
                    pointer_id
                };
                let Some(mut guest_event) = from_gesture_pointer(event, device_id, pointer_id)
                else {
                    return;
                };
                guest_event.timestamp_ns = timestamp_ns;
                update_active_contacts(&mut state.active_contacts, &guest_event);
                let _ = self.events_tx.send(ViewEvent::Pointer(guest_event));
            }
        }
    }

    fn dispatch_pan_zoom_update(
        &self,
        trackpad: &mut TrackpadGestureState,
        e: &waft::PointerPanZoomUpdateEvent,
        timestamp_ns: u64,
    ) {
        let pos = e.local_position();
        let pan = e.local_pan_delta();
        if pan.dx() != 0.0 || pan.dy() != 0.0 {
            let _ = self.events_tx.send(ViewEvent::Scroll(ScrollEvent {
                x: pos.dx(),
                y: pos.dy(),
                // Flip pan-along-finger into viewport scroll (`+y` scrolls content up / viewport down).
                delta: ScrollDelta::Pixels(Delta2D {
                    x: -pan.dx(),
                    y: -pan.dy(),
                }),
                source: ScrollSource::Trackpad,
                phase: GesturePhase::Moved,
                timestamp_ns,
            }));
        }
        if e.scale != trackpad.prev_scale && trackpad.prev_scale > 0.0 && e.scale > 0.0 {
            let delta = (e.scale / trackpad.prev_scale) - 1.0;
            trackpad.prev_scale = e.scale;
            let phase = if std::mem::replace(&mut trackpad.pinch_started, true) {
                GesturePhase::Moved
            } else {
                GesturePhase::Started
            };
            let _ = self.events_tx.send(ViewEvent::Pinch(PinchEvent {
                x: pos.dx(),
                y: pos.dy(),
                delta,
                phase,
                timestamp_ns,
            }));
        }
        if e.rotation != trackpad.prev_rotation {
            let delta = e.rotation - trackpad.prev_rotation;
            trackpad.prev_rotation = e.rotation;
            let phase = if std::mem::replace(&mut trackpad.rotate_started, true) {
                GesturePhase::Moved
            } else {
                GesturePhase::Started
            };
            let _ = self.events_tx.send(ViewEvent::Rotate(RotateEvent {
                x: pos.dx(),
                y: pos.dy(),
                delta,
                phase,
                timestamp_ns,
            }));
        }
    }

    fn dispatch_pan_zoom_end(
        &self,
        trackpad: &mut TrackpadGestureState,
        e: &waft::PointerPanZoomEndEvent,
        timestamp_ns: u64,
    ) {
        let pos = e.local_position();
        let _ = self.events_tx.send(ViewEvent::Scroll(ScrollEvent {
            x: pos.dx(),
            y: pos.dy(),
            delta: ScrollDelta::Pixels(Delta2D::default()),
            source: ScrollSource::Trackpad,
            phase: GesturePhase::Ended,
            timestamp_ns,
        }));
        if trackpad.pinch_started {
            let _ = self.events_tx.send(ViewEvent::Pinch(PinchEvent {
                x: pos.dx(),
                y: pos.dy(),
                delta: 0.0,
                phase: GesturePhase::Ended,
                timestamp_ns,
            }));
        }
        if trackpad.rotate_started {
            let _ = self.events_tx.send(ViewEvent::Rotate(RotateEvent {
                x: pos.dx(),
                y: pos.dy(),
                delta: 0.0,
                phase: GesturePhase::Ended,
                timestamp_ns,
            }));
        }
        *trackpad = TrackpadGestureState::default();
    }

    /// Delivers a host key event to the guest and returns a future resolving to whether the guest
    /// handled it, or `None` if the guest has not subscribed to events.
    pub fn key(
        &self,
        data: KeyData,
        live_modifiers: &BTreeMap<u64, u64>,
    ) -> Option<KeyHandledFuture> {
        if !self.events_taken.load(Ordering::Acquire) {
            return None;
        }
        let raw_ts = data.time_stamp;
        let mut key = from_waft_key(data);
        key.timestamp_ns = self.clocks.key_nanos(raw_ts);

        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if state.ignore_physical_input {
            return None;
        }
        let skip = is_modifier_logical(key.logical).then_some(key.physical);
        self.reconcile_modifiers(&mut state, live_modifiers, skip);
        if is_modifier_logical(key.logical) {
            if key.kind == KeyKind::Up {
                state.held_modifiers.remove(&key.physical);
            } else {
                state.held_modifiers.insert(key.physical, key.logical);
            }
        }
        let (reply, handled) = KeyReply::awaited();
        let _ = self
            .events_tx
            .send(ViewEvent::Key(KeyInput::new(key, reply)));
        Some(handled)
    }

    /// Delivers a host focus transition, syncing held modifiers on focus gain and releasing any
    /// held modifiers before focus loss so every guest framework sees a consistent keyboard state.
    ///
    /// While `focus_override` is active, records `physical_focused` for later restoration without
    /// perturbing the emulated focus presented to the guest.
    pub fn focus(&self, focused: bool, live_modifiers: &BTreeMap<u64, u64>) {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        state.physical_focused = focused;
        if state.focus_override.is_some() {
            return;
        }
        if focused {
            if !state.ignore_physical_input {
                self.reconcile_modifiers(&mut state, live_modifiers, None);
            }
        } else {
            self.release_held_modifiers(&mut state);
        }
        let _ = self.events_tx.send(ViewEvent::Focus(focused));
    }

    /// Cancels all active pointer contacts and releases any held modifiers when the canvas
    /// detaches or the view is removed, preventing stuck touches or modifiers across remounts.
    pub fn detach(&self) {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        self.detach_locked(&mut state);
    }

    fn detach_locked(&self, state: &mut RouterState) {
        let now_ns = self.clocks.now_nanos();
        for (pointer_id, contact) in state.active_contacts.drain() {
            let _ = self.events_tx.send(ViewEvent::Pointer(PointerEvent {
                phase: PointerPhase::Cancel,
                device_kind: contact.device_kind,
                device_id: contact.device_id,
                pointer_id,
                x: contact.x,
                y: contact.y,
                buttons: 0,
                contact: PointerContact::default(),
                samples: Vec::new(),
                timestamp_ns: now_ns,
            }));
            if contact.device_kind == PointerDeviceKind::Touch {
                self.pointer_ids.release_touch(pointer_id);
            }
        }
        self.release_held_modifiers(state);
    }

    pub fn text_input_editing_value(&self, value: TextEditingValue) {
        if self.ignore_physical_input() {
            return;
        }
        let _ = self.events_tx.send(ViewEvent::TextInputEditingValue(value));
    }

    pub fn text_input_action(&self, action: TextInputAction) {
        if self.ignore_physical_input() {
            return;
        }
        let _ = self.events_tx.send(ViewEvent::TextInputAction(action));
    }

    pub fn text_input_closed(&self) {
        if self.ignore_physical_input() {
            return;
        }
        let _ = self.events_tx.send(ViewEvent::TextInputClosed);
    }

    /// Injects a synthetic mouse pointer event through the same app-scoped pointer ID allocator,
    /// contact tracker, and host clock domain as physical input. Returns `false` if the stream is
    /// closed.
    pub fn inject_pointer(&self, phase: PointerPhase, x: f64, y: f64, buttons: u32) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let pointer_id =
            self.pointer_ids
                .resolve(PointerDeviceKind::Mouse, SYNTHETIC_MOUSE_DEVICE, phase);
        let event = PointerEvent {
            phase,
            device_kind: PointerDeviceKind::Mouse,
            device_id: pointer_id,
            pointer_id,
            x,
            y,
            buttons,
            contact: PointerContact::default(),
            samples: Vec::new(),
            timestamp_ns: self.clocks.now_nanos(),
        };
        update_active_contacts(&mut state.active_contacts, &event);
        self.events_tx.send(ViewEvent::Pointer(event)).is_ok()
    }

    /// Injects a synthetic wheel scroll event at `(x, y)` in logical points.
    pub fn inject_scroll(&self, x: f64, y: f64, dx: f64, dy: f64) -> bool {
        self.events_tx
            .send(ViewEvent::Scroll(ScrollEvent {
                x,
                y,
                delta: ScrollDelta::Pixels(Delta2D { x: dx, y: dy }),
                source: ScrollSource::Wheel,
                phase: GesturePhase::None,
                timestamp_ns: self.clocks.now_nanos(),
            }))
            .is_ok()
    }

    /// Injects a key tap (`Down` followed by `Up`) through this view's input router, keeping
    /// modifier tracking and monotonic host timestamps consistent. Returns `false` if the stream
    /// is closed.
    pub fn inject_key_tap(
        &self,
        physical: u64,
        logical: u64,
        character: Option<String>,
        synthesized: bool,
    ) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let down_ts = self.clocks.now_nanos();
        if self
            .events_tx
            .send(ViewEvent::Key(KeyInput::unheard(KeyEvent {
                kind: KeyKind::Down,
                physical,
                logical,
                character,
                synthesized,
                timestamp_ns: down_ts,
            })))
            .is_err()
        {
            return false;
        }
        let up_ts = self.clocks.now_nanos().max(down_ts);
        let ok = self
            .events_tx
            .send(ViewEvent::Key(KeyInput::unheard(KeyEvent {
                kind: KeyKind::Up,
                physical,
                logical,
                character: None,
                synthesized,
                timestamp_ns: up_ts,
            })))
            .is_ok();
        if is_modifier_logical(logical) {
            state.held_modifiers.remove(&physical);
        }
        ok
    }

    fn reconcile_modifiers(
        &self,
        state: &mut RouterState,
        live: &BTreeMap<u64, u64>,
        skip_physical: Option<u64>,
    ) {
        if state.held_modifiers.is_empty() && live.is_empty() {
            return;
        }
        if state.held_modifiers == *live {
            return;
        }
        let now_ns = self.clocks.now_nanos();
        for (&physical, &logical) in &state.held_modifiers {
            if Some(physical) != skip_physical && !live.contains_key(&physical) {
                let _ = self
                    .events_tx
                    .send(ViewEvent::Key(KeyInput::unheard(synthesized_key(
                        KeyKind::Up,
                        physical,
                        logical,
                        now_ns,
                    ))));
            }
        }
        for (&physical, &logical) in live {
            if Some(physical) != skip_physical && !state.held_modifiers.contains_key(&physical) {
                let _ = self
                    .events_tx
                    .send(ViewEvent::Key(KeyInput::unheard(synthesized_key(
                        KeyKind::Down,
                        physical,
                        logical,
                        now_ns,
                    ))));
            }
        }
        state.held_modifiers.clone_from(live);
    }

    fn release_held_modifiers(&self, state: &mut RouterState) {
        if state.held_modifiers.is_empty() {
            return;
        }
        let now_ns = self.clocks.now_nanos();
        for (physical, logical) in std::mem::take(&mut state.held_modifiers) {
            let _ = self
                .events_tx
                .send(ViewEvent::Key(KeyInput::unheard(synthesized_key(
                    KeyKind::Up,
                    physical,
                    logical,
                    now_ns,
                ))));
        }
    }
}

fn update_active_contacts(active: &mut HashMap<u32, ActiveContact>, event: &PointerEvent) {
    match event.phase {
        PointerPhase::Down => {
            active.insert(
                event.pointer_id,
                ActiveContact {
                    device_kind: event.device_kind,
                    device_id: event.device_id,
                    x: event.x,
                    y: event.y,
                },
            );
        }
        PointerPhase::Move => {
            if let Some(contact) = active.get_mut(&event.pointer_id) {
                contact.x = event.x;
                contact.y = event.y;
            }
        }
        PointerPhase::Up | PointerPhase::Cancel => {
            active.remove(&event.pointer_id);
        }
        _ => {}
    }
}

pub(crate) fn is_modifier_logical(key_id: u64) -> bool {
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

fn synthesized_key(kind: KeyKind, physical: u64, logical: u64, timestamp_ns: u64) -> KeyEvent {
    KeyEvent {
        timestamp_ns,
        kind,
        physical,
        logical,
        character: None,
        synthesized: true,
    }
}

#[cfg(test)]
mod tests {
    use waft::{Offset, PointerDownEvent};
    use waft_embedder::{KeyEventType, PointerDeviceKind as WaftKind};
    use waft_services::PhysicalKeyboardKey;

    use waos_cap_views::{ViewEventReceiver, view_event_channel};

    use super::*;

    fn test_router(
        taken: bool,
        alloc: Arc<PointerIdAllocator>,
    ) -> (InputRouter, ViewEventReceiver) {
        let (tx, rx) = view_event_channel();
        let clocks = Arc::new(InputClocks::new(Arc::new(HostClock::new())));
        let router = InputRouter::new(tx, Arc::new(AtomicBool::new(taken)), clocks, alloc);
        (router, rx)
    }

    #[test]
    fn pointer_id_allocator_prevents_collisions_across_views_and_raw_addresses() {
        let alloc = PointerIdAllocator::new();
        // Two 64-bit UITouch addresses sharing the same low 32 bits must get distinct opaque IDs.
        let touch_a = alloc.resolve(
            PointerDeviceKind::Touch,
            0x0001_0000_1234_5678,
            PointerPhase::Down,
        );
        let touch_b = alloc.resolve(
            PointerDeviceKind::Touch,
            0x0002_0000_1234_5678,
            PointerPhase::Down,
        );
        assert_ne!(touch_a, touch_b);
        assert_ne!(touch_a, 0x1234_5678);

        // Same touch keeps its ID during Move and Up, then releases its entry.
        assert_eq!(
            alloc.resolve(
                PointerDeviceKind::Touch,
                0x0001_0000_1234_5678,
                PointerPhase::Move
            ),
            touch_a
        );
        assert_eq!(
            alloc.resolve(
                PointerDeviceKind::Touch,
                0x0001_0000_1234_5678,
                PointerPhase::Up
            ),
            touch_a
        );
        let touch_c = alloc.resolve(
            PointerDeviceKind::Touch,
            0x0001_0000_1234_5678,
            PointerPhase::Down,
        );
        assert_ne!(touch_c, touch_a);

        // Mouse device stays stable across events.
        let mouse = alloc.resolve(PointerDeviceKind::Mouse, 0, PointerPhase::Move);
        assert_eq!(
            alloc.resolve(PointerDeviceKind::Mouse, 0, PointerPhase::Down),
            mouse
        );
    }

    #[test]
    fn detach_cancels_active_contacts_and_releases_held_modifiers() {
        let alloc = Arc::new(PointerIdAllocator::new());
        let (router, mut rx) = test_router(true, alloc);

        let shift_phys = PhysicalKeyboardKey::SHIFT_LEFT.usb_hid_usage;
        let shift_log = LogicalKeyboardKey::SHIFT_LEFT.key_id;
        let mods = BTreeMap::from([(shift_phys, shift_log)]);

        let down = WaftPointerEvent::Down(PointerDownEvent {
            time_stamp: Duration::from_millis(10),
            pointer: 1,
            kind: WaftKind::Touch,
            device: 0x0001_dead_beef,
            position: Offset::new(40.0, 50.0),
            buttons: 1,
            ..Default::default()
        });
        router.pointer(&down, &mods);

        // Drain initial Shift Down + Pointer Down.
        assert!(matches!(
            rx.try_recv(),
            Some(ViewEvent::Key(k)) if k.event.kind == KeyKind::Down && k.event.logical == shift_log
        ));
        let assigned_id = match rx.try_recv() {
            Some(ViewEvent::Pointer(p)) if p.phase == PointerPhase::Down => p.pointer_id,
            other => panic!("expected Pointer Down, got {other:?}"),
        };

        // Detaching must cancel the active touch and release Shift.
        router.detach();
        assert!(matches!(
            rx.try_recv(),
            Some(ViewEvent::Pointer(p)) if p.phase == PointerPhase::Cancel && p.pointer_id == assigned_id
        ));
        assert!(matches!(
            rx.try_recv(),
            Some(ViewEvent::Key(k)) if k.event.kind == KeyKind::Up && k.event.logical == shift_log
        ));
    }

    #[test]
    fn blur_releases_held_modifiers_and_unsubscribed_keys_are_ignored() {
        let alloc = Arc::new(PointerIdAllocator::new());
        let (router, mut rx) = test_router(false, alloc.clone());
        let key_data = KeyData {
            time_stamp: Duration::from_millis(5),
            event_type: KeyEventType::Down,
            physical: PhysicalKeyboardKey::KEY_A.usb_hid_usage,
            logical: LogicalKeyboardKey::KEY_A.key_id,
            character: Some("a".to_owned()),
            synthesized: false,
            device_type: waft_embedder::KeyEventDeviceType::Keyboard,
        };
        assert!(router.key(key_data, &BTreeMap::new()).is_none());
        assert!(rx.try_recv().is_none());

        let (router, mut rx) = test_router(true, alloc);
        let cmd_phys = PhysicalKeyboardKey::META_LEFT.usb_hid_usage;
        let cmd_log = LogicalKeyboardKey::META_LEFT.key_id;
        let mods = BTreeMap::from([(cmd_phys, cmd_log)]);
        router.focus(true, &mods);
        assert!(matches!(
            rx.try_recv(),
            Some(ViewEvent::Key(k)) if k.event.kind == KeyKind::Down && k.event.logical == cmd_log
        ));
        assert!(matches!(rx.try_recv(), Some(ViewEvent::Focus(true))));

        router.focus(false, &BTreeMap::new());
        assert!(matches!(
            rx.try_recv(),
            Some(ViewEvent::Key(k)) if k.event.kind == KeyKind::Up && k.event.logical == cmd_log
        ));
        assert!(matches!(rx.try_recv(), Some(ViewEvent::Focus(false))));
    }

    #[test]
    fn synthetic_pointer_uses_distinct_id_and_tracks_active_contacts() {
        let alloc = Arc::new(PointerIdAllocator::new());
        let (router, mut rx) = test_router(true, alloc);

        let physical_down = WaftPointerEvent::Down(PointerDownEvent {
            time_stamp: Duration::from_millis(1),
            pointer: 1,
            kind: WaftKind::Mouse,
            device: 0,
            position: Offset::new(10.0, 10.0),
            buttons: 1,
            ..Default::default()
        });
        router.pointer(&physical_down, &BTreeMap::new());
        let phys_id = match rx.try_recv() {
            Some(ViewEvent::Pointer(p)) => p.pointer_id,
            other => panic!("expected physical pointer down, got {other:?}"),
        };

        assert!(router.inject_pointer(PointerPhase::Down, 25.0, 35.0, 1));
        let synth_id = match rx.try_recv() {
            Some(ViewEvent::Pointer(p)) if p.phase == PointerPhase::Down => p.pointer_id,
            other => panic!("expected synthetic pointer down, got {other:?}"),
        };
        assert_ne!(phys_id, synth_id);

        // Detach cancels both the physical and the injected active contacts.
        router.detach();
        let mut cancelled = Vec::new();
        while let Some(ViewEvent::Pointer(p)) = rx.try_recv() {
            assert_eq!(p.phase, PointerPhase::Cancel);
            cancelled.push(p.pointer_id);
        }
        cancelled.sort();
        let mut expected = vec![phys_id, synth_id];
        expected.sort();
        assert_eq!(cancelled, expected);
    }

    #[test]
    fn splits_trackpad_pan_zoom_and_forwards_native_scroll_momentum() {
        use waft::{
            PointerPanZoomEndEvent, PointerPanZoomStartEvent, PointerPanZoomUpdateEvent,
            PointerScrollMomentumEvent,
        };
        use waft_embedder::ScrollMomentumPhase;

        let alloc = Arc::new(PointerIdAllocator::new());
        let (router, mut rx) = test_router(true, alloc);
        let no_mods = BTreeMap::new();

        router.pointer(
            &WaftPointerEvent::PanZoomStart(PointerPanZoomStartEvent::default()),
            &no_mods,
        );
        assert!(matches!(
            rx.try_recv(),
            Some(ViewEvent::Scroll(s))
                if s.source == ScrollSource::Trackpad && s.phase == GesturePhase::Started
        ));

        router.pointer(
            &WaftPointerEvent::PanZoomUpdate(PointerPanZoomUpdateEvent {
                pan_delta: Offset::new(4.0, -12.0),
                scale: 1.25,
                rotation: 0.5,
                ..Default::default()
            }),
            &no_mods,
        );
        assert!(matches!(
            rx.try_recv(),
            Some(ViewEvent::Scroll(s))
                if s.source == ScrollSource::Trackpad
                    && s.phase == GesturePhase::Moved
                    && matches!(s.delta, ScrollDelta::Pixels(d) if (d.x - -4.0).abs() < 1e-6 && (d.y - 12.0).abs() < 1e-6)
        ));
        assert!(matches!(
            rx.try_recv(),
            Some(ViewEvent::Pinch(p))
                if p.phase == GesturePhase::Started && (p.delta - 0.25).abs() < 1e-6
        ));
        assert!(matches!(
            rx.try_recv(),
            Some(ViewEvent::Rotate(r))
                if r.phase == GesturePhase::Started && (r.delta - 0.5).abs() < 1e-6
        ));

        router.pointer(
            &WaftPointerEvent::PanZoomEnd(PointerPanZoomEndEvent::default()),
            &no_mods,
        );
        assert!(matches!(
            rx.try_recv(),
            Some(ViewEvent::Scroll(s))
                if s.source == ScrollSource::Trackpad && s.phase == GesturePhase::Ended
        ));
        assert!(matches!(
            rx.try_recv(),
            Some(ViewEvent::Pinch(p)) if p.phase == GesturePhase::Ended
        ));
        assert!(matches!(
            rx.try_recv(),
            Some(ViewEvent::Rotate(r)) if r.phase == GesturePhase::Ended
        ));

        router.pointer(
            &WaftPointerEvent::ScrollMomentum(PointerScrollMomentumEvent {
                scroll_delta: Offset::new(0.0, 18.0),
                phase: ScrollMomentumPhase::Moved,
                ..Default::default()
            }),
            &no_mods,
        );
        assert!(matches!(
            rx.try_recv(),
            Some(ViewEvent::Scroll(s))
                if s.source == ScrollSource::Momentum
                    && s.phase == GesturePhase::Moved
                    && matches!(s.delta, ScrollDelta::Pixels(d) if (d.y - 18.0).abs() < 1e-6)
        ));
    }

    #[test]
    fn ignore_physical_input_cancels_active_contacts_blocks_physical_and_allows_inject() {
        let clock = Arc::new(HostClock::new());
        let clocks = Arc::new(InputClocks::new(clock));
        let alloc = Arc::new(PointerIdAllocator::new());
        let (tx, mut rx) = view_event_channel();
        let taken = Arc::new(AtomicBool::new(true));
        let router = InputRouter::new(tx, taken, clocks, alloc);
        let no_mods = BTreeMap::new();

        // Start a physical drag, then lock physical input.
        router.pointer(
            &WaftPointerEvent::Down(waft::PointerDownEvent {
                device: 10,
                kind: waft_embedder::PointerDeviceKind::Mouse,
                position: Offset::new(10.0, 20.0),
                buttons: 1,
                ..Default::default()
            }),
            &no_mods,
        );
        assert!(matches!(
            rx.try_recv(),
            Some(ViewEvent::Pointer(p)) if p.phase == PointerPhase::Down
        ));

        router.set_ignore_physical_input(true);
        // Locking cancels the active physical contact.
        assert!(matches!(
            rx.try_recv(),
            Some(ViewEvent::Pointer(p)) if p.phase == PointerPhase::Cancel
        ));

        // Subsequent physical pointer & key events are dropped.
        router.pointer(
            &WaftPointerEvent::Move(waft::PointerMoveEvent {
                device: 10,
                kind: waft_embedder::PointerDeviceKind::Mouse,
                position: Offset::new(30.0, 40.0),
                buttons: 1,
                ..Default::default()
            }),
            &no_mods,
        );
        assert!(router.key(KeyData::default(), &no_mods).is_none());
        assert!(rx.try_recv().is_none());

        // Synthetic CLI injection still delivers cleanly.
        assert!(router.inject_pointer(PointerPhase::Down, 50.0, 60.0, 1));
        assert!(matches!(
            rx.try_recv(),
            Some(ViewEvent::Pointer(p)) if p.phase == PointerPhase::Down && (p.x - 50.0).abs() < 1e-6
        ));
    }

    #[test]
    fn focus_override_pins_focus_and_restores_physical_focus_on_clear() {
        let clock = Arc::new(HostClock::new());
        let clocks = Arc::new(InputClocks::new(clock));
        let alloc = Arc::new(PointerIdAllocator::new());
        let (tx, mut rx) = view_event_channel();
        let taken = Arc::new(AtomicBool::new(true));
        let router = InputRouter::with_initial_focus(tx, taken, clocks, alloc, false);
        let no_mods = BTreeMap::new();

        // Forcing focus=true from physical_focused=false emits Focus(true).
        router.set_focus_override(Some(true));
        assert!(router.is_focused());
        assert!(matches!(rx.try_recv(), Some(ViewEvent::Focus(true))));

        // Physical blur while override is active is recorded silently without disturbing guest.
        router.focus(false, &no_mods);
        assert!(router.is_focused());
        assert!(rx.try_recv().is_none());

        // Clearing override restores physical_focused=false and emits Focus(false).
        router.set_focus_override(None);
        assert!(!router.is_focused());
        assert!(matches!(rx.try_recv(), Some(ViewEvent::Focus(false))));
    }
}
