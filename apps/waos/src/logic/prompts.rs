//! What the apps ask their users, as WaOS's own prompts show it (`state::prompts`): a question,
//! a permission's, a link scheme's or a role's, which an app's permissions ask
//! (`waos::permissions`), the output an app's sound plays on, a machine for an app, or that WaOS
//! still may not reach the phone's files ([`Asking`]), with where the reply goes; the user's reply
//! ([`Reply`]); and a switch's page to be opened in the library's settings ([`SettingsOpened`]).
//! Each names the app it is about, by its id, not one of its instances: whoever shows it finds the
//! app's place by its id, whether or not an instance of the app runs (`state::questions`), as
//! macOS's `tccd` asks the window server by app.
//!
//! The invariant: a reply reaches only the question it answers, and one of the other kind, or
//! none, answers none, so an app never takes one kind of reply for another.

use std::fmt;

use futures::channel::oneshot;
use waos_engine::{Answer, AudioOutput, MachineChoice, Question, Role, Switch};
use waos_package::ProgramId;

/// One app's question, on its way to the main thread.
pub(crate) struct Asked {
    /// The app it is about.
    pub(crate) app: ProgramId,
    pub(crate) asking: Asking,
    /// Fires when the engine drops its wait on this question before an answer returns.
    pub(crate) cancelled: oneshot::Receiver<()>,
}

/// What a program asks its user, with where the reply goes.
pub(crate) enum Asking {
    /// A question it puts once, answered Allow or Don't allow, the answer kept in its settings.
    Question {
        question: ProgramQuestion,
        answer: oneshot::Sender<Option<Answer>>,
    },
    /// Which of `outputs` its sound plays on: the id of the one picked.
    Output {
        outputs: Vec<AudioOutput>,
        picked: oneshot::Sender<Option<String>>,
    },
    /// Which of `machines` it acts on as the user: the id of the one picked, its grant.
    Machine {
        machines: Vec<MachineChoice>,
        picked: oneshot::Sender<Option<String>>,
    },
    /// Nothing: its user is told that WaOS still may not reach the phone's files, which something
    /// they gave the program needs, having come back from the system's page without them. Answered
    /// once they have read it.
    PhoneFilesOff { read: oneshot::Sender<Option<()>> },
}

/// What a program asks its user, once, the answer kept in its settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ProgramQuestion {
    /// A question of its permissions, at its first use.
    Permission(Question),
    /// Whether it may open links of a scheme, any but `http`, `https` and `mailto`, which open
    /// freely: the scheme, in lower case.
    LinkScheme(String),
    /// Whether it may hold a role it asks for by importing the role's interfaces, at its start.
    Role(Role),
}

impl fmt::Debug for Asking {
    /// What is asked, without where the reply goes.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Asking::Question { question, .. } => f.debug_tuple("Question").field(question).finish(),
            Asking::Output { outputs, .. } => {
                let ids = outputs.iter().map(|output| &output.id);
                f.debug_tuple("Output")
                    .field(&ids.collect::<Vec<_>>())
                    .finish()
            }
            Asking::PhoneFilesOff { .. } => f.write_str("PhoneFilesOff"),
            Asking::Machine { machines, .. } => {
                let ids = machines.iter().map(|machine| &machine.id);
                f.debug_tuple("Machine")
                    .field(&ids.collect::<Vec<_>>())
                    .finish()
            }
        }
    }
}

/// The user's reply to what a program asks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Reply {
    /// Allow or Don't allow, to a question.
    Answer(Answer),
    /// The id of the output picked, to the picker of outputs.
    Output(String),
    /// The id of the machine picked, to the picker of machines.
    Machine(String),
}

impl Asking {
    /// Sends `reply` to the program, or none when the user gave none, or a reply of the other
    /// kind; what only tells the user something is read whatever they reply. A program gone
    /// meanwhile hears nothing.
    pub(crate) fn reply(self, reply: Option<Reply>) {
        match (self, reply) {
            (Asking::Question { answer, .. }, Some(Reply::Answer(given))) => {
                let _ = answer.send(Some(given));
            }
            (Asking::Output { picked, .. }, Some(Reply::Output(id)))
            | (Asking::Machine { picked, .. }, Some(Reply::Machine(id))) => {
                let _ = picked.send(Some(id));
            }
            (Asking::Question { answer, .. }, _) => {
                let _ = answer.send(None);
            }
            (Asking::PhoneFilesOff { read }, _) => {
                let _ = read.send(Some(()));
            }
            (Asking::Output { picked, .. } | Asking::Machine { picked, .. }, _) => {
                let _ = picked.send(None);
            }
        }
    }
}

/// One app's request to open a switch's page in its settings, on its way to the main thread.
pub(crate) struct SettingsOpened {
    pub(crate) app: ProgramId,
    pub(crate) switch: Switch,
    /// What tells the program the user left the page.
    pub(crate) left: oneshot::Sender<()>,
}
