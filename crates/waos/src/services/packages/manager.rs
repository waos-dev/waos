//! The package manager: the record of what is installed, and the one place it changes.
//!
//! The invariants a later editor will break:
//! - Everything that changes an app, or loads or compiles its installed code, holds the app's
//!   lock ([`AppLock`], as Chrome's web-app commands take one on an app), so two loads share one
//!   compile and no change lands inside a load. A session's receiving, checking and compiling take
//!   no lock, since nothing installed changes then: an open of the old version is not held back
//!   for a minute's download.
//! - Each change of an app takes the next [`SequenceNumber`] under the app's lock, as it lands (an
//!   install's commit) or as it begins (a removal), and a load answers the number with the version
//!   it read under the same lock: whoever runs apps can tell a load older than a change from one
//!   after it. The package manager stops no app; WaOS's install and removal do.
//! - A session checks its update again under the lock, against what was installed meanwhile, and
//!   is cancelled until it takes the lock: once it has, it installs. A removal cancels its app's
//!   sessions and waits for them to end before it takes the lock, so no session installs the app
//!   it removed, and no file of theirs is open in the folder it moves. It holds the lock from its
//!   beginning to its commit, so what its caller does in between (the other owners forgetting the
//!   app) meets no install or open of it.
//! - An install is done only once its code is compiled, so an installed app opens at once.

use std::collections::{BTreeSet, HashMap};
use std::future::Future;
use std::io::Write as _;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use futures::StreamExt as _;
use futures::stream::BoxStream;
use tempfile::NamedTempFile;
use tokio::sync::{OwnedMutexGuard, oneshot, watch};
use waos_package::{Manifest, Package, PackageError, ProgramId, PublisherKey};

use crate::built_in_apps::BuiltInApp;
use crate::services::packages::error::{FolderError, InstallError, RemoveError};
use crate::services::packages::installed::{
    DevelopmentBuild, InstalledProgram, InstalledVersion, Origin,
};
use crate::services::packages::sessions::{
    Begun, Caller, InstallProgress, InstallSession, InstallSessionInfo, Sessions,
};
use crate::services::packages::store::{InstalledAppsStore, StagedVersion};

/// How much more of a package arrives before its session's watchers hear how far it is.
const RECEIVING_STEP: u64 = 256 * 1024;

/// A package's bytes, as they arrive: an error ends them, and the install with it.
pub type ByteStream = BoxStream<'static, std::io::Result<Vec<u8>>>;

/// What an install installs.
pub enum PackageContent {
    /// A `.wapk`'s bytes, and their length where known at the start (else told to the session
    /// later, [`InstallSession::set_size`]), of the app `app`: a package of another app is
    /// refused, as Android's session refuses one that is not of the package its caller named.
    /// The bytes may begin later, as a download's do; an error before any ends the install. Its
    /// session shows the app as `name` with `icon`, a square PNG's bytes, where whoever asked
    /// knows them, as from the listing it was asked from.
    Package {
        app: ProgramId,
        name: Option<String>,
        icon: Option<Arc<[u8]>>,
        bytes: ByteStream,
        size: Option<u64>,
    },
    /// A build from its source, as `waos install` sends it, installed as its app's development
    /// install.
    Development(DevelopmentBuild),
}

impl PackageContent {
    /// The app it installs.
    fn app(&self) -> ProgramId {
        match self {
            PackageContent::Package { app, .. } => app.clone(),
            PackageContent::Development(build) => build.manifest.id().development(),
        }
    }

    /// The name its session shows the app by: the one whoever asked said, or a development
    /// build's own.
    fn name(&self) -> Option<String> {
        match self {
            PackageContent::Package { name, .. } => name.clone(),
            PackageContent::Development(build) => Some(build.manifest.name().to_owned()),
        }
    }

    /// The icon its session shows the app with, likewise.
    fn icon(&self) -> Option<Arc<[u8]>> {
        match self {
            PackageContent::Package { icon, .. } => icon.clone(),
            PackageContent::Development(build) => build.icon.as_deref().map(Arc::from),
        }
    }

    /// The package's size where it is known at the start.
    fn size(&self) -> Option<u64> {
        match self {
            PackageContent::Package { size, .. } => *size,
            PackageContent::Development(_) => None,
        }
    }

    /// How far its install is at its start.
    fn first_progress(&self) -> InstallProgress {
        match self {
            PackageContent::Package { size, .. } => InstallProgress::Receiving {
                received: 0,
                total: *size,
            },
            PackageContent::Development(_) => InstallProgress::Installing,
        }
    }
}

/// What the package manager needs from the engine: compiling a component into its code folder.
pub trait CodeCompiler: Send + Sync {
    /// Compiles the component at `component` into `code`, its code folder. Blocks for seconds.
    fn compile(&self, component: &Path, code: &Path) -> anyhow::Result<()>;

    /// Whether the component at `component`, its code folder `code`, has current code: prebuilt
    /// code for its content, or code in `code` compiled by this compiler, with its settings, its
    /// way of running code and its wasmtime, as Android's `getDexOptNeeded` checks an app's oat
    /// file. The
    /// one check of whether an open compiles first; a failure to load is never taken for stale
    /// code.
    fn is_compiled(&self, component: &Path, code: &Path) -> bool;
}

/// The number of a change of what is installed, as Android's `PackageManager.getChangedPackages`
/// numbers them: each change of an app, an install committed or a removal begun, takes the next,
/// so of two changes of one app the later has the greater. An app unchanged since the package
/// manager opened has the first.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct SequenceNumber(u64);

#[cfg(test)]
impl SequenceNumber {
    /// The number of the `nth` change, as a test of whoever runs apps counts them.
    pub(crate) fn nth(nth: u64) -> SequenceNumber {
        SequenceNumber(nth)
    }
}

/// What an install that landed came to: the app as it is installed, and the number of the change.
pub struct InstallResult {
    pub program: InstalledProgram,
    pub sequence: SequenceNumber,
}

/// What [`PackageManager::load`] answers: the app as it is installed, the number of the change
/// that installed it, and what was made of its version.
pub struct LoadedVersion<T> {
    pub installed: InstalledProgram,
    pub sequence: SequenceNumber,
    pub value: T,
}

/// The apps installed on this device, and every change to them.
pub struct PackageManager {
    shared: Arc<Shared>,
}

/// What the package manager and its sessions' work share.
struct Shared {
    store: Arc<dyn InstalledAppsStore>,
    compiler: Arc<dyn CodeCompiler>,
    /// The apps the running WaOS carries, built in, which nothing removes or replaces.
    built_in: BTreeSet<ProgramId>,
    /// The number of the last change, and of each app's, taken under the app's lock.
    sequence: Mutex<Sequence>,
    /// Each app's lock.
    locks: Mutex<HashMap<ProgramId, Arc<tokio::sync::Mutex<()>>>>,
    sessions: Sessions,
    /// Counts the changes of what is installed.
    installs: watch::Sender<u64>,
    /// The apps being removed now.
    removing: watch::Sender<BTreeSet<ProgramId>>,
}

impl PackageManager {
    /// The apps installed in `store`, compiled with `compiler`; `built_in`, the apps the running
    /// WaOS carries, are built in while it carries them, as Android reads its system apps from the
    /// image it boots: a WaOS that no longer carries one leaves it an app like any other.
    pub fn new(
        store: Arc<dyn InstalledAppsStore>,
        compiler: Arc<dyn CodeCompiler>,
        built_in: BTreeSet<ProgramId>,
    ) -> PackageManager {
        let shared = Shared {
            store,
            compiler,
            built_in,
            sequence: Mutex::default(),
            locks: Mutex::default(),
            sessions: Sessions::default(),
            installs: watch::Sender::new(0),
            removing: watch::Sender::default(),
        };
        PackageManager {
            shared: Arc::new(shared),
        }
    }

    /// Whether the app `id` is built in: carried by the running WaOS, so that nothing but a WaOS
    /// that no longer carries it removes or replaces it.
    pub fn is_built_in(&self, id: &ProgramId) -> bool {
        self.shared.built_in.contains(id)
    }

    /// The apps the running WaOS carries, built in.
    pub fn built_in(&self) -> &BTreeSet<ProgramId> {
        &self.shared.built_in
    }

    /// Every installed app, by id. One whose files cannot be read is left out, and said so to
    /// whoever subscribes to `tracing`'s events.
    pub fn installed(&self) -> Vec<InstalledProgram> {
        let mut installed = self.shared.store.apps();
        installed.sort_by(|left, right| left.manifest.id().cmp(right.manifest.id()));
        installed
    }

    /// The installed app `id`; none when it is not installed, or its files cannot be read, which
    /// is said to whoever subscribes.
    pub fn installed_program(&self, id: &ProgramId) -> Option<InstalledProgram> {
        self.shared.store.app(id).unwrap_or_else(|error| {
            tracing::warn!("{id} cannot be read: {error}");
            None
        })
    }

    /// The icon of the installed app `id`, a square PNG's bytes; none when it is not installed,
    /// its development build had none, or its files cannot be read, which is said to whoever
    /// subscribes.
    pub fn icon(&self, id: &ProgramId) -> Option<Arc<[u8]>> {
        self.shared.store.icon(id)
    }

    /// Changes each time what is installed changes: an install, an update or a removal.
    pub fn installed_changes(&self) -> watch::Receiver<u64> {
        self.shared.installs.subscribe()
    }

    /// Whether the development build of `manifest`, under its own id, is installed already as it
    /// is: that manifest, its component of SHA-256 `component_sha256`, and `icon`, so installing
    /// it again would change nothing. Its component is not read.
    pub fn holds_development(
        &self,
        manifest: &Manifest,
        component_sha256: &[u8; 32],
        icon: Option<&[u8]>,
    ) -> bool {
        let id = manifest.id().development();
        let Ok(Some(installed)) = self.shared.store.app(&id) else {
            return false;
        };
        let same_component = installed.origin
            == Origin::Development {
                component_sha256: *component_sha256,
            };
        installed.manifest == DevelopmentBuild::installed_manifest(manifest)
            && same_component
            && self.shared.store.icon(&id).as_deref() == icon
    }

    /// Begins installing `content` for `caller`, a new app or an update, in a session that is
    /// among [`sessions`](Self::sessions) at once; a newer session of the same caller for the
    /// same app cancels its older one. Answers the session, for whoever waits for it, and its
    /// work, which the caller runs ([`InstallRequest::install`]) and answers
    /// ([`InstallRequest::answer`]) once it has done what follows the install: until then the
    /// session is under way.
    pub fn install(
        &self,
        content: &PackageContent,
        caller: Caller,
    ) -> (InstallSession, InstallRequest) {
        let app = content.app();
        let first = content.first_progress();
        let Begun {
            session_id,
            cancel,
            cancelled,
        } = (self.shared.sessions).begin(&app, content.name(), content.icon(), caller, first);
        let (progress, watched) = watch::channel(first);
        let (answer, answered) = oneshot::channel();
        let (size, sized) = watch::channel(content.size());
        let request = InstallRequest {
            shared: Arc::clone(&self.shared),
            session_id,
            app: app.clone(),
            progress,
            size: sized,
            cancelled,
            answer: Some(answer),
        };
        let session = InstallSession {
            app,
            caller,
            progress: watched,
            size: Arc::new(size),
            cancel,
            answer: Mutex::new(Some(answered)),
        };
        (session, request)
    }

    /// Installs `app`, a built-in app's package WaOS carries, as Android installs the system apps
    /// its image carries: unless that version is installed already. Whatever else is installed of
    /// the app, from a source, a file or an earlier WaOS, is replaced, whatever its version and
    /// key, since WaOS's own is the app. Its code is compiled where it has none current, as where
    /// WaOS carries no prebuilt code for it, at first start. Answers the install, or none where
    /// there was nothing to install.
    pub async fn install_built_in(
        &self,
        app: BuiltInApp,
    ) -> Result<Option<InstallResult>, InstallError> {
        let shared = Arc::clone(&self.shared);
        let Some(staged) = blocking(move || shared.stage_built_in(&app)).await? else {
            return Ok(None);
        };
        let app = staged.program().manifest.id().clone();
        if let Some(files) = staged.files() {
            let compiler = Arc::clone(&self.shared.compiler);
            blocking(move || {
                let (component, code) = (files.component(), files.code());
                if compiler.is_compiled(&component, &code) {
                    return Ok(());
                }
                compiler.compile(&component, &code)
            })
            .await
            .map_err(InstallError::Compile)?;
        }
        let _lock = self.shared.lock(&app).await;
        let program = blocking(move || staged.commit()).await?;
        let sequence = self.shared.next_change(&app);
        self.shared.installed_changed();
        Ok(Some(InstallResult { program, sequence }))
    }

    /// The installs in flight now, and each change of them from now on.
    pub fn sessions(&self) -> watch::Receiver<Vec<InstallSessionInfo>> {
        self.shared.sessions.subscribe()
    }

    /// The apps being removed now, each from the call that asked until its removal ends, however
    /// it ends, and each change of them from now on.
    pub fn removing(&self) -> watch::Receiver<BTreeSet<ProgramId>> {
        self.shared.removing.subscribe()
    }

    /// Begins removing the app `id`: it is among [`removing`](Self::removing) from the call, its
    /// sessions are cancelled at once and waited for, then, under its lock, the change takes its
    /// number. Answers the removal, which holds the app's lock until it is committed, so nothing
    /// installs, loads or removes the app meanwhile; dropped uncommitted, it leaves the app
    /// installed, under the removal's number. An app not installed by then is refused, and so is
    /// a built-in app, at once.
    pub fn begin_removal(
        &self,
        id: &ProgramId,
    ) -> impl Future<Output = Result<Removal, RemoveError>> + Send + 'static {
        let built_in = self
            .is_built_in(id)
            .then(|| RemoveError::BuiltIn(id.clone()));
        let cancelled = self.shared.sessions.cancel_all_of(id);
        let entry = RemovingEntry::begin(&self.shared, id);
        let (shared, id) = (Arc::clone(&self.shared), id.clone());
        async move {
            if let Some(refused) = built_in {
                return Err(refused);
            }
            shared.sessions.ended(&cancelled).await;
            let lock = shared.lock(&id).await;
            let (store, read) = (Arc::clone(&shared.store), id.clone());
            // An app whose files cannot be read is still there to remove.
            if matches!(blocking(move || store.app(&read)).await, Ok(None)) {
                return Err(RemoveError::NotInstalled(id));
            }
            let sequence = shared.next_change(&id);
            Ok(Removal {
                _lock: lock,
                _entry: entry,
                shared,
                id,
                sequence,
            })
        }
    }

    /// The installed version of the app `id`, opened by `open` under the app's lock, let go as
    /// this answers: its code compiled first where it is not current
    /// ([`CodeCompiler::is_compiled`]), `compiling` called as that begins, as Android compiles an
    /// app again after an update of the system; an `open` that fails fails the load. Answers the app as installed, the number of the change that installed it, and
    /// what `open` made of it; none when it is not installed.
    pub async fn load<T: Send + 'static>(
        &self,
        id: &ProgramId,
        compiling: impl FnOnce() + Send + 'static,
        open: impl Fn(&InstalledVersion) -> anyhow::Result<T> + Send + 'static,
    ) -> anyhow::Result<Option<LoadedVersion<T>>> {
        let lock = self.lock(id).await;
        let Some(installed) = self.installed_program(id) else {
            return Ok(None);
        };
        let sequence = self.shared.sequence_of(id);
        let value = lock.open(compiling, open).await?;
        Ok(Some(LoadedVersion {
            installed,
            sequence,
            value,
        }))
    }

    /// Waits for the app `id`'s lock: until it is dropped, the app does not change, and its
    /// installed version and code are read from it.
    pub async fn lock(&self, id: &ProgramId) -> AppLock {
        Arc::clone(&self.shared).lock_owned(id).await
    }
}

/// The number of the last change of what is installed, and of each app changed since the package
/// manager opened.
#[derive(Default)]
struct Sequence {
    last: u64,
    of_app: HashMap<ProgramId, SequenceNumber>,
}

/// The lock on one app, which its installs, updates, removals and loads take: the app stays as it
/// is until this is dropped.
pub struct AppLock {
    _guard: OwnedMutexGuard<()>,
    shared: Arc<Shared>,
    id: ProgramId,
}

impl AppLock {
    /// The app's version installed now; none when it is not installed, or its files cannot be
    /// read.
    pub fn version(&self) -> Option<InstalledVersion> {
        self.shared.store.version(&self.id)
    }

    /// The app's installed version, opened by `open`, which maps its code: where the code is not
    /// current ([`CodeCompiler::is_compiled`]), it is compiled first, `compiling` called as that
    /// begins, as Android's ART compiles before an app runs. A failure to open is the error it
    /// is (the memory, a file that is damaged), never a cue to compile. Runs off the async task,
    /// since it may compile.
    async fn open<T: Send + 'static>(
        &self,
        compiling: impl FnOnce() + Send + 'static,
        open: impl Fn(&InstalledVersion) -> anyhow::Result<T> + Send + 'static,
    ) -> anyhow::Result<T> {
        let id = &self.id;
        let version = self
            .version()
            .ok_or_else(|| anyhow::anyhow!("{id} has no installed version that can be read"))?;
        let compiler = Arc::clone(&self.shared.compiler);
        blocking(move || {
            let (component, code) = (version.component(), version.code());
            if !compiler.is_compiled(&component, &code) {
                compiling();
                compiler.compile(&component, &code)?;
            }
            open(&version)
        })
        .await
    }
}

/// An app's removal under way, begun by [`PackageManager::begin_removal`]: the app is among those
/// being removed, and its lock is held, so nothing installs, loads or removes it until the removal
/// is committed or dropped.
pub struct Removal {
    _lock: OwnedMutexGuard<()>,
    _entry: RemovingEntry,
    shared: Arc<Shared>,
    id: ProgramId,
    sequence: SequenceNumber,
}

impl Removal {
    /// The number of the change the removal is.
    pub fn sequence(&self) -> SequenceNumber {
        self.sequence
    }

    /// Takes the app out of the record, with every version of it; out of those being removed once
    /// it ends, however it ends.
    pub async fn commit(self) -> Result<(), RemoveError> {
        let (store, taken) = (Arc::clone(&self.shared.store), self.id.clone());
        blocking(move || store.remove(&taken)).await?;
        self.shared.installed_changed();
        tracing::info!(id = %self.id, "removed");
        Ok(())
    }
}

/// The app's place among those being removed, from the call that begins its removal until it is
/// dropped.
struct RemovingEntry {
    shared: Arc<Shared>,
    id: ProgramId,
}

impl RemovingEntry {
    fn begin(shared: &Arc<Shared>, id: &ProgramId) -> RemovingEntry {
        shared.removing.send_modify(|removing| {
            removing.insert(id.clone());
        });
        RemovingEntry {
            shared: Arc::clone(shared),
            id: id.clone(),
        }
    }
}

impl Drop for RemovingEntry {
    fn drop(&mut self) {
        self.shared.removing.send_modify(|removing| {
            removing.remove(&self.id);
        });
    }
}

/// A session's work, run by the caller that began it, which ends the session when it is answered
/// or dropped.
pub struct InstallRequest {
    shared: Arc<Shared>,
    session_id: u64,
    app: ProgramId,
    progress: watch::Sender<InstallProgress>,
    /// The package's size, where its caller has told it.
    size: watch::Receiver<Option<u64>>,
    cancelled: watch::Receiver<bool>,
    /// Where the session's answer goes, until it is answered.
    answer: Option<oneshot::Sender<Result<InstalledProgram, InstallError>>>,
}

impl InstallRequest {
    /// The app the session installs.
    pub fn app(&self) -> &ProgramId {
        &self.app
    }

    /// Answers the session with `outcome`, what its install came to and what followed it: the
    /// session ends, then whoever waits for it hears.
    pub fn answer(mut self, outcome: Result<InstalledProgram, InstallError>) {
        match &outcome {
            Ok(program) => {
                tracing::info!(app = %self.app, version = %program.manifest.version(), "installed");
            }
            Err(error) => tracing::info!(app = %self.app, "not installed: {error}"),
        }
        let answer = self.answer.take();
        drop(self);
        if let Some(answer) = answer {
            // A session nobody waits for has nobody to tell.
            let _ = answer.send(outcome);
        }
    }

    /// Installs `content`, the session's: the package taken into the package manager's own
    /// folder, checked, unpacked and compiled; then, under the app's lock, the version installed
    /// and the change numbered. A component that does not compile is refused, and the app stays as
    /// it was.
    pub async fn install(&self, content: PackageContent) -> Result<InstallResult, InstallError> {
        let staged = match content {
            PackageContent::Package { app, bytes, .. } => {
                let received = self.receive_until_cancelled(bytes).await?;
                self.set(InstallProgress::Installing);
                let shared = Arc::clone(&self.shared);
                blocking(move || shared.stage_package(&app, received.path())).await?
            }
            PackageContent::Development(build) => {
                let store = Arc::clone(&self.shared.store);
                blocking(move || store.stage_development(&build)).await?
            }
        };
        self.check_cancelled()?;
        self.compile(staged.files()).await?;
        let _lock = self.shared.lock(&self.app).await;
        self.check_cancelled()?;
        let shared = Arc::clone(&self.shared);
        let program = blocking(move || {
            shared.check_update_again(staged.program())?;
            staged.commit()
        })
        .await?;
        let sequence = self.shared.next_change(&self.app);
        self.shared.installed_changed();
        Ok(InstallResult { program, sequence })
    }

    /// Compiles the component of a staged version's `files`, where it has files to compile.
    async fn compile(&self, files: Option<InstalledVersion>) -> Result<(), InstallError> {
        let Some(files) = files else {
            return Ok(());
        };
        let compiler = Arc::clone(&self.shared.compiler);
        blocking(move || compiler.compile(&files.component(), &files.code()))
            .await
            .map_err(InstallError::Compile)
    }

    /// The package's bytes, taken into the store's file for them, unless the session is cancelled
    /// first.
    async fn receive_until_cancelled(
        &self,
        bytes: ByteStream,
    ) -> Result<NamedTempFile, InstallError> {
        let mut cancelled = self.cancelled.clone();
        tokio::select! {
            received = self.receive(bytes) => received,
            _ = cancelled.wait_for(|cancelled| *cancelled) => Err(InstallError::Cancelled),
        }
    }

    /// The package's bytes, taken into the store's file for them, which goes when it is dropped,
    /// or which the store's next opening clears; its size heard whenever its caller tells it.
    async fn receive(&self, mut bytes: ByteStream) -> Result<NamedTempFile, InstallError> {
        let mut file = self.shared.store.receiving_file(&self.app)?;
        let mut size = self.size.clone();
        let mut received = 0;
        let mut told = 0;
        loop {
            let chunk = tokio::select! {
                chunk = bytes.next() => chunk,
                // A size told while no bytes come is told at once.
                Ok(()) = size.changed() => {
                    self.receiving(received, &size);
                    continue;
                }
            };
            let Some(chunk) = chunk else { break };
            let chunk = chunk.map_err(InstallError::Receiving)?;
            // A part is written to a local file in far less time than it took to come.
            file.write_all(&chunk)
                .map_err(FolderError::io_at(file.path()))?;
            received += chunk.len() as u64;
            // A change of a step is told, not every part that arrives.
            if received / RECEIVING_STEP != told / RECEIVING_STEP {
                told = received;
                self.receiving(received, &size);
            }
        }
        self.receiving(received, &size);
        Ok(file)
    }

    /// The session has received `received` bytes, of the size `size` holds.
    fn receiving(&self, received: u64, size: &watch::Receiver<Option<u64>>) {
        self.set(InstallProgress::Receiving {
            received,
            total: *size.borrow(),
        });
    }

    /// Refuses to go on once the session is cancelled.
    fn check_cancelled(&self) -> Result<(), InstallError> {
        if *self.cancelled.borrow() {
            return Err(InstallError::Cancelled);
        }
        Ok(())
    }

    /// The session is at `progress` now; its watchers hear only a change.
    fn set(&self, progress: InstallProgress) {
        if self.progress.send_if_modified(|now| {
            let changed = *now != progress;
            *now = progress;
            changed
        }) {
            self.shared.sessions.set(self.session_id, progress);
        }
    }
}

impl Drop for InstallRequest {
    fn drop(&mut self) {
        self.shared.sessions.end(self.session_id);
    }
}

impl Shared {
    /// The package received at `received`, of `app`, opened, checked and staged: a new app, or the
    /// same app and key at a newer version. Nothing installed changes.
    fn stage_package(
        &self,
        app: &ProgramId,
        received: &Path,
    ) -> Result<Box<dyn StagedVersion>, InstallError> {
        let mut package = Package::open(received)?;
        let manifest = package.manifest().clone();
        if manifest.id() != app {
            return Err(InstallError::OtherApp {
                expected: app.clone(),
                package: manifest.id().clone(),
            });
        }
        self.refuse_built_in(app)?;
        if let Some(installed) = self.store.app(app)? {
            check_update(&installed, &manifest, *package.publisher())?;
        }
        self.store.stage(&mut package)
    }

    /// Refuses any install of the app `id` where it is built in: only a WaOS that carries another
    /// version, or none, replaces it.
    fn refuse_built_in(&self, id: &ProgramId) -> Result<(), InstallError> {
        if self.built_in.contains(id) {
            return Err(InstallError::BuiltIn(id.clone()));
        }
        Ok(())
    }

    /// The package of `app`, one WaOS carries, opened and staged; none where that version is
    /// installed already. Nothing installed changes.
    fn stage_built_in(
        &self,
        app: &BuiltInApp,
    ) -> Result<Option<Box<dyn StagedVersion>>, InstallError> {
        let mut package = Package::open(&app.package)?;
        let manifest = package.manifest();
        if manifest.id() != &app.id {
            return Err(InstallError::OtherApp {
                expected: app.id.clone(),
                package: manifest.id().clone(),
            });
        }
        let installed = self.store.app(manifest.id())?;
        if installed.is_some_and(|installed| installed.manifest.version() == manifest.version()) {
            return Ok(None);
        }
        self.store.stage(&mut package).map(Some)
    }

    /// Checks `staged`, a package's version about to be committed, as an update again, against
    /// what was installed meanwhile. The caller holds the app's lock until it is committed.
    fn check_update_again(&self, staged: &InstalledProgram) -> Result<(), InstallError> {
        if let Origin::Package { publisher } = staged.origin
            && let Some(installed) = self.store.app(staged.manifest.id())?
        {
            self.refuse_built_in(staged.manifest.id())?;
            check_update(&installed, &staged.manifest, publisher)?;
        }
        Ok(())
    }

    /// Waits for the app `id`'s lock, and holds it until the answer is dropped.
    async fn lock(&self, id: &ProgramId) -> OwnedMutexGuard<()> {
        let lock = {
            // Every change leaves the map whole, so one that panicked leaves nothing half-changed.
            let mut locks = self.locks.lock().unwrap_or_else(PoisonError::into_inner);
            Arc::clone(locks.entry(id.clone()).or_default())
        };
        lock.lock_owned().await
    }

    /// [`lock`](Self::lock), as the app's [`AppLock`].
    async fn lock_owned(self: Arc<Self>, id: &ProgramId) -> AppLock {
        AppLock {
            _guard: self.lock(id).await,
            shared: Arc::clone(&self),
            id: id.clone(),
        }
    }

    /// The next number, taken by a change of the app `id`. The caller holds the app's lock.
    fn next_change(&self, id: &ProgramId) -> SequenceNumber {
        let mut sequence = self.sequence.lock().unwrap_or_else(PoisonError::into_inner);
        sequence.last += 1;
        let next = SequenceNumber(sequence.last);
        sequence.of_app.insert(id.clone(), next);
        next
    }

    /// The number of the last change of the app `id`: the first for one unchanged since the
    /// package manager opened.
    fn sequence_of(&self, id: &ProgramId) -> SequenceNumber {
        let sequence = self.sequence.lock().unwrap_or_else(PoisonError::into_inner);
        sequence.of_app.get(id).copied().unwrap_or_default()
    }

    /// Tells whoever follows what is installed that it changed.
    fn installed_changed(&self) {
        self.installs
            .send_modify(|changes| *changes = changes.wrapping_add(1));
    }
}

/// Refuses a package of `manifest`, signed with `key`, as an update of `installed` unless it is
/// signed with the same key and is newer; a development install, which no package takes the id
/// of, is no package's to update.
fn check_update(
    installed: &InstalledProgram,
    manifest: &Manifest,
    key: PublisherKey,
) -> Result<(), InstallError> {
    let id = manifest.id();
    let Some(publisher) = installed.publisher() else {
        return Err(PackageError::DevelopmentId(id.clone()).into());
    };
    if key != publisher {
        return Err(InstallError::DifferentPublisher {
            id: id.clone(),
            installed: publisher,
            package: key,
        });
    }
    let version = manifest.version();
    if version.cmp_precedence(installed.manifest.version()) != std::cmp::Ordering::Greater {
        return Err(InstallError::NotNewer {
            id: id.clone(),
            installed: installed.manifest.version().clone(),
            package: version.clone(),
        });
    }
    Ok(())
}

/// What `work` answers, run on tokio's threads for blocking work; a panic there goes on here.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|error| std::panic::resume_unwind(error.into_panic()))
}
