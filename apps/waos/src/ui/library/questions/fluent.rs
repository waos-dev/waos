//! What the library asks or says, on a desktop: WinUI's content dialog over the panel: an install
//! question with the program's icon over its title, its version, file and publisher, Install as
//! the default button and Don't install; a remove question with Remove and Keep; a problem with
//! OK. Escape answers as the dismissing button does.
//!
//! The invariant: the dialog shows while it is handed something to say and hides once it is
//! handed nothing, `FluentAsked` setting it to what is said after each frame that saw a change;
//! its buttons answer through their callbacks and keep it open, so the next thing said takes its
//! place.

use std::fmt;
use std::sync::Arc;

use waft::{
    App, BuildContext, Column, CrossAxisAlignment, FrameCallback, Handle, IntoWidget, Listener,
    MainAxisSize, OptionRetained, Ref, SchedulerBinding, State, StateData, StatefulWidget, Text,
    WidgetRef,
};
use waft_winui::{ContentDialog, ContentDialogButton};

use super::Said;
use crate::ui::library::program_icon::ProgramIcon;
use crate::ui::library::words;

/// The side of the program's icon over an install question.
const ICON_SIDE: f64 = 64.0;

/// `child`, with what is `said` shown as a dialog over the window: its dismissing button tells
/// `on_dismiss`, and the one that does what it asks `on_confirm`.
pub(crate) struct FluentAsked {
    pub(crate) said: Option<Said>,
    pub(crate) on_dismiss: Listener,
    pub(crate) on_confirm: Listener,
    /// What Learn More tells, where what is said has a page that says more.
    pub(crate) on_learn_more: Listener,
    pub(crate) child: WidgetRef,
}

impl fmt::Debug for FluentAsked {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FluentAsked")
            .field("said", &self.said)
            .finish_non_exhaustive()
    }
}

impl StatefulWidget for FluentAsked {
    type State = FluentAskedState;

    fn create_state(&self) -> FluentAskedState {
        FluentAskedState {
            state: StateData::new(),
            dialog: None,
            showing: false,
        }
    }
}

pub(crate) struct FluentAskedState {
    state: StateData<FluentAsked>,
    dialog: Option<Ref<ContentDialog>>,
    /// Whether the dialog is shown, from its showing until it has closed.
    showing: bool,
}

impl State for FluentAskedState {
    type Widget = FluentAsked;
    waft_widgets::state_accessors!();

    fn init_state(self: Handle<Self>, app: &mut App) {
        let dialog = ContentDialog::new(app);
        dialog.primary_button_click(app, move |app, args| {
            args.set_cancel(true);
            self.widget(app).on_confirm.clone().call(app);
        });
        dialog.close_button_click(app, move |app, args| {
            args.set_cancel(true);
            self.widget(app).on_dismiss.clone().call(app);
        });
        dialog.secondary_button_click(app, move |app, args| {
            args.set_cancel(true);
            self.widget(app).on_learn_more.clone().call(app);
        });
        app.get_mut(self).dialog = Some(dialog);
    }

    fn dispose(self: Handle<Self>, app: &mut App) {
        if let Some(dialog) = app.get_mut(self).dialog.take() {
            dialog.dispose(app);
        }
    }

    /// The dialog follows what is said after the frame.
    fn build(self: Handle<Self>, app: &mut App, context: BuildContext) -> WidgetRef {
        SchedulerBinding::add_post_frame_callback(
            app,
            FrameCallback::new(move |app, _| self.follow(app, context)),
            None,
        );
        self.widget(app).child.clone()
    }
}

impl FluentAskedState {
    /// Sets the dialog to what is said and shows it, or hides it once nothing is.
    fn follow(self: Handle<Self>, app: &mut App, context: BuildContext) {
        if !self.mounted(app) {
            return;
        }
        let Some(dialog) = app.get(self).dialog.handle() else {
            return;
        };
        let said = self.widget(app).said.clone();
        let showing = app.get(self).showing;
        match said {
            Some(said) => {
                set_to(dialog, &said, app);
                if !showing {
                    self.show(app, context, dialog);
                }
            }
            None if showing => dialog.hide(app),
            None => {}
        }
    }

    fn show(
        self: Handle<Self>,
        app: &mut App,
        context: BuildContext,
        dialog: Handle<ContentDialog>,
    ) {
        match dialog.show_async(app, context) {
            Ok(closed) => {
                app.get_mut(self).showing = true;
                closed.then(app, move |app, _| {
                    if self.mounted(app) {
                        app.get_mut(self).showing = false;
                        // Something said meanwhile, as the dialog closed, shows it again.
                        self.follow(app, context);
                    }
                });
            }
            Err(error) => tracing::warn!(?error, "the library's dialog could not be shown"),
        }
    }
}

/// Sets `dialog`'s title, message and buttons to what `said` says.
fn set_to(dialog: Handle<ContentDialog>, said: &Said, app: &mut App) {
    let title = title(said);
    let (confirm, default) = match &said.confirm {
        Some(confirm) if confirm.destructive => (confirm.label, ContentDialogButton::Close),
        Some(confirm) => (confirm.label, ContentDialogButton::Primary),
        None => ("", ContentDialogButton::Close),
    };
    dialog.title(app, title);
    dialog.content(app, Text::new(said.message.clone()));
    dialog.primary_button_text(app, confirm);
    dialog.secondary_button_text(app, said.help.map_or("", |_| words::LEARN_MORE));
    dialog.close_button_text(app, said.dismiss);
    dialog.default_button(app, default);
}

/// The dialog's title, under the program's icon where it has one.
fn title(said: &Said) -> WidgetRef {
    let text = Text::new(said.title.clone()).into_widget();
    let Some(png) = &said.icon else {
        return text;
    };
    let icon = ProgramIcon {
        png: Some(Arc::clone(png)),
        side: ICON_SIDE,
    };
    Column::new()
        .main_axis_size(MainAxisSize::Min)
        .cross_axis_alignment(CrossAxisAlignment::Start)
        .spacing(12.0)
        .children([icon.into_widget(), text])
        .into_widget()
}
