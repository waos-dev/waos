//! The system's video decoders as the test shell keeps them: each decoder opened recorded with
//! what it was opened for and what it is asked, in order. A decoder puts a frame out for each
//! chunk it is handed, at once and in the order handed, with the chunk's time, a decoder's own
//! picture in two planes; a chunk whose first
//! byte is [`DAMAGED`] it answers as damaged; and a test takes the decoder away as the system
//! would.

use std::future::ready;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use super::video_frames::HeldFrame;
use futures::StreamExt;
use futures::channel::{mpsc, oneshot};
use futures::future::BoxFuture;
use futures::stream::BoxStream;
use waos_engine::bindings::wasdk::media::video_decoders::{
    DecodeSupport, DecoderError, VideoDecodeSupport, VideoDecoderOptions, VideoStreamDescription,
};
use waos_engine::bindings::wasdk::media::video_frames::{
    ColorRange, PixelAspect, PixelRect, VideoColor,
};
use waos_engine::bindings::wasdk::media::video_streams::{
    CodecKind, EncodedChunk, VideoStreamSetup,
};
use waos_engine::{
    DecodedFrame, DeviceVideoDecoder, DeviceVideoDecoders, OpenedVideoDecoder,
    VideoDecodeSupportFuture, VideoDecoderFuture, VideoDecoderOpenFuture,
};
use waos_headless::testing::Changes;

/// The first byte of a chunk a test decoder answers as damaged.
pub const DAMAGED: u8 = 0xBD;

/// The part of its 64 by 48 buffer a test decoder says is picture.
pub const VISIBLE: PixelRect = PixelRect {
    x: 2,
    y: 4,
    width: 60,
    height: 40,
};

/// The brightness of every sample of a test decoder's pictures, and their colour, its blue
/// difference and then its red: red, in BT.709 over video's range.
pub const LUMA: u8 = 63;
pub const CHROMA: [u8; 2] = [102, 240];

/// Decoders that keep each one opened.
#[derive(Default)]
pub struct TestVideoDecoders {
    opened: Mutex<Vec<Arc<TestDecoder>>>,
    changes: Arc<Changes>,
}

impl TestVideoDecoders {
    /// Decoders of which none is opened, announcing each opening and each call to `changes`.
    pub fn announcing(changes: &Arc<Changes>) -> TestVideoDecoders {
        TestVideoDecoders {
            opened: Mutex::default(),
            changes: Arc::clone(changes),
        }
    }

    /// The decoders opened, in order.
    pub fn opened(&self) -> Vec<Arc<TestDecoder>> {
        self.opened.lock().unwrap().clone()
    }
}

impl DeviceVideoDecoders for TestVideoDecoders {
    /// As a system that lists its software decoders and says nothing of its hardware until
    /// tried.
    fn support(&self, _description: VideoStreamDescription) -> VideoDecodeSupportFuture {
        Box::pin(ready(VideoDecodeSupport {
            hardware: DecodeSupport::Unknown,
            software: DecodeSupport::Yes,
        }))
    }

    fn open(
        &self,
        setup: VideoStreamSetup,
        options: VideoDecoderOptions,
    ) -> VideoDecoderOpenFuture {
        let (put_out, frames) = mpsc::unbounded();
        let (end, ended) = oneshot::channel();
        let decoder = Arc::new(TestDecoder {
            setup,
            options,
            calls: Mutex::default(),
            put_out: Mutex::new(Some(put_out)),
            end: Mutex::new(Some(end)),
            taken: Arc::default(),
            changes: Arc::clone(&self.changes),
        });
        self.opened.lock().unwrap().push(Arc::clone(&decoder));
        self.changes.announce();
        let opened = OpenedVideoDecoder {
            frames: counted(frames, Arc::clone(&decoder.taken)),
            // A decoder never taken away never ends by itself.
            ended: Box::pin(async move {
                match ended.await {
                    Ok(reason) => reason,
                    Err(_) => std::future::pending().await,
                }
            }) as BoxFuture<'static, DecoderError>,
            decoder,
            kind: CodecKind::Software,
        };
        Box::pin(ready(Ok(opened)))
    }
}

/// What a decoder was asked.
#[derive(Clone, Debug, PartialEq)]
pub enum DecoderCall {
    /// A chunk, by its timestamp.
    Decode(i64),
    Drain,
    Reset,
    Configure,
}

/// One decoder a program opened, as the test sees it.
pub struct TestDecoder {
    pub setup: VideoStreamSetup,
    pub options: VideoDecoderOptions,
    calls: Mutex<Vec<DecoderCall>>,
    /// Where its frames go; none once it was taken away.
    put_out: Mutex<Option<mpsc::UnboundedSender<SentFrame>>>,
    end: Mutex<Option<oneshot::Sender<DecoderError>>>,
    /// How many of its frames the engine has taken.
    taken: Arc<AtomicUsize>,
    changes: Arc<Changes>,
}

impl TestDecoder {
    /// What it was asked, in order.
    pub fn calls(&self) -> Vec<DecoderCall> {
        self.calls.lock().unwrap().clone()
    }

    /// How many of its frames the engine has taken.
    pub fn frames_taken(&self) -> usize {
        self.taken.load(Ordering::Relaxed)
    }

    /// The system takes the decoder away: its frames end, and it ends as lost.
    pub fn lose(&self) {
        self.put_out.lock().unwrap().take();
        if let Some(end) = self.end.lock().unwrap().take() {
            let _ = end.send(DecoderError::Lost);
        }
    }

    fn record(&self, call: DecoderCall) {
        self.calls.lock().unwrap().push(call);
        self.changes.announce();
    }

    /// Puts out the picture of `chunk`.
    #[cfg(target_vendor = "apple")]
    fn put_out(&self, chunk: &EncodedChunk) {
        let sent = SentFrame {
            picture: HeldFrame::new(super::video_frames::two_plane_frame(LUMA, CHROMA)),
            timestamp: chunk.timestamp,
            duration: chunk.duration,
        };
        if let Some(put_out) = &*self.put_out.lock().unwrap() {
            let _ = put_out.unbounded_send(sent);
        }
    }

    /// No picture: the test's frames are Apple's pixel buffers.
    #[cfg(not(target_vendor = "apple"))]
    fn put_out(&self, _chunk: &EncodedChunk) {}
}

impl DeviceVideoDecoder for TestDecoder {
    fn decode(&self, chunk: EncodedChunk) -> VideoDecoderFuture {
        self.record(DecoderCall::Decode(chunk.timestamp));
        if chunk.data.first() == Some(&DAMAGED) {
            let damaged = DecoderError::BadData("the test's damaged chunk".to_owned());
            return Box::pin(ready(Err(damaged)));
        }
        self.put_out(&chunk);
        Box::pin(ready(Ok(())))
    }

    fn drain(&self) -> VideoDecoderFuture {
        self.record(DecoderCall::Drain);
        Box::pin(ready(Ok(())))
    }

    fn reset(&self) {
        self.record(DecoderCall::Reset);
    }

    fn configure(&self, _setup: VideoStreamSetup) -> VideoDecoderFuture {
        self.record(DecoderCall::Configure);
        Box::pin(ready(Ok(())))
    }
}

/// A frame on its way from a decoder to the engine: its picture, and its chunk's time.
struct SentFrame {
    picture: HeldFrame,
    timestamp: i64,
    duration: Option<u64>,
}

impl SentFrame {
    /// The frame as a decoder hands it over, with what the test's stream says of every picture.
    fn into_decoded(self) -> DecodedFrame {
        DecodedFrame {
            frame: self.picture.into_frame(),
            timestamp: self.timestamp,
            duration: self.duration,
            visible_rect: VISIBLE,
            pixel_aspect: PixelAspect {
                width: 4,
                height: 3,
            },
            color: VideoColor {
                primaries: Some(1),
                transfer: Some(1),
                matrix: Some(1),
                range: Some(ColorRange::Limited),
                chroma_location: None,
            },
            hdr_metadata: None,
        }
    }
}

/// `frames` as a decoder's, each counted in `taken` as the engine takes it.
fn counted(
    frames: mpsc::UnboundedReceiver<SentFrame>,
    taken: Arc<AtomicUsize>,
) -> BoxStream<'static, DecodedFrame> {
    frames
        .map(move |frame| {
            taken.fetch_add(1, Ordering::Relaxed);
            frame.into_decoded()
        })
        .boxed()
}
