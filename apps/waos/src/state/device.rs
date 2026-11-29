//! The engine's device in the WaOS app: Waft's hardware services (the clipboard, opener, players,
//! reading of media, image codecs, video decoders and cameras), Waft's frame readers, this
//! system's simulated cameras, and the machine's settings as Waft reports them as WaOS starts.

use waft::App;
use waos_engine::{Device, ShellVideoFrameReaders};

use std::sync::Arc;

use super::WaftParts;
use super::shells::this_system;
use crate::logic::caption_style::caption_style;
use crate::logic::frame_readers::ReadersOnRequest;
use crate::logic::machine_facts::{brightness, locales};
use crate::os;

/// The machine `app` runs on, with `waft`'s parts as its hardware services.
pub(super) fn device(app: &App, waft: &WaftParts) -> Device {
    let platform = app.platform();
    let platform = platform.as_ref();
    let image_codecs = waft.image_codecs.as_ref().map(super::ImageCodecs::shell);
    Device {
        cameras: waft.cameras.as_ref().map(super::Cameras::shell),
        simulated_cameras: this_system::simulated_cameras(image_codecs.clone()),
        image_codecs,
        gpus: waft
            .video_decoders
            .as_ref()
            .map(super::VideoDecoders::shell),
        video_frame_readers: platform
            .video_frame_readers()
            .map(|_| Arc::new(ReadersOnRequest) as Arc<dyn ShellVideoFrameReaders>),
        media_players: waft.media_players.as_ref().map(super::MediaPlayers::shell),
        media_assets: waft.media_assets.as_ref().map(super::MediaAssets::shell),
        clipboard: waft.clipboard.as_ref().map(super::Clipboard::shell),
        opener: waft.opener.as_ref().map(super::Opener::shell),
        locales: locales(platform),
        time_zone: os::time_zone(),
        brightness: brightness(platform),
        caption_style: caption_style(platform),
    }
}
