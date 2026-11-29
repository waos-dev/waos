//! WaOS's own prompts, as Permissions and the engine reach them from any thread: each question
//! posted to the questions on the main thread (`questions`), a permission's, a link scheme's or a
//! role's, which an app's permissions ask (`waos::permissions`), the output an app's sound plays
//! on, which the shell's picker of outputs asks, a machine for an app, which the shell's picker of
//! machines asks, or that WaOS still may not reach the phone's files, which the user is told once
//! they come back from the system's page without them (`phone_files`); and a switch's page posted
//! to the library's settings (`library`). A picker is noted as asked of the app's user until it is
//! answered (`logic::asking_now`), for an attach to the app to say; Permissions lists its own
//! questions. Each is answered later, through the future it was given: a question with the user's
//! reply, or none when nobody replied, because WaOS is quitting or the question was dropped; a
//! switch's page once the user left it, or at once when nobody can open it. A headless WaOS, with
//! no prompts to show, holds each open instead (`headless_entry`).
//!
//! The invariant: every prompt taken is posted to the main thread at once, or answered at once,
//! so no app waits for an answer that cannot come while it runs.

use std::future::{Future, ready};
use std::sync::Arc;

use futures::FutureExt;
use futures::channel::oneshot;
use futures::future::BoxFuture;
use waos::permissions::{AppInfo, Prompts};
use waos_dev_protocol::Asked as AskedNow;
use waos_engine::{
    AnswerFuture, AppInstance, AudioOutput, AudioOutputPickedFuture, MachineChoice,
    MachinePickedFuture, Question, Role, SettingsClosedFuture, ShellAudioOutputPicker,
    ShellMachinePicker, Switch,
};
use waos_package::ProgramId;
use waos_thread_bound::{ThreadBound, ThreadBoundCalls};

use super::library::Library;
use super::phone_files::PhoneFilesPermission;
use super::questions::Questions;
use crate::logic::asking_now::AskingNow;
use crate::logic::phone_files::asks_for_phone_files;
use crate::logic::prompts::{Asked, Asking, ProgramQuestion, SettingsOpened};
use waos_program_window::AppEntity;

/// Where the prompts arrive on the main thread, to serve once the questions and the library are
/// there.
pub(crate) struct PromptRequests {
    pub(crate) questions: ThreadBoundCalls<AppEntity<Questions>>,
    pub(crate) settings: ThreadBoundCalls<AppEntity<Library>>,
}

/// WaOS's own prompts, as Permissions reaches them: every one posted to the main thread, about its
/// app.
pub(crate) struct WaosPrompts {
    questions: ThreadBound<AppEntity<Questions>>,
    settings: ThreadBound<AppEntity<Library>>,
}

impl WaosPrompts {
    /// The prompts, and where they arrive on the main thread.
    pub(crate) fn new() -> (WaosPrompts, PromptRequests) {
        let (questions, asked) = ThreadBound::new();
        let (settings, opened) = ThreadBound::new();
        let requests = PromptRequests {
            questions: asked,
            settings: opened,
        };
        (
            WaosPrompts {
                questions,
                settings,
            },
            requests,
        )
    }

    /// The picker of outputs, whose questions are asked as these prompts' are, each noted in
    /// `asking` while it waits.
    pub(crate) fn output_picker(&self, asking: Arc<AskingNow>) -> WaosOutputPicker {
        WaosOutputPicker {
            questions: self.questions.clone(),
            asking,
        }
    }

    /// The picker of machines, whose questions are asked as these prompts' are, each noted in
    /// `asking` while it waits; a pick of This computer asks for the phone's files through
    /// `phone_files`, where WaOS reaches them only as the user allows.
    pub(crate) fn machine_picker(
        &self,
        asking: Arc<AskingNow>,
        phone_files: Option<PhoneFilesPermission>,
    ) -> WaosMachinePicker {
        WaosMachinePicker {
            questions: self.questions.clone(),
            asking,
            phone_files,
        }
    }

    /// What tells a program's user that WaOS still may not reach the phone's files, shown as these
    /// prompts' questions are.
    pub(crate) fn phone_files_off(&self) -> PhoneFilesOffNotice {
        PhoneFilesOffNotice {
            questions: self.questions.clone(),
        }
    }

    /// Asks `question` about `app`, and resolves to the user's answer.
    fn put(&self, app: &AppInfo, question: ProgramQuestion) -> AnswerFuture {
        let (answer, answered) = oneshot::channel();
        let asking = Asking::Question { question, answer };
        ask_about(&self.questions, &app.id, asking, answered)
    }
}

impl Prompts for WaosPrompts {
    fn ask(&self, app: &AppInfo, question: Question) -> AnswerFuture {
        self.put(app, ProgramQuestion::Permission(question))
    }

    fn ask_to_open_links(&self, app: &AppInfo, scheme: &str) -> AnswerFuture {
        self.put(app, ProgramQuestion::LinkScheme(scheme.to_owned()))
    }

    fn ask_for_role(&self, app: &AppInfo, role: Role) -> AnswerFuture {
        self.put(app, ProgramQuestion::Role(role))
    }

    fn open_settings(&self, app: &AppInfo, switch: Switch) -> SettingsClosedFuture {
        let Ok(id) = app.id.parse::<ProgramId>() else {
            tracing::info!(program = %app.id, ?switch, "a program of no app: no settings");
            return Box::pin(ready(()));
        };
        let (left, leaving) = oneshot::channel();
        let opened = SettingsOpened {
            app: id,
            switch,
            left,
        };
        let posted = (self.settings).post(move |library| {
            library.update(|library, cx| library.settings_asked(opened, cx));
        });
        if posted.is_err() {
            tracing::info!(app = %app.id, ?switch, "WaOS is quitting: no settings");
        }
        Box::pin(async move {
            // A page dropped, or never opened, counts as left.
            let _left = leaving.await;
        })
    }
}

/// What tells an app's user that WaOS still may not reach the phone's files, from any thread.
#[derive(Clone)]
pub(crate) struct PhoneFilesOffNotice {
    questions: ThreadBound<AppEntity<Questions>>,
}

impl PhoneFilesOffNotice {
    /// Tells the user of `program`'s app, and resolves once they have read it, or nobody can.
    pub(crate) fn tell(&self, program: &AppInstance) -> impl Future<Output = ()> + Send + use<> {
        let (read, reading) = oneshot::channel();
        let wait = ask_for(
            &self.questions,
            program,
            Asking::PhoneFilesOff { read },
            reading,
        );
        wait.map(drop)
    }
}

/// WaOS's own picker of outputs, as the engine reaches it: each picker is a question, shown as
/// the prompts' questions are.
pub(crate) struct WaosOutputPicker {
    questions: ThreadBound<AppEntity<Questions>>,
    asking: Arc<AskingNow>,
}

impl ShellAudioOutputPicker for WaosOutputPicker {
    fn pick(&self, program: &AppInstance, outputs: Vec<AudioOutput>) -> AudioOutputPickedFuture {
        let (picked, picking) = oneshot::channel();
        let asking = Asking::Output { outputs, picked };
        let wait = ask_for(&self.questions, program, asking, picking);
        Box::pin(
            self.asking
                .while_asked(program, AskedNow::AudioOutput, wait),
        )
    }
}

/// WaOS's own picker of machines, as the engine reaches it: each pick is a question, shown as the
/// prompts' questions are. This computer picked while WaOS may not reach the phone's files asks
/// the system for them before the pick is answered, and is answered whatever the user did there:
/// without them, This computer's home is WaOS's own folder.
pub(crate) struct WaosMachinePicker {
    questions: ThreadBound<AppEntity<Questions>>,
    asking: Arc<AskingNow>,
    /// What asks for the phone's files, where WaOS reaches them only as the user allows.
    phone_files: Option<PhoneFilesPermission>,
}

impl ShellMachinePicker for WaosMachinePicker {
    fn pick(&self, program: &AppInstance, machines: Vec<MachineChoice>) -> MachinePickedFuture {
        let (picked, picking) = oneshot::channel();
        let asking = Asking::Machine { machines, picked };
        let wait = ask_for(&self.questions, program, asking, picking);
        let (phone_files, asked_for) = (self.phone_files.clone(), program.clone());
        let picked = async move {
            let picked = wait.await;
            if let Some(phone_files) = phone_files
                && asks_for_phone_files(picked.as_deref(), phone_files.reachable())
            {
                phone_files.request(&asked_for).await;
            }
            picked
        };
        Box::pin(self.asking.while_asked(program, AskedNow::Machine, picked))
    }
}

/// [`ask`], about the app `program` is an instance of, which the engine names.
fn ask_for<T: Send + 'static>(
    questions: &ThreadBound<AppEntity<Questions>>,
    program: &AppInstance,
    asking: Asking,
    received: oneshot::Receiver<Option<T>>,
) -> BoxFuture<'static, Option<T>> {
    ask_about(questions, program.name(), asking, received)
}

/// [`ask`], about the app of the id `app`: answered none at once for a program the engine runs
/// under no app's id, which no app's place shows.
fn ask_about<T: Send + 'static>(
    questions: &ThreadBound<AppEntity<Questions>>,
    app: &str,
    asking: Asking,
    received: oneshot::Receiver<Option<T>>,
) -> BoxFuture<'static, Option<T>> {
    match app.parse::<ProgramId>() {
        Ok(app) => ask(questions, &app, asking, received).boxed(),
        Err(_) => {
            tracing::info!(program = app, ?asking, "a program of no app: unanswered");
            Box::pin(ready(None))
        }
    }
}

/// Posts `asking` about `app` to the questions on the main thread, unless WaOS is quitting, and
/// waits on `received`; dropping the returned future before it resolves closes the question.
fn ask<T: Send>(
    questions: &ThreadBound<AppEntity<Questions>>,
    app: &ProgramId,
    asking: Asking,
    received: oneshot::Receiver<Option<T>>,
) -> impl Future<Output = Option<T>> + Send + use<T> {
    let (cancel, cancelled) = oneshot::channel();
    let asked = Asked {
        app: app.clone(),
        asking,
        cancelled,
    };
    let posted = questions.post(move |questions| {
        questions.with(|app, questions| Questions::take(app, questions, asked));
    });
    if posted.is_err() {
        tracing::info!(%app, "WaOS is quitting: unanswered");
    }
    async move {
        // A question dropped unanswered, here or on the main thread, answers none.
        let answer = received.await.unwrap_or(None);
        drop(cancel);
        answer
    }
}
