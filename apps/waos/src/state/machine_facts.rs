//! The machine's facts, each a value with its changes, for the engine's shell (the screens) and
//! device (light or dark, the languages, the caption style and the time zone): each time Waft says
//! the screens, light or dark, or the languages may have changed, the whole value Waft answers now
//! is reported, and the engine works out itself what changed, so reporting more often than needed
//! tells programs nothing new; the caption style is reported at each change Waft tells of it,
//! which programs hear; and the time zone, which Waft does not report, is read again at each
//! change the system announces, where WaOS hears it (`os::watch_time_zone`, macOS so far).
//!
//! The screens change is one of Waft's metrics changes, as Flutter's `_updateDisplays` is, so
//! every metrics change sets the screens again.

use std::rc::Rc;

use tokio::sync::watch;
use waft::ui::Locale as WaftLocale;
use waft::{App, WidgetsBinding, WidgetsBindingObserver};
use waos_engine::Screen;
use waos_engine::bindings::wasdk::media::caption_settings::CaptionStyle;
use waos_engine::bindings::wasdk::platform::system::{Brightness, Locale};

use crate::logic::caption_style::caption_style;
use crate::logic::machine_facts::{brightness, locales, screens};
use crate::os::{self, TimeZoneChanges};

/// The machine's facts, each as it is now and with each change of it: the screens, which go to
/// the engine's shell, and the settings, which go to its device.
pub(crate) struct MachineFacts {
    pub(crate) screens: watch::Receiver<Vec<Screen>>,
    pub(crate) locales: watch::Receiver<Vec<Locale>>,
    pub(crate) time_zone: watch::Receiver<Option<String>>,
    pub(crate) brightness: watch::Receiver<Brightness>,
    /// None where the platform keeps no caption style.
    pub(crate) caption_style: Option<watch::Receiver<CaptionStyle>>,
}

/// What `app`'s platform reports of the machine now, and from now on each change of it.
pub(crate) fn follow(app: &mut App) -> MachineFacts {
    let platform = app.platform();
    let platform = platform.as_ref();
    let (screens_now, screens) = watch::channel(screens(platform));
    let (locales_now, locales) = watch::channel(locales(platform));
    let (brightness_now, brightness) = watch::channel(brightness(platform));
    let (caption_style_now, caption_style) = caption_style(platform).map(watch::channel).unzip();
    let (time_zone_now, time_zone) = watch::channel(os::time_zone());
    let reports = Rc::new(MachineReports {
        screens: screens_now,
        locales: locales_now,
        brightness: brightness_now,
        caption_style: caption_style_now,
        _time_zone_changes: watch_time_zone(time_zone_now),
    });
    WidgetsBinding::instance(app).add_observer(app, reports);
    MachineFacts {
        screens,
        locales,
        time_zone,
        brightness,
        caption_style,
    }
}

/// From now on, each change of the user's time zone the system announces reaches `time_zone`.
fn watch_time_zone(time_zone: watch::Sender<Option<String>>) -> Option<TimeZoneChanges> {
    os::watch_time_zone(move || {
        time_zone.send_replace(os::time_zone());
    })
}

/// Where Waft's reports of the machine go, for as long as Waft keeps the observer.
struct MachineReports {
    screens: watch::Sender<Vec<Screen>>,
    locales: watch::Sender<Vec<Locale>>,
    brightness: watch::Sender<Brightness>,
    caption_style: Option<watch::Sender<CaptionStyle>>,
    /// What hears the time zone change, for as long as the reports are kept.
    _time_zone_changes: Option<TimeZoneChanges>,
}

impl WidgetsBindingObserver for MachineReports {
    fn did_change_metrics(&self, app: &mut App) {
        self.screens.send_replace(screens(app.platform().as_ref()));
    }

    fn did_change_platform_brightness(&self, app: &mut App) {
        self.brightness
            .send_replace(brightness(app.platform().as_ref()));
    }

    fn did_change_locales(&self, app: &mut App, _locales: Option<&[WaftLocale]>) {
        self.locales.send_replace(locales(app.platform().as_ref()));
    }

    fn did_change_caption_style(&self, app: &mut App) {
        if let Some((sender, style)) =
            (self.caption_style.as_ref()).zip(caption_style(app.platform().as_ref()))
        {
            sender.send_replace(style);
        }
    }
}
