//! Where the programs' video decoders go: each opening, each chunk and each asking for a frame
//! posted to the thread Waft's decoders live on (`open_video_decoders`), and each answer back in
//! the program's terms (`video_values`). The decoders are a GPU's, the one a program's device is
//! on, so an opening and a question of what a stream's support is carry the GPU they are for; a
//! decoder once open is reached by its key alone. A frame is asked for only as the engine asks,
//! which it does once the program has room for one, so none waits between Waft and the engine.
//!
//! The invariant: a decoder's calls reach its thread after its opening, which answers before the
//! engine holds the decoder, and its removal last, posted as the engine lets go of it; and a call
//! whose answer cannot come, as WaOS quits, is answered at once, so no program waits for it.

use std::future::pending;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use futures::channel::oneshot;
use futures::future::BoxFuture;
use futures::stream::{self, BoxStream};
use futures::{FutureExt, StreamExt};
use waft::ui::video_decoders as decoders;
use waos_engine::bindings::wasdk::media::video_decoders::{
    DecoderError, VideoDecoderOptions, VideoStreamDescription,
};
use waos_engine::bindings::wasdk::media::video_streams::{EncodedChunk, VideoStreamSetup};
use waos_engine::{
    DecodedFrame, DeviceGpus, DeviceVideoDecoder, DeviceVideoDecoders, GpuId, OpenedVideoDecoder,
    VideoDecodeSupportFuture, VideoDecoderFuture, VideoDecoderOpenFuture,
};
use waos_thread_bound::{ThreadBound, ThreadBoundCalls};

use super::open_video_decoders::{Answer, OpenVideoDecoders};
use super::video_values::{
    decoded_frame, program_error, program_kind, program_support, waft_chunk, waft_description,
    waft_gpu, waft_options, waft_setup,
};

/// The id the app gives each decoder a program opens, which its calls carry.
pub(crate) type DecoderKey = u64;

/// Waft's decoders on their thread, as any thread reaches them.
type DecodersThread = ThreadBound<OpenVideoDecoders>;

/// Waft's video decoders of every GPU, as the engine reaches them: every call posted to the
/// decoders' thread, each decoder under a key of its own whichever GPU's it is.
pub(crate) struct WaftGpus {
    decoders: DecodersThread,
    last_decoder: Arc<AtomicU64>,
}

impl WaftGpus {
    /// The GPUs' decoders, and their calls, to serve on the thread Waft's decoders live on.
    pub(crate) fn new() -> (WaftGpus, ThreadBoundCalls<OpenVideoDecoders>) {
        let (decoders, calls) = ThreadBound::new();
        let gpus = WaftGpus {
            decoders,
            last_decoder: Arc::default(),
        };
        (gpus, calls)
    }
}

impl DeviceGpus for WaftGpus {
    /// Decoders whose every call carries `gpu`; a GPU without decoders answers that it decodes
    /// nothing, and opens no decoder.
    fn video_decoders(&self, gpu: Option<GpuId>) -> Option<Arc<dyn DeviceVideoDecoders>> {
        Some(Arc::new(WaftVideoDecoders {
            gpu: gpu.map(waft_gpu),
            decoders: self.decoders.clone(),
            last_decoder: Arc::clone(&self.last_decoder),
        }))
    }
}

/// One GPU's video decoders, as the engine reaches them: every call posted to the decoders'
/// thread.
struct WaftVideoDecoders {
    /// The GPU they are of, the system's default where none.
    gpu: Option<waft::ui::GpuId>,
    decoders: DecodersThread,
    last_decoder: Arc<AtomicU64>,
}

impl DeviceVideoDecoders for WaftVideoDecoders {
    fn support(&self, description: VideoStreamDescription) -> VideoDecodeSupportFuture {
        let (gpu, description) = (self.gpu, waft_description(description));
        let (answer, answered) = oneshot::channel();
        post(&self.decoders, move |decoders| {
            decoders.support(gpu, description, answer)
        });
        Box::pin(async move { program_support(answered.await.unwrap_or_else(|_| no_support())) })
    }

    fn open(
        &self,
        setup: VideoStreamSetup,
        options: VideoDecoderOptions,
    ) -> VideoDecoderOpenFuture {
        let decoder = self.last_decoder.fetch_add(1, Ordering::Relaxed) + 1;
        let decoders = self.decoders.clone();
        let (answer, answered) = oneshot::channel();
        let (ended, has_ended) = oneshot::channel();
        let (gpu, asked) = (self.gpu, (waft_setup(setup), waft_options(options)));
        post(&self.decoders, move |open| {
            open.open(gpu, decoder, asked, answer, ended)
        });
        Box::pin(async move {
            let kind = answered
                .await
                .unwrap_or_else(|_| Err(quitting()))
                .map_err(program_error)?;
            Ok(OpenedVideoDecoder {
                frames: frames_of(decoder, decoders.clone()),
                ended: ended_by_itself(has_ended),
                decoder: Arc::new(WaftVideoDecoder { decoder, decoders }),
                kind: program_kind(kind),
            })
        })
    }
}

/// A decoder's frames, each asked of its thread as the engine asks for the next, and ended once
/// Waft's decoder has; a frame of a kind the engine does not take is passed over.
fn frames_of(decoder: DecoderKey, decoders: DecodersThread) -> BoxStream<'static, DecodedFrame> {
    stream::unfold(decoders, move |decoders| async move {
        loop {
            let (answer, answered) = oneshot::channel();
            post(&decoders, move |open| open.next_frame(decoder, answer));
            let frame = answered.await.ok().flatten()?;
            if let Some(decoded) = decoded_frame(&frame) {
                return Some((decoded, decoders));
            }
        }
    })
    .boxed()
}

/// Why the decoder ended by itself, as Waft tells; never, for one that does not.
fn ended_by_itself(
    has_ended: oneshot::Receiver<decoders::DecoderError>,
) -> BoxFuture<'static, DecoderError> {
    async move {
        match has_ended.await {
            Ok(reason) => program_error(reason),
            Err(_) => pending().await,
        }
    }
    .boxed()
}

/// One decoder a program opened, as the engine reaches it: its calls posted in the order made,
/// its removal last, as it drops.
struct WaftVideoDecoder {
    decoder: DecoderKey,
    decoders: DecodersThread,
}

impl WaftVideoDecoder {
    /// Posts the call `asking` makes of the answer it is handed, and answers what comes back in
    /// the program's terms, or that WaOS is quitting where nothing will.
    fn ask<F: Future<Output = ()> + 'static>(
        &self,
        asking: impl FnOnce(&OpenVideoDecoders, DecoderKey, Answer) -> F + Send + 'static,
    ) -> VideoDecoderFuture {
        let decoder = self.decoder;
        let (answer, answered) = oneshot::channel();
        post(&self.decoders, move |open| asking(open, decoder, answer));
        Box::pin(async move {
            answered
                .await
                .unwrap_or_else(|_| Err(quitting()))
                .map_err(program_error)
        })
    }
}

impl DeviceVideoDecoder for WaftVideoDecoder {
    fn decode(&self, chunk: EncodedChunk) -> VideoDecoderFuture {
        let chunk = waft_chunk(chunk);
        self.ask(move |open, decoder, answer| open.decode(decoder, chunk, answer))
    }

    fn drain(&self) -> VideoDecoderFuture {
        self.ask(|open, decoder, answer| open.drain(decoder, answer))
    }

    fn reset(&self) {
        let decoder = self.decoder;
        let _ = self.decoders.post(move |open| open.reset(decoder));
    }

    fn configure(&self, setup: VideoStreamSetup) -> VideoDecoderFuture {
        let setup = waft_setup(setup);
        self.ask(move |open, decoder, answer| open.configure(decoder, setup, answer))
    }
}

impl Drop for WaftVideoDecoder {
    fn drop(&mut self) {
        let decoder = self.decoder;
        let _ = self.decoders.post(move |open| open.remove(decoder));
    }
}

/// Posts `call` to the decoders' thread, which finishes the work it starts; nothing where WaOS
/// is quitting, the call's answer then dropped with it, which its asker hears as quitting.
fn post<F: Future<Output = ()> + 'static>(
    decoders: &DecodersThread,
    call: impl FnOnce(&mut OpenVideoDecoders) -> F + Send + 'static,
) {
    if decoders.post_then(call).is_err() {
        tracing::info!("WaOS is quitting: a video decoder's call goes nowhere");
    }
}

fn quitting() -> decoders::DecoderError {
    decoders::DecoderError::Failed("WaOS is quitting".to_owned())
}

/// What is said of decoding a stream where nothing can ask the system, or the GPU has no
/// decoders: that it decodes none.
pub(crate) fn no_support() -> decoders::VideoDecodeSupport {
    decoders::VideoDecodeSupport {
        hardware: decoders::DecodeSupport::No,
        software: decoders::DecodeSupport::No,
    }
}
