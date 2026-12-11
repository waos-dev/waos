//! Waft-backed `Prompter` presenting a native confirmation window for runtime capability requests.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use tokio::sync::oneshot;
use waft::{App, ViewId, WindowConfig};
use waos_cap_permissions::{Decision, PermissionRequest, Prompter};

use super::MainThread;

/// `View::initial_data()` prefix identifying a permission confirmation window.
pub const PROMPT_VIEW_PREFIX: &str = "waos:prompt:";

/// Immutable view-model rendered by [`crate::ui::permission_dialog::PermissionDialog`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PermissionPromptModel {
    pub requester: String,
    pub capability: String,
    pub reason: Option<String>,
}

struct PendingPrompt {
    model: PermissionPromptModel,
    reply: oneshot::Sender<Decision>,
}

/// Interactive `Prompter` that opens a Waft confirmation window on the main thread and caches
/// approved `(requester, capability)` pairs for the current session.
pub struct WaftPrompter {
    main: MainThread,
    next_id: AtomicU64,
    approved: Mutex<HashSet<(String, String)>>,
    pending: Mutex<HashMap<u64, PendingPrompt>>,
}

impl WaftPrompter {
    pub fn new(main: MainThread) -> Arc<Self> {
        Arc::new(Self {
            main,
            next_id: AtomicU64::new(1),
            approved: Mutex::new(HashSet::new()),
            pending: Mutex::new(HashMap::new()),
        })
    }

    /// Parses a `waos:prompt:<id>` view tag into its prompt ID.
    pub fn parse_view_tag(tag: Option<&str>) -> Option<u64> {
        tag?.strip_prefix(PROMPT_VIEW_PREFIX)?.parse().ok()
    }

    /// Returns the prompt view-model for `id` while it is awaiting a decision.
    pub fn model(&self, id: u64) -> Option<PermissionPromptModel> {
        self.pending
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&id)
            .map(|p| p.model.clone())
    }

    /// Completes a pending prompt with `decision` and closes its dialog window.
    pub fn resolve(&self, id: u64, decision: Decision, app: &mut App, view_id: ViewId) {
        let pending = self
            .pending
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&id);
        if let Some(pending) = pending {
            if decision == Decision::Allow {
                self.approved
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .insert((pending.model.requester, pending.model.capability));
            }
            let _ = pending.reply.send(decision);
        }
        if let Some(window) = app.platform().view(view_id).and_then(|v| v.window()) {
            window.close();
        }
    }
}

#[async_trait]
impl Prompter for WaftPrompter {
    async fn prompt(&self, requester: &str, request: &PermissionRequest) -> Decision {
        let key = (requester.to_owned(), request.capability.clone());
        if self
            .approved
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .contains(&key)
        {
            return Decision::Allow;
        }

        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        let model = PermissionPromptModel {
            requester: requester.to_owned(),
            capability: request.capability.clone(),
            reason: request.reason.clone(),
        };
        self.pending
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(id, PendingPrompt { model, reply: tx });

        let tag = format!("{PROMPT_VIEW_PREFIX}{id}");
        self.main.dispatch(move |app| {
            let config = WindowConfig {
                title: "Permission Request".to_owned(),
                size: [420.0, 220.0],
                resizable: false,
                ..WindowConfig::default()
            };
            if let Err(err) = app.platform().request_view(config, Some(tag)) {
                tracing::error!("failed to open permission prompt window: {err}");
            }
        });

        rx.await.unwrap_or(Decision::Deny)
    }
}
