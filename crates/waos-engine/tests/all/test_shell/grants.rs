//! The tests' grants: the permission manager as one app's run sees it, which a test plays as the
//! test shell plays the shell. The test sets what holds, each set heard through `changed`; sees
//! each ask as it arrives and answers it, or leaves it waiting; sees each pick handed back; and
//! leaves a settings page the app opened. Each ask, pick, page and read of a dialog's answer is
//! announced on the grants' own `changes`.
//!
//! The invariant: the grants keep no rule of the permission manager's. An answer to an ask is not
//! kept, a pick handed back is not mounted, nothing follows a global setting and every ask is put
//! on its own; what holds is only what the test set. Those rules are WaOS's, tested there.

use std::collections::HashMap;
use std::future::ready;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use futures::FutureExt;
use futures::channel::oneshot;
use waos_capabilities::{
    AnswerFuture, ChangedFuture, DomainRule, FileDialog, FileSystemGrant, Mount, NetworkGrant,
    SettingsClosedFuture,
};
use waos_engine::{Answer, ProgramGrants, Question, Role, Switch};
use waos_headless::testing::Changes;

/// What an app asked its user, through its grants.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Asked {
    Question(Question),
    LinkScheme(String),
    Role(Role),
}

/// The grants a test plays: nothing granted, nothing answered and nothing asked until it says.
#[derive(Default)]
pub struct TestGrants {
    /// Announces each ask, each pick handed back, each settings page opened and each read of a
    /// dialog's answer.
    pub changes: Changes,
    holding: Mutex<Holding>,
    asks: Mutex<Vec<Ask>>,
    picked: Mutex<Vec<Mount>>,
    machines_kept: Mutex<Vec<String>>,
    settings: Mutex<Vec<OpenedSettings>>,
    dialog_answer_reads: Mutex<HashMap<FileDialog, usize>>,
    /// Who waits for the next change of what holds.
    waiting: Mutex<Vec<oneshot::Sender<()>>>,
}

/// What holds for the app, as the test set it.
struct Holding {
    network: NetworkGrant,
    local_network: bool,
    clipboard_read: bool,
    clipboard_write: bool,
    file_system: FileSystemGrant,
    answers: HashMap<Question, Answer>,
    link_schemes: HashMap<String, Answer>,
    roles: HashMap<Role, Answer>,
    machines: Vec<String>,
    machine_answer: Option<String>,
    audio_output_answer: Option<String>,
    file_dialog_answers: HashMap<FileDialog, Vec<PathBuf>>,
}

impl Default for Holding {
    fn default() -> Holding {
        Holding {
            network: NetworkGrant {
                on: false,
                domains: DomainRule::Only(Vec::new()),
            },
            local_network: false,
            clipboard_read: false,
            clipboard_write: false,
            file_system: FileSystemGrant::default(),
            answers: HashMap::new(),
            link_schemes: HashMap::new(),
            roles: HashMap::new(),
            machines: Vec::new(),
            machine_answer: None,
            audio_output_answer: None,
            file_dialog_answers: HashMap::new(),
        }
    }
}

/// One ask, and its answer while it waits.
struct Ask {
    asked: Asked,
    answer: Option<oneshot::Sender<Option<Answer>>>,
}

/// One settings page the app opened, and its leaving while it is open.
struct OpenedSettings {
    switch: Switch,
    leave: Option<oneshot::Sender<()>>,
}

impl TestGrants {
    /// Grants with nothing granted, answered or asked yet.
    pub fn new() -> Arc<TestGrants> {
        Arc::new(TestGrants::default())
    }

    pub fn set_network(&self, network: NetworkGrant) {
        self.change(|holding| holding.network = network);
    }

    pub fn set_local_network(&self, on: bool) {
        self.change(|holding| holding.local_network = on);
    }

    pub fn set_clipboard_read(&self, on: bool) {
        self.change(|holding| holding.clipboard_read = on);
    }

    pub fn set_clipboard_write(&self, on: bool) {
        self.change(|holding| holding.clipboard_write = on);
    }

    pub fn set_file_system(&self, file_system: FileSystemGrant) {
        self.change(|holding| holding.file_system = file_system);
    }

    pub fn set_answer(&self, question: Question, answer: Answer) {
        self.change(|holding| {
            holding.answers.insert(question, answer);
        });
    }

    pub fn set_link_scheme_answer(&self, scheme: &str, answer: Answer) {
        self.change(|holding| {
            holding.link_schemes.insert(scheme.to_owned(), answer);
        });
    }

    pub fn set_role(&self, role: Role, answer: Answer) {
        self.change(|holding| {
            holding.roles.insert(role, answer);
        });
    }

    pub fn set_machines(&self, machines: &[&str]) {
        let machines = machines.iter().map(|id| (*id).to_owned()).collect();
        self.change(|holding| holding.machines = machines);
    }

    pub fn set_machine_answer(&self, id: &str) {
        self.change(|holding| holding.machine_answer = Some(id.to_owned()));
    }

    pub fn set_audio_output_answer(&self, id: &str) {
        self.change(|holding| holding.audio_output_answer = Some(id.to_owned()));
    }

    pub fn set_file_dialog_answer(&self, dialog: FileDialog, paths: Vec<PathBuf>) {
        self.change(|holding| {
            holding.file_dialog_answers.insert(dialog, paths);
        });
    }

    /// Each ask so far, in order.
    pub fn asked(&self) -> Vec<Asked> {
        locked(&self.asks)
            .iter()
            .map(|ask| ask.asked.clone())
            .collect()
    }

    /// Answers every ask waiting with `answer`; none is as nobody answered.
    pub fn answer_waiting(&self, answer: Option<Answer>) {
        for ask in locked(&self.asks).iter_mut() {
            if let Some(waiting) = ask.answer.take() {
                let _ = waiting.send(answer);
            }
        }
    }

    /// Each file or folder handed back to be kept, in order.
    pub fn picked(&self) -> Vec<Mount> {
        locked(&self.picked).clone()
    }

    /// Each machine handed back to be kept, in order.
    pub fn machines_kept(&self) -> Vec<String> {
        locked(&self.machines_kept).clone()
    }

    /// Each settings page opened so far, in order.
    pub fn settings_opened(&self) -> Vec<Switch> {
        locked(&self.settings)
            .iter()
            .map(|opened| opened.switch)
            .collect()
    }

    /// The user leaves every settings page open.
    pub fn leave_settings(&self) {
        for opened in locked(&self.settings).iter_mut() {
            if let Some(leave) = opened.leave.take() {
                let _ = leave.send(());
            }
        }
    }

    /// How often the answer set for `dialog` was read.
    pub fn file_dialog_answer_reads(&self, dialog: FileDialog) -> usize {
        locked(&self.dialog_answer_reads)
            .get(&dialog)
            .copied()
            .unwrap_or(0)
    }

    fn holding(&self) -> MutexGuard<'_, Holding> {
        locked(&self.holding)
    }

    /// Changes what holds by `change`, heard by every wait for a change.
    fn change(&self, change: impl FnOnce(&mut Holding)) {
        change(&mut self.holding());
        for waiting in locked(&self.waiting).drain(..) {
            let _ = waiting.send(());
        }
    }

    /// The answer `answer` reads from what holds, where the test set one, or else an ask of
    /// `asked`, waiting for the test: read and kept under one lock, so a setting or an answer the
    /// test gives meanwhile either is read here or finds the ask waiting.
    fn answered_or_asked(
        &self,
        answer: impl FnOnce(&Holding) -> Option<Answer>,
        asked: Asked,
    ) -> AnswerFuture {
        let holding = self.holding();
        if let Some(answer) = answer(&holding) {
            return Box::pin(ready(Some(answer)));
        }
        let (answer, answered) = oneshot::channel();
        locked(&self.asks).push(Ask {
            asked,
            answer: Some(answer),
        });
        drop(holding);
        self.changes.announce();
        Box::pin(answered.map(|answer| answer.unwrap_or(None)))
    }
}

impl ProgramGrants for TestGrants {
    fn network(&self) -> NetworkGrant {
        self.holding().network.clone()
    }

    fn local_network(&self) -> bool {
        self.holding().local_network
    }

    fn clipboard_read(&self) -> bool {
        self.holding().clipboard_read
    }

    fn clipboard_write(&self) -> bool {
        self.holding().clipboard_write
    }

    fn file_system(&self) -> FileSystemGrant {
        self.holding().file_system.clone()
    }

    fn answer(&self, question: Question) -> Option<Answer> {
        self.holding().answers.get(&question).copied()
    }

    fn ask(&self, question: Question) -> AnswerFuture {
        let answer = |holding: &Holding| holding.answers.get(&question).copied();
        self.answered_or_asked(answer, Asked::Question(question))
    }

    fn link_scheme_answer(&self, scheme: &str) -> Option<Answer> {
        self.holding().link_schemes.get(scheme).copied()
    }

    fn ask_to_open_links(&self, scheme: &str) -> AnswerFuture {
        let answer = |holding: &Holding| holding.link_schemes.get(scheme).copied();
        self.answered_or_asked(answer, Asked::LinkScheme(scheme.to_owned()))
    }

    fn open_settings(&self, switch: Switch) -> SettingsClosedFuture {
        let (leave, left) = oneshot::channel();
        locked(&self.settings).push(OpenedSettings {
            switch,
            leave: Some(leave),
        });
        self.changes.announce();
        Box::pin(left.map(|_left| ()))
    }

    fn machines(&self) -> Vec<String> {
        self.holding().machines.clone()
    }

    fn keep_machine(&self, id: &str) {
        locked(&self.machines_kept).push(id.to_owned());
        self.changes.announce();
    }

    fn keep_picked(&self, mount: Mount) {
        locked(&self.picked).push(mount);
        self.changes.announce();
    }

    fn machine_answer(&self) -> Option<String> {
        self.holding().machine_answer.clone()
    }

    fn audio_output_answer(&self) -> Option<String> {
        self.holding().audio_output_answer.clone()
    }

    /// Read and counted under one lock, then announced: a read is counted, and its waiter woken,
    /// only once it has read what holds.
    fn file_dialog_answer(&self, dialog: FileDialog) -> Option<Vec<PathBuf>> {
        let holding = self.holding();
        let answer = holding.file_dialog_answers.get(&dialog).cloned();
        *locked(&self.dialog_answer_reads).entry(dialog).or_default() += 1;
        drop(holding);
        self.changes.announce();
        answer
    }

    fn role(&self, role: Role) -> Option<Answer> {
        self.holding().roles.get(&role).copied()
    }

    fn ask_for_role(&self, role: Role) -> AnswerFuture {
        let answer = |holding: &Holding| holding.roles.get(&role).copied();
        self.answered_or_asked(answer, Asked::Role(role))
    }

    fn changed(&self) -> ChangedFuture {
        let (changed, heard) = oneshot::channel();
        locked(&self.waiting).push(changed);
        Box::pin(heard.map(|_heard| ()))
    }
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
