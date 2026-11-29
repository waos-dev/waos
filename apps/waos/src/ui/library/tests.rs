//! The library's layouts over values: a swipe from the left edge of Cupertino's navigator takes
//! the page on top back.

use waft::{IntoWidget, Offset, Text};

use super::cupertino::CupertinoPages;
use crate::state::library::LibraryPage;
use crate::ui::test_pages::{Calls, in_cupertino, phone_tester};

/// A swipe from the screen's left edge takes the page on top back, as on iOS.
#[test]
fn a_swipe_from_the_left_edge_takes_the_page_on_top_back() {
    let mut tester = phone_tester();
    let back = Calls::new();
    tester.pump_widget(in_cupertino(CupertinoPages {
        pages: vec![
            (LibraryPage::Home, Text::new("The home").into_widget()),
            (LibraryPage::AppStore, Text::new("The store").into_widget()),
        ],
        on_back: back.listener(),
    }));
    tester.pump_and_settle();
    let finger = tester.next_pointer();
    tester.drag_from(Offset::new(5.0, 400.0), Offset::new(300.0, 0.0), finger);
    tester.pump_and_settle();
    assert_eq!(back.made().len(), 1);
}
