//! `WaftSystem` (`SystemInfo`) backed by `waft-embedder` appearance and locale updates.

use std::sync::Mutex;

use tokio::sync::watch;
use waft_embedder::{Brightness as WaftBrightness, Locale as WaftLocale, PlatformRef};
use waos_cap_system::{Brightness, Locale, OperatingSystem, SystemInfo};

struct Snapshot {
    brightness: Brightness,
    locales: Vec<Locale>,
}

/// Host `SystemInfo` capability driven by `DesktopClient`.
pub struct WaftSystem {
    os: OperatingSystem,
    snapshot: Mutex<Snapshot>,
    tx: watch::Sender<u64>,
}

impl WaftSystem {
    pub fn from_platform(platform: &PlatformRef) -> Self {
        Self {
            os: OperatingSystem::current(),
            snapshot: Mutex::new(Snapshot {
                brightness: from_waft_brightness(platform.platform_brightness()),
                locales: from_waft_locales(platform.locales()),
            }),
            tx: watch::Sender::new(0),
        }
    }

    pub fn update_brightness(&self, brightness: WaftBrightness) {
        self.snapshot
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .brightness = from_waft_brightness(brightness);
        self.tx.send_modify(|rev| *rev += 1);
    }

    pub fn update_locales(&self, locales: Vec<WaftLocale>) {
        self.snapshot
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .locales = from_waft_locales(locales);
        self.tx.send_modify(|rev| *rev += 1);
    }
}

impl SystemInfo for WaftSystem {
    fn os(&self) -> OperatingSystem {
        self.os
    }

    fn brightness(&self) -> Brightness {
        self.snapshot
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .brightness
    }

    fn locales(&self) -> Vec<Locale> {
        self.snapshot
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .locales
            .clone()
    }

    fn time_zone(&self) -> Option<String> {
        std::env::var("TZ").ok().filter(|tz| !tz.is_empty())
    }

    fn subscribe_changes(&self) -> watch::Receiver<u64> {
        self.tx.subscribe()
    }
}

fn from_waft_brightness(b: WaftBrightness) -> Brightness {
    match b {
        WaftBrightness::Light => Brightness::Light,
        WaftBrightness::Dark => Brightness::Dark,
    }
}

fn from_waft_locales(locales: Vec<WaftLocale>) -> Vec<Locale> {
    locales
        .into_iter()
        .map(|l| Locale {
            language: l.language_code,
            script: l.script_code,
            region: l.country_code,
        })
        .collect()
}
