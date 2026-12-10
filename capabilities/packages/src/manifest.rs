//! Multi-component package manifest (`manifest.toml`).

use std::collections::BTreeMap;

use serde::Deserialize;

use crate::PackageError;

pub const MANIFEST_FILE: &str = "manifest.toml";
const DEFAULT_RUNNER: &str = "wasm";

/// Launch presentation hint for launchers/shells (underlying package model is identical).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Presentation {
    #[default]
    Terminal,
    Window,
}

/// One executable component inside a package.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ComponentSpec {
    pub entry: String,
    #[serde(default = "default_runner")]
    pub runner: String,
    #[serde(default)]
    pub presentation: Presentation,
}

fn default_runner() -> String {
    DEFAULT_RUNNER.to_owned()
}

/// Parsed `manifest.toml` describing a package and its executable components.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct PackageManifest {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub default: Option<String>,
    pub components: BTreeMap<String, ComponentSpec>,
}

impl PackageManifest {
    pub fn parse(toml_str: &str) -> Result<Self, PackageError> {
        let manifest: Self =
            toml::from_str(toml_str).map_err(|e| PackageError::InvalidManifest(e.to_string()))?;
        manifest.validate()?;
        Ok(manifest)
    }

    /// Selects a component by explicit name, or the default / sole component when `None`.
    pub fn select_component<'a>(
        &'a self,
        component: Option<&str>,
    ) -> Result<(&'a str, &'a ComponentSpec), PackageError> {
        if let Some(name) = component {
            return self
                .components
                .get_key_value(name)
                .map(|(k, v)| (k.as_str(), v))
                .ok_or_else(|| PackageError::ComponentNotFound {
                    package: self.id.clone(),
                    component: name.to_owned(),
                });
        }
        if let Some(default_name) = &self.default {
            return self
                .components
                .get_key_value(default_name)
                .map(|(k, v)| (k.as_str(), v))
                .ok_or_else(|| PackageError::ComponentNotFound {
                    package: self.id.clone(),
                    component: default_name.clone(),
                });
        }
        if self.components.len() == 1 {
            let (k, v) = self.components.iter().next().expect("len == 1");
            return Ok((k.as_str(), v));
        }
        Err(PackageError::AmbiguousDefault(self.id.clone()))
    }

    fn validate(&self) -> Result<(), PackageError> {
        if self.id.is_empty() {
            return Err(PackageError::InvalidManifest(
                "`id` must not be empty".into(),
            ));
        }
        if self.components.is_empty() {
            return Err(PackageError::InvalidManifest(
                "`components` must declare at least one component".into(),
            ));
        }
        if let Some(default_name) = &self.default
            && !self.components.contains_key(default_name)
        {
            return Err(PackageError::InvalidManifest(format!(
                "`default` component `{default_name}` is not declared"
            )));
        }
        Ok(())
    }
}
