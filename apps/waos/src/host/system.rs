//! Self-contained `WaftSystem` (`SystemInfo`) observing Waft appearance and locale changes.

use std::rc::Rc;
use std::sync::{Arc, Mutex};

use tokio::sync::watch;
use waft::{App, WidgetsBinding, WidgetsBindingObserver};
use waft_embedder::{Brightness as WaftBrightness, Locale as WaftLocale};
use waos_cap_system::{Brightness, Locale, OperatingSystem, SystemInfo};

struct Snapshot {
    brightness: Brightness,
    locales: Vec<Locale>,
}

/// Host `SystemInfo` capability observing platform brightness and locale updates directly on `App`.
pub struct WaftSystem {
    os: OperatingSystem,
    snapshot: Mutex<Snapshot>,
    tx: watch::Sender<u64>,
}

impl WaftSystem {
    /// Creates `WaftSystem` and registers its `WidgetsBindingObserver` on `app`.
    pub fn start(app: &mut App) -> Arc<Self> {
        let platform = app.platform();
        let system = Arc::new(Self {
            os: OperatingSystem::current(),
            snapshot: Mutex::new(Snapshot {
                brightness: from_waft_brightness(platform.platform_brightness()),
                locales: from_waft_locales(platform.locales()),
            }),
            tx: watch::Sender::new(0),
        });
        WidgetsBinding::instance(app).add_observer(app, Rc::new(SystemObserver(system.clone())));
        system
    }

    fn update_brightness(&self, brightness: WaftBrightness) {
        self.snapshot
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .brightness = from_waft_brightness(brightness);
        self.tx.send_modify(|rev| *rev += 1);
    }

    fn update_locales(&self, locales: Vec<WaftLocale>) {
        self.snapshot
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .locales = from_waft_locales(locales);
        self.tx.send_modify(|rev| *rev += 1);
    }
}

struct SystemObserver(Arc<WaftSystem>);

impl WidgetsBindingObserver for SystemObserver {
    fn did_change_platform_brightness(&self, app: &mut App) {
        self.0
            .update_brightness(app.platform().platform_brightness());
    }

    fn did_change_locales(&self, app: &mut App, _locales: Option<&[WaftLocale]>) {
        self.0.update_locales(app.platform().locales());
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
