//! WIT host implementations for `wasdk:audio/audio@1.0.0`.

mod contexts;
mod graph;
mod inputs;
mod kinds;

use waos_cap_audio::web_audio_api::context::{
    AudioContextLatencyCategory as LatencyCategory, AudioContextOptions,
};
use waos_kernel::ProcessHandle;
use waos_runner_wasm::WasmProcess;
use wasmtime::component::{Accessor, HasData, Linker, Resource, ResourceTable};

use crate::bindings::wasdk::audio::audio::{
    self, AudioContextLatencyCategory, AudioError, HostAudio, HostAudioContextOptions,
    HostAudioWithStore, MediaDeviceInfo,
};
use crate::mistakes::failing;
use crate::{Audio, Context, device_answer, get_audio};

#[derive(Default)]
struct AudioTable(ResourceTable);

pub(crate) struct AudioCtx<'a> {
    pub(crate) table: &'a mut ResourceTable,
    pub(crate) proc: &'a ProcessHandle,
}

pub(crate) trait AudioCtxView: Send {
    fn audio_ctx(&mut self) -> AudioCtx<'_>;
}

impl AudioCtxView for WasmProcess {
    fn audio_ctx(&mut self) -> AudioCtx<'_> {
        let (proc, table) = self.split_mut::<AudioTable>();
        AudioCtx {
            table: &mut table.0,
            proc,
        }
    }
}

pub(crate) struct HasAudio;

impl HasData for HasAudio {
    type Data<'a> = AudioCtx<'a>;
}

pub(crate) fn add_to_linker(linker: &mut Linker<WasmProcess>) -> wasmtime::Result<()> {
    audio::add_to_linker::<_, HasAudio>(linker, WasmProcess::audio_ctx)
}

impl AudioCtx<'_> {
    pub(crate) fn handle<T: Send + 'static>(&mut self, value: T) -> wasmtime::Result<Resource<T>> {
        Ok(self.table.push(value)?)
    }
}

impl audio::Host for AudioCtx<'_> {
    fn get_audio(&mut self) -> wasmtime::Result<Option<Resource<Audio>>> {
        if get_audio(self.proc).is_none() {
            return Ok(None);
        }
        Ok(Some(self.handle(Audio)?))
    }
}

impl HostAudio for AudioCtx<'_> {
    fn new_context(
        &mut self,
        _audio: Resource<Audio>,
        options: Resource<AudioContextOptions>,
    ) -> wasmtime::Result<Result<Resource<Context>, AudioError>> {
        let options = self.table.delete(options)?;
        let Some(audio) = get_audio(self.proc) else {
            return Ok(Err(AudioError::NotAllowed));
        };
        if !options.sink_id.is_empty() {
            return Ok(Err(AudioError::NotAllowed));
        }
        let sink_id = options.sink_id.clone();
        match device_answer(failing(|| audio.new_context(options))) {
            Ok(context) => Ok(Ok(self.handle(Context::new(context, sink_id))?)),
            Err(error) => Ok(Err(error)),
        }
    }

    fn drop(&mut self, audio: Resource<Audio>) -> wasmtime::Result<()> {
        self.table.delete(audio)?;
        Ok(())
    }
}

impl<T: AudioCtxView + 'static> HostAudioWithStore<T> for HasAudio {
    async fn select_audio_output(
        _accessor: &Accessor<T, Self>,
        _audio: Resource<Audio>,
    ) -> wasmtime::Result<Result<MediaDeviceInfo, AudioError>> {
        Ok(Err(AudioError::NotSupported(
            "audio output selection picker is not available on this host".to_owned(),
        )))
    }
}

impl HostAudioContextOptions for AudioCtx<'_> {
    fn new(&mut self) -> wasmtime::Result<Resource<AudioContextOptions>> {
        self.handle(AudioContextOptions::default())
    }

    fn latency_hint(
        &mut self,
        options: Resource<AudioContextOptions>,
        category: AudioContextLatencyCategory,
    ) -> wasmtime::Result<()> {
        self.table.get_mut(&options)?.latency_hint = category.into();
        Ok(())
    }

    fn latency_hint_seconds(
        &mut self,
        options: Resource<AudioContextOptions>,
        seconds: f64,
    ) -> wasmtime::Result<()> {
        wasmtime::ensure!(
            seconds > 0.0,
            "RangeError - a latency of {seconds} s: it must be more than none"
        );
        self.table.get_mut(&options)?.latency_hint = LatencyCategory::Custom(seconds);
        Ok(())
    }

    fn sample_rate(
        &mut self,
        options: Resource<AudioContextOptions>,
        sample_rate: f32,
    ) -> wasmtime::Result<()> {
        self.table.get_mut(&options)?.sample_rate = Some(sample_rate);
        Ok(())
    }

    fn sink_id(
        &mut self,
        options: Resource<AudioContextOptions>,
        sink_id: String,
    ) -> wasmtime::Result<()> {
        self.table.get_mut(&options)?.sink_id = sink_id;
        Ok(())
    }

    fn drop(&mut self, options: Resource<AudioContextOptions>) -> wasmtime::Result<()> {
        self.table.delete(options)?;
        Ok(())
    }
}
