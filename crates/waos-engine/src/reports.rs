//! What the shell and the device report of their own changes, followed into what every program
//! reads: the screens into [`Screens`]; the languages, time zone and light or dark into
//! [`SystemSettings`]; the caption style into [`CaptionSettings`]; and another writer's copy into
//! [`PlatformClipboard`]. On a thread of the engine's own, until the engine is dropped, as
//! Flutter's engine takes its embedder's reports on its platform task runner.
//!
//! The invariant: a report reaches what programs read in the order the shell or the device made
//! it, and once the engine is gone nothing is followed.

use std::sync::Arc;
use std::thread;

use anyhow::{Context as _, Result};
use futures::channel::oneshot;
use futures::executor::block_on;
use futures::future::{self, BoxFuture, FutureExt};
use tokio::sync::watch;

use crate::caption_settings::CaptionSettings;
use crate::clipboard::PlatformClipboard;
use crate::device::Device;
use crate::part::DevicePart;
use crate::screens::Screens;
use crate::shell::{ClipboardChangeFuture, DeviceClipboard, Shell};
use crate::system::SystemSettings;

/// What programs read of the device's reports, each kept by its own type.
pub(crate) struct Followers {
    pub(crate) settings: SystemSettings,
    pub(crate) caption_settings: Option<CaptionSettings>,
    pub(crate) clipboard: PlatformClipboard,
}

/// The thread following some reports, which ends as this is dropped.
pub(crate) struct Reports {
    _stop: oneshot::Sender<()>,
}

/// From now on, each change `device` reports reaches `followers`.
pub(crate) fn follow_device(device: &Arc<Device>, followers: Followers) -> Result<Reports> {
    let Followers {
        settings,
        caption_settings,
        clipboard,
    } = followers;
    let mut followed: Vec<BoxFuture<'static, ()>> = vec![
        each_change(device.locales.clone(), {
            let settings = settings.clone();
            move |locales| settings.locales_changed(locales)
        }),
        each_change(device.time_zone.clone(), {
            let settings = settings.clone();
            move |name| settings.time_zone_changed(name)
        }),
        each_change(device.brightness.clone(), move |brightness| {
            settings.brightness_changed(brightness)
        }),
    ];
    if let Some((style, caption_settings)) = device.caption_style.clone().zip(caption_settings) {
        followed.push(each_change(style, move |style| {
            caption_settings.style_changed(style)
        }));
    }
    if let Some(shell_clipboard) = DevicePart::of(device, |device| device.clipboard.as_deref()) {
        let first = shell_clipboard.changed();
        followed.push(each_copy(shell_clipboard, first, clipboard).boxed());
    }
    on_a_thread("the device's reports", followed)
}

/// From now on, the screens `shell` has, and each change of them it reports, reach `screens`.
pub(crate) fn follow_shell(shell: &Shell, screens: Screens) -> Result<Reports> {
    screens.set(shell.screens.borrow().clone());
    let followed = vec![each_change(shell.screens.clone(), move |list| {
        screens.set(list)
    })];
    on_a_thread("the shell's reports", followed)
}

/// Follows each of `followed` on a thread named `name`, until the answer is dropped.
fn on_a_thread(name: &str, followed: Vec<BoxFuture<'static, ()>>) -> Result<Reports> {
    let (stop, stopped) = oneshot::channel::<()>();
    thread::Builder::new()
        .name(name.into())
        .spawn(move || block_on(future::select(stopped, future::join_all(followed))))
        .with_context(|| format!("a thread for {name}"))?;
    Ok(Reports { _stop: stop })
}

/// Hands each value `changes` takes from now on to `apply`, until its sender is gone.
fn each_change<T: Clone + Send + Sync + 'static>(
    mut changes: watch::Receiver<T>,
    mut apply: impl FnMut(T) + Send + 'static,
) -> BoxFuture<'static, ()> {
    async move {
        while changes.changed().await.is_ok() {
            apply(changes.borrow_and_update().clone());
        }
    }
    .boxed()
}

/// Sets on `platform` what is on the clipboard each time `shell` says another writer changed it,
/// from `next` on, each next change asked for before the listing, so none falls between.
async fn each_copy(
    shell: DevicePart<dyn DeviceClipboard>,
    mut next: ClipboardChangeFuture,
    platform: PlatformClipboard,
) {
    loop {
        next.await;
        next = shell.changed();
        platform.set(shell.items().await);
    }
}
