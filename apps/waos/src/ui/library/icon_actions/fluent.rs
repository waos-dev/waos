//! An icon's actions at a desktop's or a tablet's width: WinUI's menu flyout where the icon is
//! right-clicked, or held with a finger or a pen, as WinUI opens a context flyout, with Settings
//! and Remove…, which asks; a click on one closes the menu and does it. The library closes no
//! program on a desktop, where a program's windows are its own to close, so Close is not among
//! them there (`IconAction`).
//!
//! The invariant: the menu's items are the actions the icon is handed as the menu opens; the menu
//! is kept for as long as its icon, and let go with it.

use std::collections::HashSet;
use std::fmt;
use std::rc::Rc;

use waft::{
    App, BuildContext, Builder, GestureDetector, Handle, IntoWidget, Listener, OptionRetained,
    PointerDeviceKind, Ref, State, StateData, StatefulWidget, ValueChanged, WidgetRef,
};
use waft_winui::{FlyoutShowOptions, FlyoutTarget, MenuFlyout, MenuFlyoutItem};

use super::IconAction;
use crate::ui::library::words;

/// `child`, an icon, with its program's `actions` at a right click or a hold of a finger or a pen;
/// `on_action` is told the one clicked.
pub(crate) struct IconMenu {
    pub(crate) actions: Vec<IconAction>,
    pub(crate) on_action: ValueChanged<IconAction>,
    pub(crate) child: WidgetRef,
}

impl fmt::Debug for IconMenu {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IconMenu")
            .field("actions", &self.actions)
            .finish_non_exhaustive()
    }
}

impl StatefulWidget for IconMenu {
    type State = IconMenuState;

    fn create_state(&self) -> IconMenuState {
        IconMenuState {
            state: StateData::new(),
            menu: None,
        }
    }
}

pub(crate) struct IconMenuState {
    state: StateData<IconMenu>,
    menu: Option<Ref<MenuFlyout>>,
}

impl State for IconMenuState {
    type Widget = IconMenu;
    waft_widgets::state_accessors!();

    fn init_state(self: Handle<Self>, app: &mut App) {
        let menu = MenuFlyout::new(app, Vec::new());
        app.get_mut(self).menu = Some(menu);
    }

    fn dispose(self: Handle<Self>, app: &mut App) {
        if let Some(menu) = app.get_mut(self).menu.take() {
            menu.dispose(app);
        }
    }

    fn build(self: Handle<Self>, app: &mut App, _context: BuildContext) -> WidgetRef {
        let child = self.widget(app).child.clone();
        FlyoutTarget::new(Builder::new(move |_app, context| {
            // A mouse held down is the start of a click or a drag, not a request for the menu.
            let held = GestureDetector::new()
                .supported_devices(HashSet::from([
                    PointerDeviceKind::Touch,
                    PointerDeviceKind::Stylus,
                    PointerDeviceKind::InvertedStylus,
                ]))
                .on_long_press_start(Rc::new(move |app, details| {
                    self.open(app, context, details.local_position);
                }))
                .child(child.clone());
            GestureDetector::new()
                .on_secondary_tap_up(Rc::new(move |app, details| {
                    self.open(app, context, details.local_position);
                }))
                .child(held)
                .into_widget()
        }))
        .into_widget()
    }
}

impl IconMenuState {
    /// Opens the menu at `at` in `target`, with what the program is offered now.
    fn open(self: Handle<Self>, app: &mut App, target: BuildContext, at: waft::Offset) {
        let Some(menu) = app.get(self).menu.handle() else {
            return;
        };
        let widget = self.widget(app);
        let on_action = Rc::clone(&widget.on_action);
        let items = widget
            .actions
            .iter()
            .map(|&action| {
                let on_action = Rc::clone(&on_action);
                let label = match action {
                    IconAction::Remove => words::ASK_TO_REMOVE,
                    action => action.label(),
                };
                MenuFlyoutItem::new(label, Listener::new(move |app| on_action(app, action)))
            })
            .collect();
        menu.items(app, items);
        let options = FlyoutShowOptions {
            position: Some(at),
            ..FlyoutShowOptions::default()
        };
        menu.show_at_with_options(app, target, options);
    }
}
