//! Where each app's views go: in tabs of the deck or in windows, set by each open before the app's
//! instance starts (`app_instances`), so its first request already goes where its instance is
//! shown; an app opened without saying where goes where this WaOS usually puts apps. The shell
//! reads it as it places a view.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use waos_package::ProgramId;

/// Where an app's views go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppPlace {
    /// In tabs of the deck: its first view the tab it was opened in, each later one a tab of its
    /// own.
    Tab,
    /// In windows, made at its request: a desktop's, or a task each on Android.
    Windows,
}

/// Where each app opened goes, by its id, and where any other does.
#[derive(Clone)]
pub struct AppPlaces {
    usual: AppPlace,
    opened: Arc<Mutex<HashMap<String, AppPlace>>>,
}

impl AppPlaces {
    /// Places in which an app opened without saying where goes to `usual`.
    pub fn new(usual: AppPlace) -> AppPlaces {
        AppPlaces {
            usual,
            opened: Arc::default(),
        }
    }

    /// Where an app opened without saying where goes.
    pub fn usual(&self) -> AppPlace {
        self.usual
    }

    /// The app `id` goes to `place` from now on.
    pub fn set(&self, id: &ProgramId, place: AppPlace) {
        self.opened
            .lock()
            .expect("no thread panics holding the places")
            .insert(id.as_str().to_owned(), place);
    }

    /// Where the app `id` goes.
    pub fn place_of(&self, id: &ProgramId) -> AppPlace {
        self.of(id.as_str())
    }

    /// Where the app running as `name` goes.
    pub fn of(&self, name: &str) -> AppPlace {
        let opened = self
            .opened
            .lock()
            .expect("no thread panics holding the places");
        opened.get(name).copied().unwrap_or(self.usual)
    }
}
