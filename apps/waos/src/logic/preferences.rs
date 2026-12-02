//! WaOS's own preferences: a few of the user's choices it remembers across restarts, in a small
//! file of its own in its data folder, apart from the store's settings, which are what apps are
//! granted. The store knows no feature: each feature declares the [`Preference`] it keeps beside
//! its own code, with its default, and decides itself whether it offers the choice here, as
//! Chromium's features register their prefs with the `PrefService` and Android's read their
//! `SharedPreferences` with a default.
//!
//! The invariant: a file that is missing or cannot be read gives the defaults, which is said, so
//! WaOS always starts; a preference the file does not name, or names with a value that does not
//! read, takes its default; a choice holds only once the file keeps it, so a WaOS started again
//! behaves as the user last saw it.

use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use serde::Serialize;
use serde::de::DeserializeOwned;
use waft::Context;

/// A choice a feature keeps in WaOS's preferences, under `key`, which is `default` until the user
/// chooses.
pub(crate) struct Preference<T> {
    pub(crate) key: &'static str,
    pub(crate) default: T,
}

/// The preferences as the file keeps them. Made once as WaOS starts; those observing it hear each
/// choice once it is kept.
pub(crate) struct Preferences {
    file: PathBuf,
    values: toml::Table,
}

impl Preferences {
    /// The preferences `file` keeps; none where it is missing or does not read, which is said.
    pub(crate) fn open(file: PathBuf) -> Preferences {
        let values = read(&file);
        Preferences { file, values }
    }

    /// What the user chose of `preference`; its default where they have not chosen.
    pub(crate) fn get<T: DeserializeOwned + Clone>(&self, preference: &Preference<T>) -> T {
        let Some(value) = self.values.get(preference.key) else {
            return preference.default.clone();
        };
        value.clone().try_into().unwrap_or_else(|error| {
            tracing::warn!(key = preference.key, %error, "a preference does not read: its default holds");
            preference.default.clone()
        })
    }

    /// The user chose `value` of `preference`, which holds once the file keeps it; where it
    /// cannot, nothing changes, and why is answered.
    pub(crate) fn set<T: Serialize>(
        &mut self,
        preference: &Preference<T>,
        value: T,
        cx: &mut Context<Preferences>,
    ) -> Result<()> {
        self.keep(preference, value)?;
        cx.notify();
        Ok(())
    }

    /// Keeps `value` of `preference` in the file, then holds it.
    fn keep<T: Serialize>(&mut self, preference: &Preference<T>, value: T) -> Result<()> {
        let value = toml::Value::try_from(value).context("writing the preference as TOML")?;
        let mut values = self.values.clone();
        values.insert(preference.key.to_owned(), value);
        write(&self.file, &values)?;
        self.values = values;
        Ok(())
    }
}

/// What `file` keeps; nothing where it is missing or does not read.
fn read(file: &Path) -> toml::Table {
    let text = match std::fs::read_to_string(file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return toml::Table::new(),
        Err(error) => {
            tracing::warn!(path = %file.display(), %error, "WaOS's preferences cannot be read: the defaults hold");
            return toml::Table::new();
        }
    };
    text.parse().unwrap_or_else(|error| {
        tracing::warn!(path = %file.display(), %error, "WaOS's preferences do not read: the defaults hold");
        toml::Table::new()
    })
}

/// Keeps `values` in `file`, its folder made where it is missing.
fn write(file: &Path, values: &toml::Table) -> Result<()> {
    if let Some(folder) = file.parent() {
        std::fs::create_dir_all(folder).with_context(|| format!("making {}", folder.display()))?;
    }
    let text = toml::to_string(values).context("writing the preferences as TOML")?;
    std::fs::write(file, text).with_context(|| format!("writing {}", file.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SWITCHED_ON: Preference<bool> = Preference {
        key: "switched_on",
        default: true,
    };

    #[test]
    fn a_preference_is_its_default_until_the_user_chooses() {
        let folder = tempfile::tempdir().unwrap();
        let preferences = Preferences::open(folder.path().join("preferences.toml"));
        assert!(preferences.get(&SWITCHED_ON));
    }

    #[test]
    fn a_choice_holds_once_the_file_keeps_it() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("waos").join("preferences.toml");
        let mut preferences = Preferences::open(file.clone());
        preferences.keep(&SWITCHED_ON, false).unwrap();
        assert!(!preferences.get(&SWITCHED_ON));
        assert!(!Preferences::open(file).get(&SWITCHED_ON), "read again");
    }

    #[test]
    fn a_choice_the_file_cannot_keep_does_not_hold() {
        let folder = tempfile::tempdir().unwrap();
        let blocked = folder.path().join("a file");
        std::fs::write(&blocked, "").unwrap();
        let mut preferences = Preferences::open(blocked.join("preferences.toml"));
        assert!(preferences.keep(&SWITCHED_ON, false).is_err());
        assert!(preferences.get(&SWITCHED_ON));
    }

    #[test]
    fn a_file_that_does_not_read_gives_the_defaults() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("preferences.toml");
        std::fs::write(&file, "switched_on = ").unwrap();
        assert!(Preferences::open(file).get(&SWITCHED_ON));
    }

    #[test]
    fn a_value_that_does_not_read_gives_its_default() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("preferences.toml");
        std::fs::write(&file, "switched_on = \"perhaps\"").unwrap();
        assert!(Preferences::open(file).get(&SWITCHED_ON));
    }
}
