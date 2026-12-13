//! Reusable tactile press-scale interaction wrapper (Apple-style springy press feedback).

use std::fmt;
use std::rc::Rc;
use std::time::Duration;

use waft::{
    AnimatedScale, App, BuildContext, Curves, GestureDetector, Handle, HitTestBehavior, IntoWidget,
    Listener, MouseRegion, State, StateData, StatefulWidget, WidgetRef,
};
use waft_services::SystemMouseCursors;

const PRESS_DURATION: Duration = Duration::from_millis(110);

/// Wraps an interactive child with subtle pointer-down scale feedback (`pressed_scale`, default
/// `0.96`) and a clickable mouse cursor.
pub struct PressableScale {
    pub child: WidgetRef,
    pub pressed_scale: f64,
    pub on_tap: Listener,
}

impl PressableScale {
    pub fn new<K>(child: impl IntoWidget<K>, on_tap: Listener) -> Self {
        Self {
            child: child.into_widget(),
            pressed_scale: 0.96,
            on_tap,
        }
    }

    pub fn pressed_scale(mut self, scale: f64) -> Self {
        self.pressed_scale = scale;
        self
    }
}

impl fmt::Debug for PressableScale {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PressableScale")
            .field("pressed_scale", &self.pressed_scale)
            .finish_non_exhaustive()
    }
}

impl StatefulWidget for PressableScale {
    type State = PressableScaleState;

    fn create_state(&self) -> PressableScaleState {
        PressableScaleState {
            state: StateData::new(),
            pressed: false,
        }
    }
}

pub struct PressableScaleState {
    state: StateData<PressableScale>,
    pressed: bool,
}

impl State for PressableScaleState {
    type Widget = PressableScale;
    waft::state_accessors!();

    fn build(self: Handle<Self>, app: &mut App, _context: BuildContext) -> WidgetRef {
        let pressed = app.get(self).pressed;
        let w = self.widget(app);
        let child = w.child.clone();
        let scale = if pressed { w.pressed_scale } else { 1.0 };
        let on_tap = w.on_tap.clone();

        MouseRegion::new()
            .cursor(SystemMouseCursors::CLICK.into())
            .child(
                GestureDetector::new()
                    .behavior(HitTestBehavior::Opaque)
                    .on_tap_down(Rc::new(move |app, _| {
                        if !app.get(self).pressed {
                            self.set_state(app, |s| s.pressed = true);
                        }
                    }))
                    .on_tap_up(Rc::new(move |app, _| {
                        if app.get(self).pressed {
                            self.set_state(app, |s| s.pressed = false);
                        }
                    }))
                    .on_tap_cancel(Listener::new(move |app| {
                        if app.get(self).pressed {
                            self.set_state(app, |s| s.pressed = false);
                        }
                    }))
                    .on_tap(on_tap)
                    .child(
                        AnimatedScale::new(scale, PRESS_DURATION)
                            .curve(Curves::ease_out())
                            .child(child),
                    ),
            )
            .into_widget()
    }
}
