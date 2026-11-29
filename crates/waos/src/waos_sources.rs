//! Where apps come from ([`WaOSSources`]): the sources the user added, what each lists, and the
//! pictures it lists.

use std::sync::Arc;

use crate::services::sources::{Source, SourceError, SourceListError};
use waos_package::Index;

use crate::Services;

/// WaOS's calls about where apps come from.
pub struct WaOSSources {
    pub(crate) waos: Arc<Services>,
}

impl WaOSSources {
    /// The sources the user added, in the order added.
    pub fn list(&self) -> Vec<Source> {
        self.waos.sources.list()
    }

    /// Adds `source` after the others; a source added already stays where it is.
    pub fn add(&self, source: Source) -> Result<(), SourceListError> {
        self.waos.sources.add(source)
    }

    /// Removes `source` from the list; one not among them is refused.
    pub fn remove(&self, source: &Source) -> Result<(), SourceListError> {
        self.waos.sources.remove(source)
    }

    /// What `source` lists: the apps it offers, each at a version, with its package.
    pub async fn read(&self, source: &Source) -> Result<Index, SourceError> {
        self.waos.sources.read_index(source).await
    }

    /// The picture `source` lists as `picture`, an icon or a screenshot, as its file holds it.
    pub async fn picture(&self, source: &Source, picture: &str) -> Result<Vec<u8>, SourceError> {
        self.waos.sources.picture(source, picture).await
    }
}
