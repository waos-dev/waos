//! The machine's facts as the system reports them, passed on to the engine, whose apps hear what
//! changed: the screens, light or dark, the languages, the time zone, the caption style and what
//! is on the clipboard. Until the device reports its own changes, the shell sets them here.

use std::sync::Arc;

use waos_engine::bindings::wasdk::media::caption_settings::CaptionStyle;
use waos_engine::bindings::wasdk::platform::system::{Brightness, Locale};
use waos_engine::{Screen, ShellClipboardItem};

use crate::WaOS;

impl WaOS {
    /// The machine's screens now, the whole list, each time it changes.
    pub fn set_screens(&self, screens: Vec<Screen>) {
        self.engine.set_screens(screens);
    }

    /// The user's light or dark preference now.
    pub fn set_platform_brightness(&self, brightness: Brightness) {
        self.engine.set_platform_brightness(brightness);
    }

    /// The user's languages now, most preferred first.
    pub fn set_locales(&self, locales: Vec<Locale>) {
        self.engine.set_locales(locales);
    }

    /// The IANA name of the user's time zone now, none where the system has none.
    pub fn set_time_zone(&self, name: Option<String>) {
        self.engine.set_time_zone(name);
    }

    /// How the user set captions to look now.
    pub fn set_caption_style(&self, style: CaptionStyle) {
        self.engine.set_caption_style(style);
    }

    /// What is on the system's clipboard now, as the shell lists it, each time a writer other
    /// than the apps changes it.
    pub fn set_clipboard(&self, items: Vec<Arc<dyn ShellClipboardItem>>) {
        self.engine.set_clipboard(items);
    }
}
