//! [`Permissions`]: what the user lets each app use, held in memory over its store, so a check
//! reads no file, and written through to the store under one lock, each change heard by every
//! [`Permissions::changed`] asked for before it; and the questions being asked of the user now
//! (`asking`), through the prompts of the shell once it is handed them; until then a question
//! is answered by nobody. An app's settings are kept whether or not it is installed: `waos
//! settings set` answers ahead for an id before its install, so an app's own are forgotten only
//! as it is removed ([`Permissions::forget`]).
//!
//! The invariant: two changes never interleave, and a forget never lands inside a change, as
//! every change holds the one lock from its read to its write.

use std::collections::HashMap;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex};

use tokio::sync::{Notify, watch};
use waos_capabilities::{ChangedFuture, ProgramGrants};
use waos_package::ProgramId;

use crate::services::permissions::asking::Asking;
use crate::services::permissions::grants::AppGrants;
use crate::services::permissions::settings::{AppSettings, GlobalSettings, Holding};
use crate::services::permissions::settings_store::locked;
use crate::services::permissions::{AskedQuestion, Prompts, SettingsError, SettingsStore};

/// What the user lets each app use. Clones are the same.
#[derive(Clone)]
pub struct Permissions {
    shared: Arc<Shared>,
}

/// What a [`Permissions`] and its apps' grants share.
pub(crate) struct Shared {
    store: Arc<dyn SettingsStore>,
    /// What asks the user, while there is a shell: before it is handed, and once WaOS lets go of
    /// it, nobody does.
    prompts: Mutex<Option<Arc<dyn Prompts>>>,
    /// The questions being asked now, by what each asks.
    pub(crate) asking: Mutex<HashMap<AskedQuestion, Asking>>,
    /// The questions being asked now, in the order asked, for whoever shows or reports them.
    pub(crate) asked: watch::Sender<Vec<AskedQuestion>>,
    /// Tells one asking from the next.
    pub(crate) serials: AtomicU64,
    /// The settings read so far, held for one read or one change at a time.
    held: Mutex<Held>,
    changed: Arc<Notify>,
}

/// The settings read from the store so far.
#[derive(Default)]
struct Held {
    global: Option<GlobalSettings>,
    apps: HashMap<ProgramId, AppSettings>,
}

impl Permissions {
    /// What the user lets each app use, kept in `store`; nobody asks the user until it is handed
    /// what asks ([`set_prompts`](Self::set_prompts)).
    pub fn open(store: Arc<dyn SettingsStore>) -> Permissions {
        Permissions {
            shared: Arc::new(Shared {
                store,
                prompts: Mutex::default(),
                asking: Mutex::default(),
                asked: watch::Sender::default(),
                serials: AtomicU64::new(0),
                held: Mutex::default(),
                changed: Arc::default(),
            }),
        }
    }

    /// Asks the user through `prompts` from now on: the shell's, handed once. An error where it
    /// was handed some already, which it keeps.
    pub fn set_prompts(&self, prompts: Arc<dyn Prompts>) -> anyhow::Result<()> {
        let mut asking = locked(&self.shared.prompts);
        anyhow::ensure!(
            asking.is_none(),
            "the permissions ask through other prompts already"
        );
        *asking = Some(prompts);
        Ok(())
    }

    /// Asks the user nothing from now on, letting go of the prompts, as WaOS lets go of its
    /// shell: a question is then answered by nobody.
    pub fn clear_prompts(&self) {
        locked(&self.shared.prompts).take();
    }

    /// One app's permissions, as its run is handed them: read live, so a change the user makes
    /// holds from the run's next check; its questions name it `name`, as its user knows it.
    pub fn of(&self, app: &ProgramId, name: &str) -> Arc<dyn ProgramGrants> {
        Arc::new(AppGrants {
            shared: Arc::clone(&self.shared),
            app: app.clone(),
            name: name.to_owned(),
        })
    }

    /// Whether the user keeps a record of what `app` does; not where its settings cannot be
    /// read, as nothing granted keeps the least.
    pub fn keeps_record(&self, app: &ProgramId) -> bool {
        self.shared.both(app).is_ok_and(|(global, own)| {
            Holding {
                global: &global,
                own: &own,
            }
            .keeps_record()
        })
    }

    /// The settings every app follows until the user sets its own.
    pub fn global_settings(&self) -> Result<GlobalSettings, SettingsError> {
        self.shared.global_settings()
    }

    /// Changes the global settings as `change` does; every app without its own hears it.
    pub fn change_global_settings(
        &self,
        change: impl FnOnce(&mut GlobalSettings),
    ) -> Result<(), SettingsError> {
        self.shared.change_global(change)
    }

    /// The app's own settings, each the global one until the user sets it: those of an app
    /// installed, run, or set before either.
    pub fn app_settings(&self, app: &ProgramId) -> Result<AppSettings, SettingsError> {
        self.shared.app_settings(app)
    }

    /// Changes the app's own settings as `change` does, installed or not yet; the app hears it.
    /// Refused where `removing`, the rule of the apps being removed, holds the app: checked under
    /// the lock a forget takes too, so a change lands before the app's settings are forgotten, and
    /// goes with them, or is refused.
    pub fn change_app_settings(
        &self,
        app: &ProgramId,
        removing: impl FnOnce(&ProgramId) -> bool,
        change: impl FnOnce(&mut AppSettings),
    ) -> Result<(), SettingsError> {
        let mut held = self.shared.held();
        if removing(app) {
            return Err(SettingsError::Removing(app.clone()));
        }
        self.shared
            .change_app_in(&mut held, app, |_global, settings| change(settings))
    }

    /// Forgets the app's own settings, as it is removed: what was kept of it, and its file; every
    /// app hears it. A setting asked for later starts from the global ones again.
    pub fn forget(&self, app: &ProgramId) -> std::io::Result<()> {
        self.shared.forget(app)
    }

    /// Resolves at the next change of any settings, the global ones or an app's own.
    pub fn changed(&self) -> ChangedFuture {
        self.shared.changed()
    }

    /// The questions being asked of the user now, in the order asked, and each change of them
    /// from now on, for whoever shows or reports them.
    pub fn asking(&self) -> watch::Receiver<Vec<AskedQuestion>> {
        self.shared.asked.subscribe()
    }
}

impl Shared {
    /// What asks the user now; none before there is a shell, or after.
    pub(crate) fn prompts(&self) -> Option<Arc<dyn Prompts>> {
        locked(&self.prompts).clone()
    }

    pub(crate) fn global_settings(&self) -> Result<GlobalSettings, SettingsError> {
        let mut held = self.held();
        self.global_in(&mut held)
    }

    pub(crate) fn app_settings(&self, app: &ProgramId) -> Result<AppSettings, SettingsError> {
        let mut held = self.held();
        self.app_in(&mut held, app)
    }

    /// The global settings and the app's own.
    pub(crate) fn both(
        &self,
        app: &ProgramId,
    ) -> Result<(GlobalSettings, AppSettings), SettingsError> {
        let mut held = self.held();
        Ok((self.global_in(&mut held)?, self.app_in(&mut held, app)?))
    }

    pub(crate) fn change_global(
        &self,
        change: impl FnOnce(&mut GlobalSettings),
    ) -> Result<(), SettingsError> {
        let mut held = self.held();
        let mut settings = self.global_in(&mut held)?;
        change(&mut settings);
        self.store.save_global(&settings)?;
        held.global = Some(settings);
        self.changed.notify_waiters();
        Ok(())
    }

    /// Changes the app's own settings as `change` does, given the global ones and its own.
    pub(crate) fn change_app_with_global(
        &self,
        app: &ProgramId,
        change: impl FnOnce(&GlobalSettings, &mut AppSettings),
    ) -> Result<(), SettingsError> {
        let mut held = self.held();
        self.change_app_in(&mut held, app, change)
    }

    /// [`change_app_with_global`](Self::change_app_with_global), over `held`, the settings held
    /// for this change.
    fn change_app_in(
        &self,
        held: &mut Held,
        app: &ProgramId,
        change: impl FnOnce(&GlobalSettings, &mut AppSettings),
    ) -> Result<(), SettingsError> {
        let global = self.global_in(held)?;
        let mut settings = self.app_in(held, app)?;
        change(&global, &mut settings);
        self.store.save(app, &settings)?;
        held.apps.insert(app.clone(), settings);
        self.changed.notify_waiters();
        Ok(())
    }

    pub(crate) fn change_app(
        &self,
        app: &ProgramId,
        change: impl FnOnce(&mut AppSettings),
    ) -> Result<(), SettingsError> {
        self.change_app_with_global(app, |_global, settings| change(settings))
    }

    pub(crate) fn changed(&self) -> ChangedFuture {
        Box::pin(Arc::clone(&self.changed).notified_owned())
    }

    fn forget(&self, app: &ProgramId) -> std::io::Result<()> {
        let mut held = self.held();
        self.store.forget(app)?;
        held.apps.remove(app);
        self.changed.notify_waiters();
        Ok(())
    }

    /// The settings held, for one read or one change.
    fn held(&self) -> std::sync::MutexGuard<'_, Held> {
        locked(&self.held)
    }

    fn global_in(&self, held: &mut Held) -> Result<GlobalSettings, SettingsError> {
        if let Some(settings) = &held.global {
            return Ok(settings.clone());
        }
        let settings = self.store.load_global()?;
        held.global = Some(settings.clone());
        Ok(settings)
    }

    fn app_in(&self, held: &mut Held, app: &ProgramId) -> Result<AppSettings, SettingsError> {
        if let Some(settings) = held.apps.get(app) {
            return Ok(settings.clone());
        }
        let settings = self.store.load(app)?.unwrap_or_default();
        held.apps.insert(app.clone(), settings.clone());
        Ok(settings)
    }
}
