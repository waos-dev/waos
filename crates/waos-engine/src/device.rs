//! What the embedding app supplies of the user's machine ([`Device`]): its hardware services
//! (cameras, sound devices, codecs, frame readers, video decoders, players, media assets,
//! clipboard, opener, fonts) and
//! its settings (languages, time zone, light or dark, caption style), as a system's device services own them: on macOS CoreMediaIO,
//! VideoToolbox and the pasteboard server; on Android CameraService, MediaCodec and
//! ClipboardService. What shows apps to their user is the [`Shell`](crate::Shell)'s.

use std::sync::{Arc, Mutex};

use tokio::sync::watch;
use waos_capabilities::AudioDevices;
use waos_capabilities::valo_fontmgr::FontManager;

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
    /// The machine's sound devices, which a program's graph plays on and records from; none, and
    /// then a program's `get-audio` answers none.
    pub audio: Option<Arc<dyn AudioDevices>>,
    /// The machine's installed fonts: the manager every program's `wasdk:platform/fonts` answers
    /// from, behind a lock since it caches its lookups. With none, every answer is empty.
    pub fonts: Option<Arc<Mutex<dyn FontManager>>>,
    /// The user's languages, most preferred first, and each change of them.
    pub locales: watch::Receiver<Vec<Locale>>,
    /// The IANA name of the user's time zone, none where the system has none, and each change of
    /// it.
    pub time_zone: watch::Receiver<Option<String>>,
    /// The user's light or dark preference, and each change of it.
    pub brightness: watch::Receiver<Brightness>,
    /// How the user set captions to look, and each change of it; none where the system keeps no
    /// caption settings, and then a program's `get-caption-settings` answers none.
    pub caption_style: Option<watch::Receiver<CaptionStyle>>,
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
            audio: None,
            fonts: None,
            locales: watch::channel(Vec::new()).1,
            time_zone: watch::channel(None).1,
            brightness: watch::channel(Brightness::Light).1,
            caption_style: None,
        }
    }
}
