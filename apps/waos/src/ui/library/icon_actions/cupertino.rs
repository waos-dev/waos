//! A held or right-clicked icon's actions at a phone's width: a `CupertinoActionSheet` from the
//! bottom of the screen, titled with the program's name and its version, with Settings, Close
//! while it runs, and Remove in the destructive colour, and Cancel apart; a tap on one closes the
//! sheet and does it. iOS's home screen shows a context menu over the held icon instead, which
//! Waft has not ported (`CupertinoContextMenu`); the action sheet is the established pattern in
//! its place.
//!
//! The invariant: the sheet is built over what the library offers each time the library changes,
//! so a program that ends while it shows loses Close, and one removed meanwhile closes the sheet.

use std::fmt;
use std::rc::Rc;

use waft::{
    App, BuildContext, Builder, Entity, IntoWidget, Listener, Navigator, StatelessWidget, Text,
    ValueChanged, WidgetRef,
};
use waft_cupertino::{
    CupertinoActionSheet, CupertinoActionSheetAction, K_CUPERTINO_MODAL_BARRIER_COLOR,
    ShowCupertinoModalPopup,
};
use waos_package::ProgramId;

use super::IconAction;
use crate::state::library::Library;
use crate::ui::library::home::HomeApps;
use crate::ui::library::words;

/// Shows the actions of the program `id` over everything, from `context`, as `library` offers
/// them while the sheet shows: the sheet's reader, which builds it again at each change of the
/// library.
pub(crate) fn show_icon_actions(
    app: &mut App,
    context: BuildContext,
    library: &Entity<Library>,
    id: &ProgramId,
) {
    let (library, id) = (library.clone(), id.clone());
    let reader = Rc::new(move |_app: &mut App, _context: BuildContext| {
        let (library, id) = (library.clone(), id.clone());
        Builder::new(move |app, _context| {
            let shown = HomeApps::of(library.read(app));
            let Some(entry) = shown.installed.into_iter().find(|app| app.id == id) else {
                return CupertinoActionSheet::new().into_widget();
            };
            let Some(version) = entry.version else {
                return CupertinoActionSheet::new().into_widget();
            };
            let (library, id) = (library.clone(), id.clone());
            IconActionSheet {
                name: entry.name,
                version,
                actions: entry.actions,
                on_action: Rc::new(move |app, action: IconAction| {
                    action.carry_out(&library, &id, app);
                }),
            }
            .into_widget()
        })
        .into_widget()
    });
    // The sheet answers nothing: what it does, it does through its callback.
    let _closed = ShowCupertinoModalPopup::new(reader)
        .barrier_color(K_CUPERTINO_MODAL_BARRIER_COLOR)
        .semantics_dismissible(true)
        .show(app, context);
}

/// The sheet of a program's actions: titled with its `name` and `version`, a button for each of
/// its `actions`, Remove in the destructive colour, and Cancel apart. A tap on an action closes
/// the sheet and tells `on_action`.
#[derive(Clone)]
pub(crate) struct IconActionSheet {
    pub(crate) name: String,
    pub(crate) version: String,
    pub(crate) actions: Vec<IconAction>,
    pub(crate) on_action: ValueChanged<IconAction>,
}

impl fmt::Debug for IconActionSheet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IconActionSheet")
            .field("name", &self.name)
            .field("version", &self.version)
            .field("actions", &self.actions)
            .finish_non_exhaustive()
    }
}

impl StatelessWidget for IconActionSheet {
    fn build(&self, _app: &mut App, context: BuildContext) -> WidgetRef {
        let actions = self
            .actions
            .iter()
            .map(|&action| self.action(action, context))
            .collect::<Vec<_>>();
        let cancel = Listener::new(move |app| Navigator::pop(app, context, None));
        CupertinoActionSheet::new()
            .title(Text::new(self.name.clone()))
            .message(Text::new(words::version(&self.version)))
            .actions(actions)
            .cancel_button(CupertinoActionSheetAction::new(
                cancel,
                Text::new(words::CANCEL),
            ))
            .into_widget()
    }
}

impl IconActionSheet {
    /// The button that closes the sheet and does `action`.
    fn action(&self, action: IconAction, context: BuildContext) -> WidgetRef {
        let on_action = Rc::clone(&self.on_action);
        let pressed = Listener::new(move |app| {
            Navigator::pop(app, context, None);
            on_action(app, action);
        });
        CupertinoActionSheetAction::new(pressed, Text::new(action.label()))
            .is_destructive_action(action == IconAction::Remove)
            .into_widget()
    }
}
