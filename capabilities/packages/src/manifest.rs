//! Multi-component package manifest (`manifest.toml`).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::PackageError;

pub const MANIFEST_FILE: &str = "manifest.toml";
const DEFAULT_RUNNER: &str = "wasm";

/// Launch presentation hint for launchers/shells (underlying package model and capabilities are
/// identical; `Window` packages appear in GUI launchers while `Terminal` packages stay CLI-only).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Presentation {
    #[default]
    Terminal,
    Window,
}

/// One executable component inside a package.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComponentSpec {
    pub entry: String,
    #[serde(default = "default_runner", skip_serializing_if = "is_default_runner")]
    pub runner: String,
    #[serde(default)]
    pub presentation: Presentation,
}

fn default_runner() -> String {
    DEFAULT_RUNNER.to_owned()
}

fn is_default_runner(runner: &str) -> bool {
    runner == DEFAULT_RUNNER
}

/// Parsed `manifest.toml` describing a package, its display metadata, and its components.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageManifest {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Optional relative path to an icon image (PNG / WebP / JPEG) inside the package root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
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

    pub fn to_toml_string(&self) -> Result<String, PackageError> {
        self.validate()?;
        toml::to_string_pretty(self).map_err(|e| PackageError::InvalidManifest(e.to_string()))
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

    /// Returns `true` when this package should be surfaced in GUI app launchers.
    ///
    /// Uses the default (or sole) component's `presentation` when resolvable, otherwise falls back
    /// to whether any declared component has `Presentation::Window`.
    pub fn is_window_app(&self) -> bool {
        if let Ok((_, spec)) = self.select_component(None) {
            return spec.presentation == Presentation::Window;
        }
        self.components
            .values()
            .any(|spec| spec.presentation == Presentation::Window)
    }

    pub fn validate(&self) -> Result<(), PackageError> {
        validate_package_id(&self.id)?;
        if self.name.trim().is_empty() {
            return Err(PackageError::InvalidManifest(
                "`name` must not be empty".into(),
            ));
        }
        if let Some(icon) = &self.icon {
            validate_relative_path(icon, "icon")?;
        }
        if self.components.is_empty() {
            return Err(PackageError::InvalidManifest(
                "`components` must declare at least one component".into(),
            ));
        }
        for (comp_name, spec) in &self.components {
            validate_relative_path(&spec.entry, &format!("components.{comp_name}.entry"))?;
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

pub(crate) fn validate_package_id(id: &str) -> Result<(), PackageError> {
    if id.is_empty()
        || id == "."
        || id == ".."
        || id.starts_with('.')
        || id.contains('/')
        || id.contains('\\')
        || id.contains('\0')
    {
        return Err(PackageError::InvalidManifest(format!(
            "invalid package id `{id}`"
        )));
    }
    Ok(())
}

pub(crate) fn validate_relative_path(path: &str, field: &str) -> Result<(), PackageError> {
    if path.is_empty() || path.starts_with('/') || path.contains('\\') || path.contains('\0') {
        return Err(PackageError::InvalidManifest(format!(
            "`{field}` must be a clean relative path, got `{path}`"
        )));
    }
    for segment in path.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(PackageError::InvalidManifest(format!(
                "`{field}` contains invalid path segment `{segment}` in `{path}`"
            )));
        }
    }
    Ok(())
}
