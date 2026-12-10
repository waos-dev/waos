//! Interactive terminal `Prompter` for CLI permission requests.

use std::io::{self, Write};

use async_trait::async_trait;
use waos_cap_permissions::{Decision, PermissionRequest, Prompter};

/// Prompts the user on stderr/stdin for each dynamic permission request.
pub struct TerminalPrompter;

#[async_trait]
impl Prompter for TerminalPrompter {
    async fn prompt(&self, requester: &str, request: &PermissionRequest) -> Decision {
        let requester = requester.to_owned();
        let request = request.clone();
        tokio::task::spawn_blocking(move || ask_terminal(&requester, &request))
            .await
            .unwrap_or(Decision::Deny)
    }
}

fn ask_terminal(requester: &str, request: &PermissionRequest) -> Decision {
    let mut stderr = io::stderr().lock();
    let _ = match &request.reason {
        Some(reason) => write!(
            stderr,
            "[waos] `{requester}` requests `{}` ({reason}). Allow? [y/N]: ",
            request.capability
        ),
        None => write!(
            stderr,
            "[waos] `{requester}` requests `{}`. Allow? [y/N]: ",
            request.capability
        ),
    };
    let _ = stderr.flush();

    let mut line = String::new();
    if io::stdin().read_line(&mut line).is_err() {
        return Decision::Deny;
    }
    match line.trim().to_ascii_lowercase().as_str() {
        "y" | "yes" => Decision::Allow,
        _ => Decision::Deny,
    }
}
