//! What is installed ([`WaOSPackages`]): the apps, their icons and each change of them; installing
//! a package from a file, what a source lists, or a developer's build; removing an app; and the
//! installs and removals under way. Each install runs on WaOS's own runtime, whoever asks.
//!
//! Installing and removing an app are use cases over several owners, each asked in order, as a
//! system ends an app it updates or uninstalls: an install puts the new version in place, then
//! has the app instances stop the version that runs, which ends `Replaced`, and answers its
//! session after; a removal begins (its installs cancelled, the app's lock held, the change
//! numbered), has the app instances stop the app and refuse to start it, has app storage and
//! Permissions forget it, takes it out of the record last, so a removal cut short leaves it
//! installed, to remove again, then forgets its days. Each change carries the package manager's
//! number to the app instances, which is how no start of an older version lands after it.

use std::collections::BTreeSet;
use std::future::Future;
use std::path::Path;
use std::sync::Arc;

use crate::app_instances::PackageChange;
use crate::services::packages::{
    Caller, DevelopmentBuild, InstallError, InstallSession, InstallSessionInfo, InstalledProgram,
    Origin, PackageContent, RemoveError,
};
use crate::services::sources::Source;
use anyhow::Context as _;
use futures::StreamExt as _;
use futures::future::{Either, ready};
use tokio::sync::watch;
use waos_package::{ListedProgram, Manifest, ProgramId};

use crate::Services;

/// WaOS's calls about what is installed.
pub struct WaOSPackages {
    pub(crate) waos: Arc<Services>,
}

impl WaOSPackages {
    /// Every installed app, by id.
    pub fn installed(&self) -> Vec<InstalledProgram> {
        self.waos.packages.installed()
    }

    /// Whether the app `app` is built in: carried by the running WaOS, which installs it, and
    /// which nothing removes or replaces while WaOS carries it.
    pub fn is_built_in(&self, app: &ProgramId) -> bool {
        self.waos.packages.is_built_in(app)
    }

    /// The apps the running WaOS carries, built in.
    pub fn built_in(&self) -> BTreeSet<ProgramId> {
        self.waos.packages.built_in().clone()
    }

    /// The installed app `app`; none when it is not installed.
    pub fn get(&self, app: &ProgramId) -> Option<InstalledProgram> {
        self.waos.packages.installed_program(app)
    }

    /// The icon of the installed app `app`, a square PNG's bytes; none where it has none.
    pub fn icon(&self, app: &ProgramId) -> Option<Arc<[u8]>> {
        self.waos.packages.icon(app)
    }

    /// A count that moves at each change of what is installed, from now on.
    pub fn changes(&self) -> watch::Receiver<u64> {
        self.waos.packages.installed_changes()
    }

    /// Installs, for the user, the package of `app` at `package`, a new app or an update, its file
    /// read as the install takes it in: the install begins at once, among
    /// [`installing`](Self::installing), and the future resolves once it has ended.
    pub fn install_file(
        &self,
        app: &ProgramId,
        package: &Path,
    ) -> impl Future<Output = Result<InstalledProgram, InstallError>> + Send + 'static {
        let file = package.to_path_buf();
        let size = std::fs::metadata(&file).ok().map(|metadata| metadata.len());
        let bytes = futures::stream::once(async move {
            let read = tokio::task::spawn_blocking(move || std::fs::read(&file)).await;
            read.unwrap_or_else(|error| Err(std::io::Error::other(error)))
        });
        // The app's name and icon are inside the package, not read yet.
        let content = PackageContent::Package {
            app: app.clone(),
            name: None,
            icon: None,
            bytes: bytes.boxed(),
            size,
        };
        let session = self.install(content, Caller::User);
        async move { session.finished().await }
    }

    /// Installs, for the user, `app` as `source` lists it, a new app or an update: its package
    /// downloaded, and installed as it arrives. The install begins at once, among
    /// [`installing`](Self::installing) with the listing's name and its icon as the sources keep
    /// it from when it was shown, and the future, which downloads, resolves once it has ended.
    pub fn install_listed(
        &self,
        source: &Source,
        app: &ListedProgram,
    ) -> impl Future<Output = Result<InstalledProgram, InstallError>> + Send + 'static {
        let (sender, bytes) = futures::channel::mpsc::unbounded();
        let icon = (app.icon.as_ref())
            .and_then(|icon| self.waos.sources.kept_picture(source, icon))
            .map(Arc::from);
        let content = PackageContent::Package {
            app: app.id.clone(),
            name: Some(app.name.clone()),
            icon,
            bytes: bytes.boxed(),
            size: None,
        };
        let session = self.install(content, Caller::User);
        let (sources, source, listed) = (self.waos.sources.clone(), source.clone(), app.clone());
        async move {
            let downloading = async {
                let sender = sender;
                let download = match sources.download(&source, &listed).await {
                    Ok(download) => download,
                    Err(error) => {
                        let _ = sender.unbounded_send(Err(std::io::Error::other(error)));
                        return;
                    }
                };
                if let Some(size) = download.size {
                    session.set_size(size);
                }
                let mut bytes = download.bytes;
                while let Some(part) = bytes.next().await {
                    // A session cancelled takes no more.
                    if sender.unbounded_send(part).is_err() {
                        return;
                    }
                }
            };
            let ((), installed) = futures::join!(downloading, session.finished());
            installed
        }
    }

    /// Whether the development install `app` holds a component of SHA-256 `component_sha256`
    /// and `length` bytes, so a developer's tool need not send it again.
    pub async fn holds_component(
        &self,
        app: &ProgramId,
        component_sha256: &[u8; 32],
        length: u64,
    ) -> bool {
        let same_digest = self.get(app).is_some_and(|installed| {
            installed.origin
                == Origin::Development {
                    component_sha256: *component_sha256,
                }
        });
        let same_length = self
            .waos
            .packages
            .lock(app)
            .await
            .version()
            .map(|version| version.component())
            .and_then(|component| std::fs::metadata(component).ok())
            .is_some_and(|metadata| metadata.len() == length);
        same_digest && same_length
    }

    /// Begins installing, for a developer's tool, the development build of `manifest` with `icon`,
    /// its component of SHA-256 `component_sha256` `component`, or where none, the one the
    /// development install holds already. Answers none where that build is installed as it is,
    /// so installing it again would change nothing.
    pub async fn install_development(
        &self,
        manifest: &Manifest,
        component_sha256: &[u8; 32],
        component: Option<Vec<u8>>,
        icon: Option<Vec<u8>>,
    ) -> anyhow::Result<Option<InstallSession>> {
        let packages = &self.waos.packages;
        if packages.holds_development(manifest, component_sha256, icon.as_deref()) {
            return Ok(None);
        }
        let component = match component {
            Some(component) => component,
            None => {
                let held = packages
                    .lock(&manifest.id().development())
                    .await
                    .version()
                    .context("the development install went meanwhile")?
                    .component();
                tokio::task::spawn_blocking(move || std::fs::read(held))
                    .await
                    .context("the read's thread")??
            }
        };
        let build = DevelopmentBuild {
            manifest: manifest.clone(),
            component,
            icon,
        };
        let content = PackageContent::Development(build);
        Ok(Some(self.install(content, Caller::DeveloperTools)))
    }

    /// Removes the installed app `app`, with everything WaOS keeps of it, each owner forgetting
    /// its part: its instance, where one runs, is stopped first; its own folders and its settings
    /// go; then it goes out of the record, last, so a removal cut short leaves it installed, to
    /// remove again. Its days go after, since they are kept only of an app installed: what a
    /// crash left of them goes as the activity record opens next. An app not installed is refused.
    pub fn remove(
        &self,
        app: &ProgramId,
    ) -> impl Future<Output = Result<(), RemoveError>> + Send + 'static {
        if self.get(app).is_none() {
            return Either::Left(ready(Err(RemoveError::NotInstalled(app.clone()))));
        }
        let removal = self.waos.packages.begin_removal(app);
        let instances = Arc::clone(&self.waos.app_instances);
        let (storage, permissions) = (self.waos.storage.clone(), self.waos.permissions.clone());
        let (activity, app) = (self.waos.activity.clone(), app.clone());
        Either::Right(async move {
            let removal = removal.await?;
            let removed = PackageChange::Removed(removal.sequence());
            instances.stop_for_change(&app, removed).await;
            let forgotten = app.clone();
            blocking(move || {
                storage.forget(&forgotten)?;
                permissions.forget(&forgotten)
            })
            .await
            .map_err(RemoveError::Forgetting)?;
            removal.commit().await?;
            blocking(move || activity.forget(&app)).await;
            Ok(())
        })
    }

    /// The installs in flight now, and each change of them from now on.
    pub fn installing(&self) -> watch::Receiver<Vec<InstallSessionInfo>> {
        self.waos.packages.sessions()
    }

    /// The apps being removed now, and each change of them from now on.
    pub fn removing(&self) -> watch::Receiver<BTreeSet<ProgramId>> {
        self.waos.packages.removing()
    }

    /// Begins installing `content` for `caller`, its work on WaOS's own runtime.
    fn install(&self, content: PackageContent, caller: Caller) -> InstallSession {
        let (session, installing) = self.begin_install(content, caller);
        self.waos.runtime.spawn(installing);
        session
    }

    /// Begins installing `content` for `caller`: answers the session, among
    /// [`installing`](Self::installing) at once, and the install, which runs once awaited and
    /// answers the session once it has ended.
    pub(crate) fn begin_install(
        &self,
        content: PackageContent,
        caller: Caller,
    ) -> (InstallSession, impl Future<Output = ()> + Send + 'static) {
        let (session, request) = self.waos.packages.install(&content, caller);
        let instances = Arc::clone(&self.waos.app_instances);
        let installing = async move {
            let installed = request.install(content).await;
            if let Ok(installed) = &installed {
                let replaced = PackageChange::Replaced(installed.sequence);
                instances.stop_for_change(request.app(), replaced).await;
            }
            request.answer(installed.map(|installed| installed.program));
        };
        (session, installing)
    }
}

/// What `work`, which removes files, answers, run on tokio's threads for blocking work; a panic
/// there goes on here.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|error| std::panic::resume_unwind(error.into_panic()))
}

#[cfg(test)]
mod tests;
