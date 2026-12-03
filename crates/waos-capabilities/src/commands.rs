//! The commands installed apps declare, which every process sees read-only at `/bin`, one file
//! each, named by its command: what WaOS's package manager keeps, handed to the engine, which
//! knows nothing of what is installed.

use std::path::PathBuf;

/// The commands installed now, read live: an install or a removal shows at a process's next look
/// at `/bin`.
pub trait InstalledCommands: Send + Sync {
    /// A number that changes each time what is installed changes, read at every look at `/bin`,
    /// so it must be cheap; the commands are read again only once it has.
    fn changes(&self) -> u64;
    /// Every command installed now, each name once.
    fn commands(&self) -> Vec<InstalledCommand>;
}

/// A command an installed app declares: its name, and its app's installed version, whose code
/// WaOS compiled at install.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstalledCommand {
    /// Its name in `/bin`, a plain file name.
    pub name: String,
    /// The app's component, which `/bin/<name>` is, read-only.
    pub component: PathBuf,
    /// The app's code folder, which the command runs.
    pub code: PathBuf,
}
