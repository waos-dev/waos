//! What the embedding app supplies of the user's machine ([`Device`]): its hardware services
//! (cameras, codecs, frame readers, video decoders, players, media assets, clipboard, opener) and
//! its settings (languages, time zone, light or dark, caption style), as a system's device services own them: on macOS CoreMediaIO,
//! VideoToolbox and the pasteboard server; on Android CameraService, MediaCodec and
//! ClipboardService. What shows apps to their user is the [`Shell`](crate::Shell)'s.

use std::sync::Arc;

use crate::bindings::wasdk::media::caption_settings::CaptionStyle;
use crate::bindings::wasdk::platform::system::{Brightness, Locale};
use crate::shell::{
    ShellCameras, ShellClipboard, ShellGpus, ShellImageCodecs, ShellMediaAssets, ShellMediaPlayers,
    ShellOpener, ShellVideoFrameReaders,
};

/// The user's machine, one part per kind of hardware service, and its settings: a part is none
/// where the machine has none, and then a program's `get-…` for it answers none.
#[derive(Clone)]
pub struct Device {
    /// The machine's cameras.
    pub cameras: Option<Arc<dyn ShellCameras>>,
    /// Cameras of WaOS's own, a test pattern, which a program whose camera answer is simulated
    /// lists and opens in place of the machine's; none, and then such a program lists no camera.
    pub simulated_cameras: Option<Arc<dyn ShellCameras>>,
    /// The machine's image codecs.
    pub image_codecs: Option<Arc<dyn ShellImageCodecs>>,
    /// The machine's GPUs, each with its video decoders.
    pub gpus: Option<Arc<dyn ShellGpus>>,
    /// The machine's frame readers; none where it hands out no frames.
    pub video_frame_readers: Option<Arc<dyn ShellVideoFrameReaders>>,
    /// The machine's players.
    pub media_players: Option<Arc<dyn ShellMediaPlayers>>,
    /// The machine's reading of media without playing it.
    pub media_assets: Option<Arc<dyn ShellMediaAssets>>,
    /// The machine's clipboard.
    pub clipboard: Option<Arc<dyn ShellClipboard>>,
    /// The machine's opener, which hands a link or a file to another app.
    pub opener: Option<Arc<dyn ShellOpener>>,
    /// The user's languages as the engine starts, most preferred first.
    pub locales: Vec<Locale>,
    /// The IANA name of the user's time zone as the engine starts; none where the system has
    /// none.
    pub time_zone: Option<String>,
    /// The user's light or dark preference as the engine starts.
    pub brightness: Brightness,
    /// How the user set captions to look as the engine starts; none where the system keeps no
    /// caption settings, and then a program's `get-caption-settings` answers none.
    pub caption_style: Option<CaptionStyle>,
}

/// A machine with no hardware services, light, in no language and no time zone.
impl Default for Device {
    fn default() -> Device {
        Device {
            cameras: None,
            simulated_cameras: None,
            image_codecs: None,
            gpus: None,
            video_frame_readers: None,
            media_players: None,
            media_assets: None,
            clipboard: None,
            opener: None,
            locales: Vec::new(),
            time_zone: None,
            brightness: Brightness::Light,
            caption_style: None,
        }
    }
}
