//! What the embedding app supplies of the user's machine ([`Device`]): its hardware services
//! (cameras, sound devices, codecs, frame readers, video decoders, players, media assets,
//! clipboard, opener, fonts) and
//! its settings (languages, time zone, light or dark, caption style), as a system's device services own them: on macOS CoreMediaIO,
//! VideoToolbox and the pasteboard server; on Android CameraService, MediaCodec and
//! ClipboardService. What shows apps to their user is the [`Shell`](crate::Shell)'s.

use tokio::sync::watch;
use waos_capabilities::AudioDevices;
use waos_capabilities::valo_fontmgr::FontManager;

use crate::bindings::wasdk::media::caption_settings::CaptionStyle;
use crate::bindings::wasdk::platform::system::{Brightness, Locale};
use crate::shell::{
    DeviceCameras, DeviceClipboard, DeviceGpus, DeviceImageCodecs, DeviceMediaAssets,
    DeviceMediaPlayers, DeviceOpener, DeviceVideoFrameReaders,
};

/// The user's machine, one part per kind of hardware service, and its settings: a part is none
/// where the machine has none, and then a program's `get-…` for it answers none.
pub struct Device {
    /// The machine's cameras.
    pub cameras: Option<Box<dyn DeviceCameras>>,
    /// Cameras of WaOS's own, a test pattern, which a program whose camera answer is simulated
    /// lists and opens in place of the machine's; none, and then such a program lists no camera.
    pub simulated_cameras: Option<Box<dyn DeviceCameras>>,
    /// The machine's image codecs.
    pub image_codecs: Option<Box<dyn DeviceImageCodecs>>,
    /// The machine's GPUs, each with its video decoders.
    pub gpus: Option<Box<dyn DeviceGpus>>,
    /// The machine's frame readers; none where it hands out no frames.
    pub video_frame_readers: Option<Box<dyn DeviceVideoFrameReaders>>,
    /// The machine's players.
    pub media_players: Option<Box<dyn DeviceMediaPlayers>>,
    /// The machine's reading of media without playing it.
    pub media_assets: Option<Box<dyn DeviceMediaAssets>>,
    /// The machine's clipboard.
    pub clipboard: Option<Box<dyn DeviceClipboard>>,
    /// The machine's opener, which hands a link or a file to another app.
    pub opener: Option<Box<dyn DeviceOpener>>,
    /// The machine's sound devices, which a program's graph plays on and records from; none, and
    /// then a program's `get-audio` answers none.
    pub audio: Option<Box<dyn AudioDevices>>,
    /// The machine's installed fonts: the manager every program's `wasdk:platform/fonts` answers
    /// from. With none, every answer is empty.
    pub fonts: Option<Box<dyn FontManager>>,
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

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::part::DevicePart;

    /// `clipboard`, as an app's state reaches it: the clipboard of a device with no other part.
    pub(crate) fn clipboard_of<T: DeviceClipboard + 'static>(
        clipboard: &Arc<T>,
    ) -> DevicePart<dyn DeviceClipboard> {
        let device = Arc::new(Device {
            clipboard: Some(Box::new(Arc::clone(clipboard))),
            ..Device::default()
        });
        DevicePart::of(&device, |device| device.clipboard.as_deref()).expect("its clipboard")
    }

    /// `fonts`, as an app's state reaches them: the fonts of a device with no other part.
    pub(crate) fn fonts_of(fonts: Box<dyn FontManager>) -> DevicePart<dyn FontManager> {
        let device = Arc::new(Device {
            fonts: Some(fonts),
            ..Device::default()
        });
        DevicePart::of(&device, |device| device.fonts.as_deref()).expect("its fonts")
    }
}
