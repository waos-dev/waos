//! Conversions between `wasdk::system` / `wasi:clocks/monotonic-clock` and `waft-embedder`.

use std::sync::OnceLock;
use std::time::Duration;

use waft_embedder::{Brightness, Locale, TargetPlatform};
use wasdk::{monotonic_clock, system};
use web_time::Instant;

struct ClockOrigin {
    instant: Instant,
    nanos: u64,
}

fn clock_origin() -> &'static ClockOrigin {
    static ORIGIN: OnceLock<ClockOrigin> = OnceLock::new();
    ORIGIN.get_or_init(|| ClockOrigin {
        instant: Instant::now(),
        nanos: monotonic_clock::now(),
    })
}

/// Converts a WASI monotonic timestamp in nanoseconds into a `web_time::Instant`.
pub(crate) fn instant_of(nanos: u64) -> Instant {
    let origin = clock_origin();
    if nanos >= origin.nanos {
        origin.instant + Duration::from_nanos(nanos - origin.nanos)
    } else {
        origin
            .instant
            .checked_sub(Duration::from_nanos(origin.nanos - nanos))
            .unwrap_or(origin.instant)
    }
}

/// Current host time as a `Duration` since the adapter's clock origin.
pub(crate) fn elapsed_now() -> Duration {
    Duration::from_nanos(monotonic_clock::now().saturating_sub(clock_origin().nanos))
}

/// Converts a WASI monotonic timestamp in nanoseconds to an elapsed `Duration` since origin.
pub(crate) fn elapsed_of(nanos: u64) -> Duration {
    Duration::from_nanos(nanos.saturating_sub(clock_origin().nanos))
}

pub(crate) fn target_platform_of(os: system::OperatingSystem) -> TargetPlatform {
    match os {
        system::OperatingSystem::Android => TargetPlatform::Android,
        system::OperatingSystem::Fuchsia => TargetPlatform::Fuchsia,
        system::OperatingSystem::Ios => TargetPlatform::IOS,
        system::OperatingSystem::Linux => TargetPlatform::Linux,
        system::OperatingSystem::Macos => TargetPlatform::MacOS,
        system::OperatingSystem::Windows => TargetPlatform::Windows,
        system::OperatingSystem::Other => TargetPlatform::Linux,
    }
}

pub(crate) fn brightness_of(b: system::Brightness) -> Brightness {
    match b {
        system::Brightness::Light => Brightness::Light,
        system::Brightness::Dark => Brightness::Dark,
    }
}

pub(crate) fn locale_of(l: system::Locale) -> Locale {
    let mut locale = Locale::new(l.language);
    if let Some(script) = l.script {
        locale = locale.script_code(script);
    }
    if let Some(region) = l.region {
        locale = locale.country_code(region);
    }
    locale
}

pub(crate) fn language_tags(locales: Vec<system::Locale>) -> Vec<String> {
    locales
        .into_iter()
        .map(|l| locale_of(l).to_language_tag())
        .collect()
}
