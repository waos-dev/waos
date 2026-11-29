//! What `waos install` and `waos uninstall` ask. An install is a
//! program built from its source, installed as its development install, under its id followed by
//! `.development`, through the package manager (`PackageContent::Development`): WaOS answers
//! `Upload::Have` when that install holds the component already, by its length and digest, and
//! `Upload::Send` when it must receive it; a build installed already as it is, manifest, component
//! and icon, changes nothing, so its code compiled before stays; any other is compiled, told as
//! `Compiling` to a `waos` that reads it, then
//! replaces the build before, its run stopped first, ending `Replaced`, and the install is
//! answered once that is done. An uninstall removes any installed program, as the library does,
//! its run stopped first.
//!
//! The invariant: what is installed changes only through the package manager, which takes the
//! app's lock, so an install never interleaves with another of the same app, an uninstall, or an
//! open; the dev tools' newer install of an app cancels their older one.

use waos::WaOSHandle;
use waos::packages::RemoveError;
use waos_dev_protocol::{
    Install, InstallAnswer, Refusal, RefusalKind, ServerConnection, UninstallAnswer, Upload,
};
use waos_package::{Manifest, ProgramId};

use super::dev_refusal;

/// Serves a connection's `Install` to its end: the upload WaOS answers, the component's parts,
/// then the install, answered with the development id it is installed under, or why not.
pub(crate) async fn install(mut connection: ServerConnection, install: Install, waos: &WaOSHandle) {
    let manifest = Manifest::new(install.id.clone(), &install.name, install.version.clone())
        .and_then(|manifest| {
            // A category this WaOS does not know is a later `waos`'s: none, as a manifest's is.
            let category = install
                .category
                .as_deref()
                .and_then(|category| category.parse().ok());
            manifest
                .with_kind(install.kind)
                .with_category(category)
                .with_file_associations(install.file_associations.clone())
        });
    let manifest = match manifest {
        Ok(manifest) => manifest,
        Err(error) => {
            let refusal = Refusal::new(RefusalKind::BadInput, format!("{}: {error}", install.id));
            let _ = connection.send(&Upload::Refused(refusal)).await;
            return;
        }
    };
    let development = install.id.development();
    let held = match waos.packages() {
        Ok(packages) => {
            (packages.holds_component(&development, &install.digest, install.length)).await
        }
        // A WaOS shut down holds nothing; its install is refused below.
        Err(_) => false,
    };
    let component = if held {
        if connection.send(&Upload::Have).await.is_err() {
            return;
        }
        None
    } else {
        if connection.send(&Upload::Send).await.is_err() {
            return;
        }
        match connection
            .receive_component(install.length, &install.digest)
            .await
        {
            Ok(component) => Some(component),
            // A wrong upload was whole frames, so the connection still speaks: the install is
            // refused on it.
            Err(error) if error.kind() == std::io::ErrorKind::InvalidData => {
                tracing::warn!(%error, "an install's component did not arrive as announced");
                let refusal = Refusal::new(RefusalKind::CannotLoad, error.to_string());
                let _ = connection.send(&InstallAnswer::Refused(refusal)).await;
                return;
            }
            Err(error) => {
                tracing::warn!(%error, "an install's component did not arrive");
                return;
            }
        }
    };
    let answer = match put_in_place(waos, &manifest, &install, component, &mut connection).await {
        Ok(()) => InstallAnswer::Installed { id: development },
        Err(error) => InstallAnswer::Refused(Refusal::new(
            RefusalKind::Failed,
            format!("{} could not be installed: {error:#}", install.id),
        )),
    };
    // A client gone meanwhile has nobody to tell.
    let _ = connection.send(&answer).await;
}

/// Installs the build `manifest` and `install` describe, its component `component`, or the one
/// installed already where WaOS held it, unless it is installed as it is; `connection` hears
/// `Compiling` as the install begins, where its `waos` reads it.
async fn put_in_place(
    waos: &WaOSHandle,
    manifest: &Manifest,
    install: &Install,
    component: Option<Vec<u8>>,
    connection: &mut ServerConnection,
) -> anyhow::Result<()> {
    let icon = install.icon.clone();
    let packages = waos.packages()?;
    let installing = packages.install_development(manifest, &install.digest, component, icon);
    let Some(session) = installing.await? else {
        tracing::info!(id = %install.id, "its development build is installed as it is");
        return Ok(());
    };
    if install.compiling_answer {
        // A client gone meanwhile has nobody to tell; the install goes on.
        let _ = connection.send(&InstallAnswer::Compiling).await;
    }
    let installed = session.finished().await?;
    tracing::info!(id = %installed.manifest.id(), "installed from its source");
    Ok(())
}

/// Serves a connection's `Uninstall`: the installed program `id` removed, with its settings and
/// its own folders, its run stopped first, or why not.
pub(crate) async fn uninstall(mut connection: ServerConnection, id: &ProgramId, waos: &WaOSHandle) {
    let answer = match remove(waos, id).await {
        Ok(()) => UninstallAnswer::Uninstalled,
        Err(refusal) => UninstallAnswer::Refused(refusal),
    };
    // A client gone meanwhile has nobody to tell.
    let _ = connection.send(&answer).await;
}

/// Removes the installed program `id`, its run stopped first.
async fn remove(waos: &WaOSHandle, id: &ProgramId) -> Result<(), Refusal> {
    let packages = waos
        .packages()
        .map_err(|shut_down| Refusal::new(RefusalKind::Failed, shut_down.to_string()))?;
    packages.remove(id).await.map_err(|error| match error {
        RemoveError::NotInstalled(id) => dev_refusal::not_installed(&id),
        error => Refusal::new(RefusalKind::Failed, format!("{error:#}")),
    })?;
    tracing::info!(%id, "uninstalled by waos");
    Ok(())
}
