//! A dialog over everything under the root navigator, shown while there is one to show: the
//! library's questions and the apps' questions in WaOS's one window are each an iOS alert, which
//! the app pushes as a `CupertinoDialogRoute` and takes away once there is nothing to ask.
//!
//! The invariant: the dialog's route is pushed once there is a dialog and removed once there is
//! none, after the frame that saw the change; the dialog itself is built again from what it is
//! handed each time [`DialogOver`] is, as a route's own state changing rebuilds it.

use std::fmt;
use std::rc::Rc;

use waft::{
    App, BuildContext, FrameCallback, Handle, IntoWidget, Navigator, OptionRetained, Ref, Route,
    SchedulerBinding, State, StateData, StatefulWidget, WidgetRef,
};
use waft_cupertino::CupertinoDialogRoute;

/// `child`, with `dialog` shown over it, and over all else under the root navigator, while there
/// is one; neither the barrier nor the system's Back dismisses it.
pub(crate) struct DialogOver {
    pub(crate) dialog: Option<WidgetRef>,
    pub(crate) child: WidgetRef,
}

impl fmt::Debug for DialogOver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DialogOver")
            .field("shown", &self.dialog.is_some())
            .finish_non_exhaustive()
    }
}

impl StatefulWidget for DialogOver {
    type State = DialogOverState;

    fn create_state(&self) -> DialogOverState {
        DialogOverState {
            state: StateData::new(),
            route: None,
        }
    }
}

pub(crate) struct DialogOverState {
    state: StateData<DialogOver>,
    /// The dialog's route, while it is on the navigator.
    route: Option<Ref<CupertinoDialogRoute>>,
}

impl State for DialogOverState {
    type Widget = DialogOver;
    waft_widgets::state_accessors!();

    /// The dialog handed may have changed: the one shown is built again from it.
    fn did_update_widget(self: Handle<Self>, app: &mut App, _old: &DialogOver) {
        if let Some(route) = app.get(self).route.handle() {
            route.as_route().changed_internal_state(app);
        }
    }

    /// The dialog's route follows whether there is one, after the frame.
    fn build(self: Handle<Self>, app: &mut App, context: BuildContext) -> WidgetRef {
        let shows = self.widget(app).dialog.is_some();
        if shows != app.get(self).route.is_some() {
            SchedulerBinding::add_post_frame_callback(
                app,
                FrameCallback::new(move |app, _| self.follow(app, context)),
                None,
            );
        }
        self.widget(app).child.clone()
    }
}

impl DialogOverState {
    /// Pushes the dialog's route while there is a dialog, and removes it once there is none.
    fn follow(self: Handle<Self>, app: &mut App, context: BuildContext) {
        if !self.mounted(app) {
            return;
        }
        let shows = self.widget(app).dialog.is_some();
        match (shows, app.get(self).route.is_some()) {
            (true, false) => self.show(app, context),
            (false, true) => {
                let route = app.get_mut(self).route.take().expect("on the navigator");
                let navigator = Navigator::of(app, context, true);
                navigator.remove_route(app, route.as_route(), None);
            }
            _ => {}
        }
    }

    /// Pushes the dialog's route, which builds the dialog handed now each time it builds.
    fn show(self: Handle<Self>, app: &mut App, context: BuildContext) {
        let route = CupertinoDialogRoute::new(
            app,
            Rc::new(move |app, _context| {
                (self.widget(app).dialog.clone())
                    .unwrap_or_else(|| waft::SizedBox::shrink().into_widget())
            }),
            context,
        )
        .barrier_dismissible(app, false);
        let pushed = route.handle();
        let navigator = Navigator::of(app, context, true);
        let popped = navigator.push(app, route.erase());
        app.get_mut(self).route = Some(route);
        popped.then(app, move |app, _| {
            if self.mounted(app) && app.get(self).route.handle() == Some(pushed) {
                app.get_mut(self).route = None;
            }
        });
    }
}
