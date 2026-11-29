//! The shell's prompts as the permissions ask through them ([`ShellPrompts`]): the shell is the
//! engine's and the permissions' both, so each keeps it whole, and the permissions reach its
//! prompts through it.

use std::sync::Arc;

use waos_capabilities::{AnswerFuture, App, Prompts, Question, Role, SettingsClosedFuture, Switch};
use waos_engine::Shell;

/// The prompts of `Shell`, reached through it.
pub(crate) struct ShellPrompts(pub(crate) Arc<Shell>);

impl Prompts for ShellPrompts {
    fn ask(&self, app: &App, question: Question) -> AnswerFuture {
        self.0.prompts.ask(app, question)
    }

    fn ask_to_open_links(&self, app: &App, scheme: &str) -> AnswerFuture {
        self.0.prompts.ask_to_open_links(app, scheme)
    }

    fn ask_for_role(&self, app: &App, role: Role) -> AnswerFuture {
        self.0.prompts.ask_for_role(app, role)
    }

    fn open_settings(&self, app: &App, switch: Switch) -> SettingsClosedFuture {
        self.0.prompts.open_settings(app, switch)
    }
}
