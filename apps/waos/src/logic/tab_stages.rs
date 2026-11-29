//! How far each program's tab of the deck got, as plain values (`TabStages`): a tab opened as the
//! user opens its program from the deck starts, while WaOS opens the program; once WaOS answers it
//! waits for the program's first view, or says why it could not be opened; the view the program
//! asks for runs in it; and once the program ends on its own the tab keeps its view, which holds
//! its last picture, or, where it ended before its first view, says only how it ended, until the
//! user closes it.
//!
//! The invariant: an answer or an end reaches only the stage it belongs to, so an answer that
//! comes late, or the end of a view the tab no longer shows, changes nothing.

use std::collections::HashMap;
use std::sync::Arc;

use waos_engine::ProgramEnd;

use crate::logic::tab_list::TabId;

/// How far a program's tab got, its view a `V` while it shows one.
#[derive(Debug)]
pub(crate) enum TabStage<V> {
    /// WaOS opens the program; the tab's screen waits for its first view.
    Starting,
    /// The program runs, and its tab's screen waits for its first view.
    Waiting,
    /// The program runs, its view shown by the tab.
    Running(V),
    /// The program ended on its own, `end` saying how; the tab keeps its view, which holds its
    /// last picture, until the user closes it, or none where it ended before its first view.
    Ended { shown: Option<V>, end: ProgramEnd },
    /// WaOS could not open the program, the error saying why.
    NotOpened(Arc<anyhow::Error>),
}

/// How far each program's tab got, by its tab.
pub(crate) struct TabStages<V> {
    stages: HashMap<TabId, TabStage<V>>,
}

impl<V> Default for TabStages<V> {
    fn default() -> TabStages<V> {
        TabStages {
            stages: HashMap::new(),
        }
    }
}

impl<V: PartialEq> TabStages<V> {
    /// The tab `tab` opens as WaOS opens its program.
    pub(crate) fn opening(&mut self, tab: TabId) {
        self.stages.insert(tab, TabStage::Starting);
    }

    /// WaOS answered the open of `tab`'s program: it runs, and the tab waits for its first view,
    /// or it could not be opened, `answer`'s error saying why; nothing for a tab no longer
    /// starting.
    pub(crate) fn open_answered(&mut self, tab: TabId, answer: Result<(), Arc<anyhow::Error>>) {
        if !matches!(self.stages.get(&tab), Some(TabStage::Starting)) {
            return;
        }
        let stage = match answer {
            Ok(()) => TabStage::Waiting,
            Err(error) => TabStage::NotOpened(error),
        };
        self.stages.insert(tab, stage);
    }

    /// `tab` shows `view`, its program's, from now on.
    pub(crate) fn shown(&mut self, tab: TabId, view: V) {
        self.stages.insert(tab, TabStage::Running(view));
    }

    /// The program of `tab` ended on its own, `end` saying how, while the tab showed `shown`, or
    /// before its first view where `shown` is none; nothing where the tab shows something else
    /// now.
    pub(crate) fn ended(&mut self, tab: TabId, shown: Option<&V>, end: ProgramEnd) {
        let ended = match (self.stages.remove(&tab), shown) {
            (Some(TabStage::Running(view)), Some(shown)) if view == *shown => TabStage::Ended {
                shown: Some(view),
                end,
            },
            (Some(TabStage::Starting | TabStage::Waiting), None) => {
                TabStage::Ended { shown: None, end }
            }
            (Some(other), _) => other,
            (None, _) => return,
        };
        self.stages.insert(tab, ended);
    }

    /// How far `tab` got; none for the home, or a tab closed.
    pub(crate) fn get(&self, tab: TabId) -> Option<&TabStage<V>> {
        self.stages.get(&tab)
    }

    /// `tab` closed, or its program did not show: answers how far it got.
    pub(crate) fn remove(&mut self, tab: TabId) -> Option<TabStage<V>> {
        self.stages.remove(&tab)
    }

    /// Each tab's stage, in no order.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (TabId, &TabStage<V>)> {
        self.stages.iter().map(|(tab, stage)| (*tab, stage))
    }
}

#[cfg(test)]
mod tests {
    use waos_package::ProgramId;

    use super::*;
    use crate::logic::tab_list::TabList;

    /// A program's tab, as the deck's tab list opens one.
    fn a_tab() -> TabId {
        let notes: ProgramId = "dev.example.notes".parse().unwrap();
        TabList::new().open_program(&notes).tab()
    }

    #[test]
    fn an_open_that_fails_leaves_its_tab_saying_why() {
        let (mut stages, tab) = (TabStages::<&str>::default(), a_tab());
        stages.opening(tab);

        stages.open_answered(tab, Err(Arc::new(anyhow::anyhow!("not compiled"))));

        let Some(TabStage::NotOpened(error)) = stages.get(tab) else {
            panic!("{:?}", stages.get(tab));
        };
        assert_eq!(error.to_string(), "not compiled");
    }

    #[test]
    fn an_app_that_ends_before_its_first_view_leaves_its_tab_saying_how() {
        let (mut stages, tab) = (TabStages::<&str>::default(), a_tab());
        stages.opening(tab);
        stages.open_answered(tab, Ok(()));

        stages.ended(tab, None, ProgramEnd::Returned(Err(())));

        assert!(
            matches!(
                stages.get(tab),
                Some(TabStage::Ended {
                    shown: None,
                    end: ProgramEnd::Returned(Err(()))
                })
            ),
            "{:?}",
            stages.get(tab)
        );
    }

    #[test]
    fn an_app_that_ends_after_its_first_view_leaves_its_tab_its_last_picture() {
        let (mut stages, tab) = (TabStages::default(), a_tab());
        stages.opening(tab);
        stages.open_answered(tab, Ok(()));
        stages.shown(tab, "its view");

        stages.ended(tab, Some(&"another view"), ProgramEnd::Stopped);
        assert!(
            matches!(stages.get(tab), Some(TabStage::Running("its view"))),
            "the end of a view it no longer shows changes nothing"
        );
        stages.ended(tab, Some(&"its view"), ProgramEnd::Stopped);

        assert!(matches!(
            stages.get(tab),
            Some(TabStage::Ended {
                shown: Some("its view"),
                end: ProgramEnd::Stopped
            })
        ));
    }

    #[test]
    fn an_answer_that_comes_once_the_view_shows_changes_nothing() {
        let (mut stages, tab) = (TabStages::default(), a_tab());
        stages.opening(tab);
        stages.shown(tab, "its view");

        stages.open_answered(tab, Ok(()));

        assert!(matches!(
            stages.get(tab),
            Some(TabStage::Running("its view"))
        ));
    }
}
