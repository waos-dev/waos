//! An icon's actions over values: the sheet held open on a phone and the menu at a right click or
//! a finger's hold offer what they are handed, and the one chosen is told.

use std::rc::Rc;

use waft::testing::{TestPointer, find};
use waft::{Builder, IntoWidget, Listener, Text, WidgetRef};
use waft_cupertino::{CupertinoButton, K_CUPERTINO_MODAL_BARRIER_COLOR, ShowCupertinoModalPopup};
use waft_gestures::K_SECONDARY_MOUSE_BUTTON;

use super::IconAction;
use super::cupertino::IconActionSheet;
use super::fluent::IconMenu;
use crate::ui::library::words;
use crate::ui::test_pages::{
    Calls, desktop_tester, ignored, in_cupertino, in_fluent, phone_tester, tablet_tester,
};

/// A button saying Open that shows `sheet` from the bottom, as holding an icon does.
fn opening(sheet: IconActionSheet) -> WidgetRef {
    Builder::new(move |_app, context| {
        let sheet = sheet.clone();
        let open = Listener::new(move |app| {
            let sheet = sheet.clone();
            let _closed =
                ShowCupertinoModalPopup::new(Rc::new(move |_, _| sheet.clone().into_widget()))
                    .barrier_color(K_CUPERTINO_MODAL_BARRIER_COLOR)
                    .show(app, context);
        });
        CupertinoButton::new(Text::new("Open").into_widget(), Some(open)).into_widget()
    })
    .into_widget()
}

/// The sheet is titled with the app's name and version and offers the actions it is handed,
/// Cancel apart; a tap on one closes it and tells which.
#[test]
fn a_held_icons_sheet_offers_its_actions_and_tells_the_one_tapped() {
    let mut tester = phone_tester();
    let chosen = Calls::new();
    tester.pump_widget(in_cupertino(opening(IconActionSheet {
        name: "Triangle".to_owned(),
        version: "1.0.0".to_owned(),
        actions: vec![IconAction::Settings, IconAction::Remove],
        on_action: chosen.callback(),
    })));
    tester.tap(find::text("Open"));
    tester.pump_and_settle();
    for said in [
        "Triangle",
        &words::version("1.0.0"),
        words::SETTINGS,
        words::REMOVE,
        words::CANCEL,
    ] {
        assert_eq!(find::text(said).evaluate(&tester).len(), 1, "{said}");
    }
    assert!(find::text(words::CLOSE).evaluate(&tester).is_empty());
    tester.tap(find::text(words::REMOVE));
    tester.pump_and_settle();
    assert_eq!(chosen.made(), [IconAction::Remove]);
    assert!(
        find::text(words::SETTINGS).evaluate(&tester).is_empty(),
        "closed"
    );
}

/// A right click on an icon opens a menu of the actions it is handed, Remove asking first; a
/// click on one tells which.
#[test]
fn a_right_clicked_icons_menu_offers_its_actions_and_tells_the_one_clicked() {
    let mut tester = desktop_tester();
    let chosen = Calls::new();
    tester.pump_widget(in_fluent(IconMenu {
        actions: vec![IconAction::Settings, IconAction::Remove],
        on_action: chosen.callback(),
        child: Text::new("Triangle").into_widget(),
    }));
    let at = tester.get_center(find::text("Triangle"));
    let pointer = TestPointer::mouse(tester.next_pointer(), K_SECONDARY_MOUSE_BUTTON);
    tester.tap_at(at, pointer);
    tester.pump_and_settle();
    assert_eq!(find::text(words::SETTINGS).evaluate(&tester).len(), 1);
    tester.tap(find::text(words::ASK_TO_REMOVE));
    tester.pump_and_settle();
    assert_eq!(chosen.made(), [IconAction::Remove]);
}

/// On a tablet, holding an icon with a finger opens the same menu, as a right click does.
#[test]
fn a_held_icons_menu_offers_its_actions() {
    let mut tester = tablet_tester();
    tester.pump_widget(in_fluent(IconMenu {
        actions: vec![IconAction::Settings, IconAction::Remove],
        on_action: ignored(),
        child: Text::new("Triangle").into_widget(),
    }));
    tester.long_press(find::text("Triangle"));
    tester.pump_and_settle();
    assert_eq!(find::text(words::SETTINGS).evaluate(&tester).len(), 1);
    assert_eq!(find::text(words::ASK_TO_REMOVE).evaluate(&tester).len(), 1);
}
