//! Sources: the places that list apps, which the user added ([`Sources`]), and what is read from
//! them: a source's index, its pictures, and its packages' downloads, which the package manager
//! takes in. The list and the pictures read are kept in a [`SourcesStore`], in its own values:
//! WaOS's files ([`SourcesFile`]), or memory in a test ([`SourcesInMemory`]).
//!
//! The invariant a later editor will break: a download's bytes end in an error unless their
//! SHA-256 is the one its index lists, and a listing of a development id is refused before its
//! download, so the package manager installs only what a source listed.

mod error;
mod fetch;
mod service;
mod source;
mod sources_file;
mod sources_store;

pub use error::{SourceError, SourceListError};
pub use fetch::SourceProxy;
pub use service::Sources;
pub use source::Source;
pub use sources_file::SourcesFile;
#[cfg(any(test, feature = "test-support"))]
pub use sources_store::SourcesInMemory;
pub use sources_store::SourcesStore;
/// The addresses a source's files are at, which [`Source::picture_url`] answers.
pub use url::Url;
