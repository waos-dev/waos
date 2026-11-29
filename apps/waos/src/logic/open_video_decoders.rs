//! Waft's video decoders the programs opened, and each of the engine's calls carried out on them
//! ([`OpenVideoDecoders`]): a decoder opened on the decoders of the GPU the call names as the
//! engine asks, kept once it opened until the program lets it go, each chunk handed to it and each
//! frame asked of it, and each answer sent back once Waft has it. Waft's decoders live on one
//! thread, so this does too, as the value a `ThreadBound` holds (`video_decoder_calls`): the main
//! thread where WaOS is a Waft app (`state::video_decoders`), a thread of the decoders' own where
//! it is not (`video_decoder_thread`). What waits for one of Waft's answers is work the thread
//! finishes.
//!
//! The invariant: every call is answered once, with what Waft answered, or with a failure where
//! the decoder is not open here; and a decoder opened for a program that no longer waits for it
//! is let go at once, so none is kept that no program holds.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use futures::FutureExt;
use futures::channel::oneshot;
use futures::future::{Either, LocalBoxFuture, select};
use waft::ui::GpuId;
use waft::ui::video_decoders as decoders;

use super::video_decoder_calls::{DecoderKey, no_support};

/// Waft's decoders of the GPU an id names, the system's default where none; none where it has
/// none.
pub(crate) type GpuDecoders = Box<dyn Fn(Option<GpuId>) -> Option<Rc<dyn decoders::VideoDecoders>>>;

/// Where a decoder's answer to a chunk, a drain or a setup goes.
pub(crate) type Answer = oneshot::Sender<Result<(), decoders::DecoderError>>;

/// What waits for Waft's answer to a call: work the decoders' thread finishes.
type Work = LocalBoxFuture<'static, ()>;

/// Waft's decoders the programs opened, by the app's key for each, over the GPUs' decoders.
pub(crate) struct OpenVideoDecoders {
    decoders_of: GpuDecoders,
    /// Shared with the work that keeps a decoder once Waft has opened it.
    opened: Rc<RefCell<HashMap<DecoderKey, OpenDecoder>>>,
}

/// One of Waft's decoders a program opened, with what ends the watch for its end as it goes.
struct OpenDecoder {
    decoder: Arc<dyn decoders::VideoDecoder>,
    _removed: oneshot::Sender<()>,
}

impl OpenVideoDecoders {
    /// None opened yet, of the GPUs' decoders `decoders_of` answers.
    pub(crate) fn new(decoders_of: GpuDecoders) -> OpenVideoDecoders {
        OpenVideoDecoders {
            decoders_of,
            opened: Rc::default(),
        }
    }

    /// Answers into `answer` what the system says of decoding `description` on the GPU `gpu`
    /// names; that it decodes none where the GPU has no decoders.
    pub(crate) fn support(
        &self,
        gpu: Option<GpuId>,
        description: decoders::VideoStreamDescription,
        answer: oneshot::Sender<decoders::VideoDecodeSupport>,
    ) -> Work {
        match (self.decoders_of)(gpu) {
            Some(system) => answered_once_done(system.support(&description), answer),
            None => answered_now(answer, no_support()),
        }
    }

    /// Opens a decoder of the GPU `gpu` names, kept under `decoder` once it opened while a
    /// program waits for it, answered into `answer`; `ended` is told why, should it end by itself
    /// before the program lets it go.
    pub(crate) fn open(
        &self,
        gpu: Option<GpuId>,
        decoder: DecoderKey,
        (setup, options): (decoders::VideoStreamSetup, decoders::VideoDecoderOptions),
        answer: oneshot::Sender<Result<decoders::CodecKind, decoders::DecoderError>>,
        ended: oneshot::Sender<decoders::DecoderError>,
    ) -> Work {
        let Some(system) = (self.decoders_of)(gpu) else {
            return answered_now(answer, Err(no_decoders()));
        };
        let opening = system.open(setup, options);
        let opened = Rc::clone(&self.opened);
        async move {
            let waft = match opening.await {
                Ok(waft) => waft,
                // A program that ended meanwhile hears nothing.
                Err(error) => return drop(answer.send(Err(error))),
            };
            let (removed, was_removed) = oneshot::channel();
            let has_ended = waft.ended();
            let kind = waft.kind();
            let open = OpenDecoder {
                decoder: waft,
                _removed: removed,
            };
            opened.borrow_mut().insert(decoder, open);
            if answer.send(Ok(kind)).is_err() {
                opened.borrow_mut().remove(&decoder);
                return;
            }
            if let Either::Left((reason, _)) = select(has_ended, was_removed).await {
                let _ = ended.send(reason);
            }
        }
        .boxed_local()
    }

    /// Hands `chunk` to the decoder `decoder`, answering into `answer` once Waft has taken it.
    pub(crate) fn decode(
        &self,
        decoder: DecoderKey,
        chunk: decoders::EncodedChunk,
        answer: Answer,
    ) -> Work {
        match self.decoder(decoder) {
            Some(waft) => answered_once_done(waft.decode(chunk), answer),
            None => answered_now(answer, Err(not_open())),
        }
    }

    /// Asks the decoder `decoder` for its next frame, answering into `answer`; none once it has
    /// ended.
    pub(crate) fn next_frame(
        &self,
        decoder: DecoderKey,
        answer: oneshot::Sender<Option<Arc<dyn waft::ui::VideoFrame>>>,
    ) -> Work {
        match self.decoder(decoder) {
            Some(waft) => answered_once_done(waft.next_frame(), answer),
            None => answered_now(answer, None),
        }
    }

    /// Drains the decoder `decoder`, answering into `answer` once Waft has.
    pub(crate) fn drain(&self, decoder: DecoderKey, answer: Answer) -> Work {
        match self.decoder(decoder) {
            Some(waft) => answered_once_done(waft.drain(), answer),
            None => answered_now(answer, Err(not_open())),
        }
    }

    pub(crate) fn reset(&self, decoder: DecoderKey) {
        if let Some(waft) = self.decoder(decoder) {
            waft.reset();
        }
    }

    /// Sets the decoder `decoder` up anew with `setup`, answering into `answer` once Waft has.
    pub(crate) fn configure(
        &self,
        decoder: DecoderKey,
        setup: decoders::VideoStreamSetup,
        answer: Answer,
    ) -> Work {
        match self.decoder(decoder) {
            Some(waft) => answered_once_done(waft.configure(setup), answer),
            None => answered_now(answer, Err(not_open())),
        }
    }

    /// The program let the decoder `decoder` go.
    pub(crate) fn remove(&self, decoder: DecoderKey) {
        self.opened.borrow_mut().remove(&decoder);
    }

    /// Waft's decoder open under `decoder`, if it is.
    fn decoder(&self, decoder: DecoderKey) -> Option<Arc<dyn decoders::VideoDecoder>> {
        self.opened
            .borrow()
            .get(&decoder)
            .map(|open| Arc::clone(&open.decoder))
    }
}

/// Answers into `answer` what `doing` answers, once Waft has.
fn answered_once_done<T: 'static>(
    doing: impl Future<Output = T> + 'static,
    answer: oneshot::Sender<T>,
) -> Work {
    async move {
        // A program that ended meanwhile hears nothing.
        let _ = answer.send(doing.await);
    }
    .boxed_local()
}

/// Answers `answered` into `answer` now; no work is left.
fn answered_now<T>(answer: oneshot::Sender<T>, answered: T) -> Work {
    // A program that ended meanwhile hears nothing.
    let _ = answer.send(answered);
    async {}.boxed_local()
}

fn not_open() -> decoders::DecoderError {
    decoders::DecoderError::Failed("the decoder is not open in WaOS".to_owned())
}

/// What opening a decoder of a GPU with none is answered.
fn no_decoders() -> decoders::DecoderError {
    decoders::DecoderError::Unsupported("the GPU has no video decoders".to_owned())
}
