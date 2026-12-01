//! What an app asks its user where WaOS has one window, the deck's: an alert over everything, as
//! an iOS app presents one, built from the question itself ([`QuestionWords`]). Its title is what
//! is asked, which names the app, its message says the rest, and each reply is an action, the one
//! offered first in bold; neither the barrier nor the system's Back dismisses it, since a question
//! is answered. The oldest question waiting is asked first, whichever app asked it, and its reply
//! goes back through the questions (`state::questions`).

use std::fmt;
use std::rc::Rc;

use waft::{
    App, BuildContext, Entity, IntoWidget, Listener, PopScope, StatelessWidget, Text, ValueChanged,
    WidgetRef,
};
use waft_cupertino::{CupertinoAlertDialog, CupertinoDialogAction};

use crate::logic::prompts::Reply;
use crate::state::questions::Questions;
use crate::ui::question_sheet::{QuestionWords, SheetQuestion};

/// The dialog of the oldest question `questions` hold, its reply going back through them; none
/// while none waits.
pub(crate) fn oldest_question(app: &App, questions: &Entity<Questions>) -> Option<WidgetRef> {
    let pending = questions.read(app).oldest()?;
    let words = SheetQuestion::of(&pending.asking).words(&pending.name);
    let (replying, asking_app) = (questions.clone(), pending.app.clone());
    let on_reply: ValueChanged<Option<Reply>> = Rc::new(move |app, reply| {
        replying.update(app, |questions, cx| questions.reply(&asking_app, reply, cx));
    });
    Some(QuestionDialog { words, on_reply }.into_widget())
}

/// A question's alert: its words, each reply telling `on_reply`.
pub(crate) struct QuestionDialog {
    pub(crate) words: QuestionWords,
    pub(crate) on_reply: ValueChanged<Option<Reply>>,
}

impl fmt::Debug for QuestionDialog {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("QuestionDialog")
            .field("words", &self.words)
            .finish_non_exhaustive()
    }
}

impl StatelessWidget for QuestionDialog {
    fn build(&self, _app: &mut App, _context: BuildContext) -> WidgetRef {
        let actions = (self.words.choices.iter())
            .chain(&self.words.answers)
            .map(|choice| {
                let (on_reply, reply) = (Rc::clone(&self.on_reply), choice.reply.clone());
                CupertinoDialogAction::new(Text::new(choice.label.clone()))
                    .on_pressed(Listener::new(move |app| on_reply(app, reply.clone())))
                    .is_default_action(choice.preferred)
                    .into_widget()
            })
            .collect::<Vec<_>>();
        let alert = CupertinoAlertDialog::new()
            .title(Text::new(self.words.title.clone()))
            .content(Text::new(self.words.detail))
            .actions(actions);
        PopScope::new(alert).can_pop(false).into_widget()
    }
}
