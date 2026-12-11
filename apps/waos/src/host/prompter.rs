//! Waft-backed `Prompter` presenting a confirmation window (desktop) or an in-window overlay
//! modal (`--phone` / iOS Deck) for runtime capability requests.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use tokio::sync::{mpsc, oneshot};
use waft::{App, Context, Entity, ViewId, WindowConfig};
use waft_embedder::{WindowBackground, WindowLevel};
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

enum PromptOverlayCmd {
    Push(u64, PermissionPromptModel),
    Remove(u64),
}

/// Reactive overlay queue holding pending permission prompts when the shell runs in single-window
/// mode (iOS / `--phone` Deck).
#[derive(Default)]
pub struct PromptOverlay {
    queue: Vec<(u64, PermissionPromptModel)>,
}

impl PromptOverlay {
    /// Creates `Entity<PromptOverlay>`, attaches it to `prompter`, and runs its main-thread loop.
    pub fn start(app: &mut App, prompter: &WaftPrompter) -> Entity<Self> {
        let (tx, mut rx) = mpsc::unbounded_channel();
        prompter.attach_overlay_sender(tx);
        let entity = app.new_entity(|_| Self::default());
        let loop_entity = entity.clone();
        app.spawn(async move |cx| {
            while let Some(cmd) = rx.recv().await {
                cx.update(|app| {
                    loop_entity.update(app, |overlay, cx| match cmd {
                        PromptOverlayCmd::Push(id, model) => overlay.push(id, model, cx),
                        PromptOverlayCmd::Remove(id) => overlay.remove(id, cx),
                    });
                });
            }
        });
        entity
    }

    pub fn current(&self) -> Option<(u64, &PermissionPromptModel)> {
        self.queue.first().map(|(id, model)| (*id, model))
    }

    fn push(&mut self, id: u64, model: PermissionPromptModel, cx: &mut Context<Self>) {
        self.queue.push((id, model));
        cx.notify();
    }

    fn remove(&mut self, id: u64, cx: &mut Context<Self>) {
        let before = self.queue.len();
        self.queue.retain(|(entry_id, _)| *entry_id != id);
        if self.queue.len() != before {
            cx.notify();
        }
    }
}

struct PendingPrompt {
    model: PermissionPromptModel,
    reply: oneshot::Sender<Decision>,
}

/// Interactive `Prompter` that either opens a standalone Waft confirmation window (desktop) or
/// overlays a prompt card inside the Deck (`--phone` / iOS) and caches approved
/// `(requester, capability)` pairs for the current session.
pub struct WaftPrompter {
    main: MainThread,
    next_id: AtomicU64,
    approved: Mutex<HashSet<(String, String)>>,
    pending: Mutex<HashMap<u64, PendingPrompt>>,
    overlay_tx: Mutex<Option<mpsc::UnboundedSender<PromptOverlayCmd>>>,
}

impl WaftPrompter {
    pub fn new(main: MainThread) -> Arc<Self> {
        Arc::new(Self {
            main,
            next_id: AtomicU64::new(1),
            approved: Mutex::new(HashSet::new()),
            pending: Mutex::new(HashMap::new()),
            overlay_tx: Mutex::new(None),
        })
    }

    fn attach_overlay_sender(&self, tx: mpsc::UnboundedSender<PromptOverlayCmd>) {
        *self.overlay_tx.lock().unwrap_or_else(|p| p.into_inner()) = Some(tx);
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

    /// Completes a pending prompt with `decision`, removing it from the overlay or closing its
    /// standalone dialog window.
    pub fn resolve(&self, id: u64, decision: Decision, app: &mut App, view_id: Option<ViewId>) {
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
        if let Some(tx) = self
            .overlay_tx
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
        {
            let _ = tx.send(PromptOverlayCmd::Remove(id));
        }
        if let Some(window) =
            view_id.and_then(|vid| app.platform().view(vid).and_then(|v| v.window()))
        {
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
            .insert(
                id,
                PendingPrompt {
                    model: model.clone(),
                    reply: tx,
                },
            );

        let overlay_tx = self
            .overlay_tx
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        if let Some(overlay_tx) = overlay_tx {
            let _ = overlay_tx.send(PromptOverlayCmd::Push(id, model));
        } else {
            let tag = format!("{PROMPT_VIEW_PREFIX}{id}");
            self.main.dispatch(move |app| {
                let config = WindowConfig {
                    title: "Permission Request".to_owned(),
                    size: [300.0, 268.0],
                    decorations: false,
                    resizable: false,
                    level: WindowLevel::AlwaysOnTop,
                    background: WindowBackground::Transparent,
                    shadow: true,
                    ..WindowConfig::default()
                };
                if let Err(err) = app.platform().request_view(config, Some(tag)) {
                    tracing::error!("failed to open permission prompt window: {err}");
                }
            });
        }

        rx.await.unwrap_or(Decision::Deny)
    }
}
