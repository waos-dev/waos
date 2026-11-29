//! The engine's device in the WaOS app: Waft's hardware services (the clipboard, opener, players,
//! reading of media, image codecs, video decoders and cameras), Waft's frame readers, this
//! system's simulated cameras, this computer's sound devices and fonts, and the machine's
//! settings with their changes.

use waft::App;
use waos_engine::{Device, DeviceImageCodecs, DeviceVideoFrameReaders};
use waos_local::LocalCapabilities;

use std::sync::Arc;

use super::WaftParts;
use super::machine_facts::MachineFacts;
use super::shells::this_system;
use crate::logic::frame_readers::ReadersOnRequest;

/// The machine `app` runs on, with `waft`'s parts and `local`'s sound devices and fonts as its
/// hardware services, and the settings of `facts`.
pub(super) fn device(
    app: &App,
    waft: &WaftParts,
    facts: &MachineFacts,
    local: &LocalCapabilities,
) -> Device {
    let platform = app.platform();
    let platform = platform.as_ref();
    let codecs = waft.image_codecs.as_ref();
    let photo_codecs = codecs.map(|codecs| Arc::<dyn DeviceImageCodecs>::from(codecs.shell()));
    Device {
        cameras: waft.cameras.as_ref().map(super::Cameras::shell),
        simulated_cameras: this_system::simulated_cameras(photo_codecs),
        image_codecs: codecs.map(super::ImageCodecs::shell),
        gpus: waft
            .video_decoders
            .as_ref()
            .map(super::VideoDecoders::shell),
        video_frame_readers: platform
            .video_frame_readers()
            .map(|_| Box::new(ReadersOnRequest) as Box<dyn DeviceVideoFrameReaders>),
        media_players: waft.media_players.as_ref().map(super::MediaPlayers::shell),
        media_assets: waft.media_assets.as_ref().map(super::MediaAssets::shell),
        clipboard: waft.clipboard.as_ref().map(super::Clipboard::shell),
        opener: waft.opener.as_ref().map(super::Opener::shell),
        audio: Some(local.audio()),
        fonts: Some(local.fonts()),
        locales: facts.locales.clone(),
        time_zone: facts.time_zone.clone(),
        brightness: facts.brightness.clone(),
        caption_style: facts.caption_style.clone(),
    }
}
