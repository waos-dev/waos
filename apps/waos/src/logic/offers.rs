//! What a source's listing of a program offers, against the programs installed: to install it, to
//! update the installed one to the version listed, or nothing, for a version not newer than the one
//! installed, by semver's precedence as the store compares them. An update is any listing of an
//! installed id at a newer version; whether the package is signed with the installed program's key
//! is the store's to check when it installs it. A development install is never offered an update,
//! since no source updates it; nor is a built-in app, which only a new WaOS replaces, whatever its
//! source lists.

use std::cmp::Ordering;

use std::collections::BTreeSet;

use waos::packages::InstalledProgram;
use waos_package::{ListedProgram, ProgramId};

/// What the library offers to do with a listed program.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Offer {
    /// Its id is not installed.
    Install,
    /// The version listed is newer than the one installed, which is `installed`.
    Update { installed: String },
    /// The version installed is the one listed, or newer; or the id is a development install's,
    /// which no source updates.
    Installed,
    /// The id is a built-in app's, carried by WaOS, which no source installs or updates.
    BuiltIn,
}

/// What `listed` offers, with `installed` the programs installed and `built_in` the apps WaOS
/// carries.
pub(crate) fn offer_of(
    listed: &ListedProgram,
    installed: &[InstalledProgram],
    built_in: &BTreeSet<ProgramId>,
) -> Offer {
    if built_in.contains(&listed.id) {
        return Offer::BuiltIn;
    }
    let Some(program) = installed
        .iter()
        .find(|program| program.manifest.id() == &listed.id)
    else {
        return Offer::Install;
    };
    if program.is_development() {
        return Offer::Installed;
    }
    let version = program.manifest.version();
    if listed.version.cmp_precedence(version) == Ordering::Greater {
        Offer::Update {
            installed: version.to_string(),
        }
    } else {
        Offer::Installed
    }
}

#[cfg(test)]
mod tests {
    use waos::packages::Origin;
    use waos_package::{Manifest, SigningKey};

    use super::*;

    fn installed(id: &str, version: &str) -> InstalledProgram {
        InstalledProgram {
            manifest: Manifest::new(id.parse().unwrap(), "Triangle", version.parse().unwrap())
                .unwrap(),
            origin: Origin::Package {
                publisher: SigningKey::generate().publisher(),
            },
        }
    }

    fn listed(id: &str, version: &str) -> ListedProgram {
        ListedProgram::new(
            id.parse().unwrap(),
            "Triangle",
            version.parse().unwrap(),
            format!("{id}-{version}.wapk"),
            [0; 32],
        )
    }

    #[test]
    fn a_program_not_installed_is_offered_to_install() {
        let offer = offer_of(
            &listed("dev.example.triangle", "1.0.0"),
            &[installed("dev.example.other", "1.0.0")],
            &BTreeSet::new(),
        );
        assert_eq!(offer, Offer::Install);
    }

    #[test]
    fn a_newer_version_of_an_installed_program_is_offered_as_an_update() {
        let offer = offer_of(
            &listed("dev.example.triangle", "1.1.0"),
            &[installed("dev.example.triangle", "1.0.0")],
            &BTreeSet::new(),
        );
        assert_eq!(
            offer,
            Offer::Update {
                installed: "1.0.0".to_owned()
            }
        );
    }

    #[test]
    fn a_version_not_newer_than_the_installed_one_offers_nothing() {
        let installed = [installed("dev.example.triangle", "1.1.0")];
        assert_eq!(
            offer_of(
                &listed("dev.example.triangle", "1.1.0"),
                &installed,
                &BTreeSet::new()
            ),
            Offer::Installed
        );
        assert_eq!(
            offer_of(
                &listed("dev.example.triangle", "1.0.0"),
                &installed,
                &BTreeSet::new()
            ),
            Offer::Installed,
            "an older version is not offered"
        );
    }

    #[test]
    fn a_built_in_app_is_offered_nothing_whatever_its_source_lists() {
        let installed = [installed("dev.example.triangle", "1.0.0")];
        let built_in = BTreeSet::from(["dev.example.triangle".parse().unwrap()]);

        let offer = offer_of(
            &listed("dev.example.triangle", "2.0.0"),
            &installed,
            &built_in,
        );

        assert_eq!(offer, Offer::BuiltIn);
    }

    #[test]
    fn a_development_install_is_offered_no_update() {
        let development = InstalledProgram {
            origin: Origin::Development {
                component_sha256: [0; 32],
            },
            ..installed("dev.example.triangle.development", "0.1.0")
        };
        let offer = offer_of(
            &listed("dev.example.triangle.development", "9.0.0"),
            &[development],
            &BTreeSet::new(),
        );
        assert_eq!(offer, Offer::Installed);
    }
}
