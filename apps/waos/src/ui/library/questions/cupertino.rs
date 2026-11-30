//! What the library asks or says, on a phone: a `CupertinoAlertDialog` over everything under the
//! navigator it is shown from, the deck's, so over the home or a program's tab alike: an install
//! question with the program's icon over its title, its version, file and publisher, Don't install
//! and Install; a remove question with Keep and Remove in the destructive colour; a problem with
//! OK. Neither the barrier nor the system's Back dismisses it: a question is answered.
//!
//! The invariant: the dialog's route is pushed once something is said and removed once nothing
//! is, by `CupertinoAsked` after the frame that saw the change; the dialog itself is built again
//! over what is said each time `CupertinoAsked` is handed something else, as a route's own state
//! changing rebuilds it.

use std::fmt;
use std::rc::Rc;

use waft::{
    App, BuildContext, Column, FrameCallback, Handle, IntoWidget, Listener, MainAxisSize,
    Navigator, OptionRetained, PopScope, Ref, Route, SchedulerBinding, SizedBox, State, StateData,
    StatefulWidget, StatelessWidget, Text, WidgetRef,
};
use waft_cupertino::{CupertinoAlertDialog, CupertinoDialogAction, CupertinoDialogRoute};

use super::Said;
use crate::ui::library::program_icon::ProgramIcon;

/// The side of the program's icon over an install question.
const ICON_SIDE: f64 = 60.0;

/// `child`, with what is `said` shown as an alert over it, and over all else under the root
/// navigator: its dismissing button tells `on_dismiss`, and the one that does what it asks
/// `on_confirm`.
pub(crate) struct CupertinoAsked {
    pub(crate) said: Option<Said>,
    pub(crate) on_dismiss: Listener,
    pub(crate) on_confirm: Listener,
    pub(crate) child: WidgetRef,
}

impl fmt::Debug for CupertinoAsked {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CupertinoAsked")
            .field("said", &self.said)
            .finish_non_exhaustive()
    }
}

impl StatefulWidget for CupertinoAsked {
    type State = CupertinoAskedState;

    fn create_state(&self) -> CupertinoAskedState {
        CupertinoAskedState {
            state: StateData::new(),
            route: None,
        }
    }
}

pub(crate) struct CupertinoAskedState {
    state: StateData<CupertinoAsked>,
    /// The alert's route, while it is on the navigator.
    route: Option<Ref<CupertinoDialogRoute>>,
}

impl State for CupertinoAskedState {
    type Widget = CupertinoAsked;
    waft_widgets::state_accessors!();

    /// What is said changed: the alert shown is built again over it.
    fn did_update_widget(self: Handle<Self>, app: &mut App, old: &CupertinoAsked) {
        if old.said != self.widget(app).said
            && let Some(route) = app.get(self).route.handle()
        {
            route.as_route().changed_internal_state(app);
        }
    }

    /// The alert follows what is said after the frame.
    fn build(self: Handle<Self>, app: &mut App, context: BuildContext) -> WidgetRef {
        let says = self.widget(app).said.is_some();
        if says != app.get(self).route.is_some() {
            SchedulerBinding::add_post_frame_callback(
                app,
                FrameCallback::new(move |app, _| self.follow(app, context)),
                None,
            );
        }
        self.widget(app).child.clone()
    }
}

impl CupertinoAskedState {
    /// Shows the alert while something is said, and takes it away once nothing is.
    fn follow(self: Handle<Self>, app: &mut App, context: BuildContext) {
        if !self.mounted(app) {
            return;
        }
        let says = self.widget(app).said.is_some();
        match (says, app.get(self).route.is_some()) {
            (true, false) => self.show(app, context),
            (false, true) => {
                let route = app.get_mut(self).route.take().expect("on the navigator");
                let navigator = Navigator::of(app, context, true);
                navigator.remove_route(app, route.as_route(), None);
            }
            _ => {}
        }
    }

    /// Pushes the alert's route, which builds the alert over what is said when it builds.
    fn show(self: Handle<Self>, app: &mut App, context: BuildContext) {
        let route = CupertinoDialogRoute::new(
            app,
            Rc::new(move |app, _context| {
                let widget = self.widget(app);
                AskedAlert {
                    said: widget.said.clone(),
                    on_dismiss: widget.on_dismiss.clone(),
                    on_confirm: widget.on_confirm.clone(),
                }
                .into_widget()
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

/// The alert, saying what is said now.
struct AskedAlert {
    said: Option<Said>,
    on_dismiss: Listener,
    on_confirm: Listener,
}

impl fmt::Debug for AskedAlert {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AskedAlert")
            .field("said", &self.said)
            .finish_non_exhaustive()
    }
}

impl StatelessWidget for AskedAlert {
    fn build(&self, _app: &mut App, _context: BuildContext) -> WidgetRef {
        let Some(said) = self.said.clone() else {
            return SizedBox::shrink().into_widget();
        };
        let title = title(&said);
        let mut actions = vec![
            CupertinoDialogAction::new(Text::new(said.dismiss))
                .on_pressed(self.on_dismiss.clone())
                .into_widget(),
        ];
        if let Some(yes) = &said.confirm {
            actions.push(
                CupertinoDialogAction::new(Text::new(yes.label))
                    .on_pressed(self.on_confirm.clone())
                    .is_default_action(!yes.destructive)
                    .is_destructive_action(yes.destructive)
                    .into_widget(),
            );
        }
        let alert = CupertinoAlertDialog::new()
            .title(title)
            .content(Text::new(said.message))
            .actions(actions);
        PopScope::new(alert).can_pop(false).into_widget()
    }
}

/// The alert's title, under the program's icon where it has one.
fn title(said: &Said) -> WidgetRef {
    let text = Text::new(said.title.clone()).into_widget();
    let Some(png) = &said.icon else {
        return text;
    };
    let icon = ProgramIcon {
        png: Some(std::sync::Arc::clone(png)),
        side: ICON_SIDE,
    };
    Column::new()
        .main_axis_size(MainAxisSize::Min)
        .spacing(10.0)
        .children([icon.into_widget(), text])
        .into_widget()
}
