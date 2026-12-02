//! What the library asks or says, on a phone: a `CupertinoAlertDialog` over everything under the
//! navigator it is shown from, the deck's, so over the home or a program's tab alike: an install
//! question with the program's icon over its title, its version, file and publisher, Don't install
//! and Install; a remove question with Keep and Remove in the destructive colour; a problem with
//! OK. Neither the barrier nor the system's Back dismisses it: a question is answered.
//!
//! The alert's route is `DialogOver`'s, shown while something is said.

use std::fmt;

use waft::{
    App, BuildContext, Column, IntoWidget, Listener, MainAxisSize, PopScope, SizedBox,
    StatelessWidget, Text, WidgetRef,
};
use waft_cupertino::{CupertinoAlertDialog, CupertinoDialogAction};

use super::Said;
use crate::ui::dialog_over::DialogOver;
use crate::ui::library::program_icon::ProgramIcon;
use crate::ui::library::words;

/// The side of the program's icon over an install question.
const ICON_SIDE: f64 = 60.0;

/// `child`, with what is `said` shown as an alert over it, and over all else under the root
/// navigator: its dismissing button tells `on_dismiss`, the one that does what it asks
/// `on_confirm`, and Learn More, where it has a page that says more, `on_learn_more`.
pub(crate) struct CupertinoAsked {
    pub(crate) said: Option<Said>,
    pub(crate) on_dismiss: Listener,
    pub(crate) on_confirm: Listener,
    pub(crate) on_learn_more: Listener,
    pub(crate) child: WidgetRef,
}

impl fmt::Debug for CupertinoAsked {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CupertinoAsked")
            .field("said", &self.said)
            .finish_non_exhaustive()
    }
}

impl StatelessWidget for CupertinoAsked {
    fn build(&self, _app: &mut App, _context: BuildContext) -> WidgetRef {
        let alert = self.said.clone().map(|said| {
            AskedAlert {
                said: Some(said),
                on_dismiss: self.on_dismiss.clone(),
                on_confirm: self.on_confirm.clone(),
                on_learn_more: self.on_learn_more.clone(),
            }
            .into_widget()
        });
        DialogOver {
            dialog: alert,
            child: self.child.clone(),
        }
        .into_widget()
    }
}

/// The alert, saying what is said now.
struct AskedAlert {
    said: Option<Said>,
    on_dismiss: Listener,
    on_confirm: Listener,
    on_learn_more: Listener,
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
        if said.help.is_some() {
            actions.push(
                CupertinoDialogAction::new(Text::new(words::LEARN_MORE))
                    .on_pressed(self.on_learn_more.clone())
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
