//! The system's video decoders on a thread of their own: how a WaOS that is no Waft app, a
//! headless one, serves them to the engine. Waft's decoders for this system (`os`) are made on
//! the thread and stay there, as they would on a Waft app's main thread, and the engine's calls
//! reach it as they reach that one (`video_decoder_calls`), carried out the same
//! (`open_video_decoders`). They are every GPU's: Waft decodes so far on Apple's systems alone,
//! which name no GPU. Decoding needs no window, so nothing here asks for one.
//!
//! The invariant: the thread ends once the engine has let go of its shell's decoders, and what it
//! was waiting on then is dropped, which answers every call still open.

use std::rc::Rc;
use std::sync::mpsc;
use std::thread;

use futures::executor::LocalPool;
use waos_engine::DeviceGpus;

use super::open_video_decoders::OpenVideoDecoders;
use super::video_decoder_calls::WaftGpus;
use crate::os;

/// The system's decoders as the engine's shell has them, each call carried out on a thread
/// started here; none where Waft has no decoders for this system.
pub(crate) fn start() -> Option<Box<dyn DeviceGpus>> {
    let (shell, calls) = WaftGpus::new();
    let (found, was_found) = mpsc::channel();
    thread::Builder::new()
        .name("waos video decoders".to_owned())
        .spawn(move || {
            // Waft's decoders are not sent between threads, so they are made on this one.
            let system = os::video_decoders();
            let _ = found.send(system.is_some());
            if let Some(system) = system {
                let decoders_of = Box::new(move |_gpu| Some(Rc::clone(&system)));
                // Every GPU's: Waft decodes so far on Apple's systems alone, which name no GPU.
                LocalPool::new().run_until(calls.serve(OpenVideoDecoders::new(decoders_of)));
            }
        })
        .expect("the system starts a thread");
    let found = was_found.recv().unwrap_or(false);
    found.then(|| Box::new(shell) as Box<dyn DeviceGpus>)
}
