//! Bounded audio file decoding: measures total decoded/resampled samples with `symphonia` before
//! letting `web-audio-api` allocate the full `AudioBuffer`.

use std::io::Cursor;
use std::sync::Arc;

use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, TrackType};
use symphonia::core::io::{MediaSourceStream, ReadOnlySource};
use symphonia::core::meta::MetadataOptions;
use waos_cap_audio::web_audio_api::AudioBuffer;
use waos_cap_audio::web_audio_api::context::{BaseAudioContext, ConcreteBaseAudioContext};

use crate::MOST_SAMPLES;
use crate::bindings::wasdk::audio::audio::AudioError;
use crate::mistakes::failing;

pub(crate) fn decoded(
    data: Vec<u8>,
    context: &ConcreteBaseAudioContext,
) -> Result<AudioBuffer, AudioError> {
    let data = FileData(Arc::new(data));
    match fits(&data, context.sample_rate()) {
        Ok(true) => {}
        Ok(false) => return Err(too_long()),
        Err(error) => return Err(AudioError::Encoding(error.to_string())),
    }
    match failing(|| context.decode_audio_data_sync(Cursor::new(data))) {
        Ok(Ok(buffer)) => Ok(buffer),
        Ok(Err(error)) => Err(AudioError::Encoding(error.to_string())),
        Err(panic) => Err(AudioError::Encoding(panic)),
    }
}

fn too_long() -> AudioError {
    AudioError::NotSupported(format!(
        "the sound decodes to more than {MOST_SAMPLES} samples, which a buffer holds at most"
    ))
}

#[derive(Clone)]
struct FileData(Arc<Vec<u8>>);

impl AsRef<[u8]> for FileData {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

fn fits(data: &FileData, sample_rate: f32) -> Result<bool, SymphoniaError> {
    let source = ReadOnlySource::new(Cursor::new(data.clone()));
    let stream = MediaSourceStream::new(Box::new(source), Default::default());
    let mut format = symphonia::default::get_probe().probe(
        &Hint::new(),
        stream,
        FormatOptions::default(),
        MetadataOptions::default(),
    )?;
    let track = format
        .default_track(TrackType::Audio)
        .ok_or(SymphoniaError::Unsupported(
            "no default media track available",
        ))?;
    let track_id = track.id;
    let codec = track
        .codec_params
        .as_ref()
        .and_then(|params| params.audio())
        .ok_or(SymphoniaError::Unsupported(
            "the default track is not audio",
        ))?;
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(codec, &AudioDecoderOptions::default().verify(true))?;
    let mut frames = 0;
    while let Some(packet) = packet_or_end(format.next_packet())? {
        if packet.track_id != track_id {
            continue;
        }
        match decoder.decode(&packet) {
            Ok(decoded) => {
                frames += decoded.frames() as u64;
                let spec = decoded.spec();
                let held = samples_held(frames, spec.channels().count(), spec.rate(), sample_rate);
                if held > MOST_SAMPLES {
                    return Ok(false);
                }
            }
            Err(SymphoniaError::DecodeError(_) | SymphoniaError::IoError(_)) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(true)
}

fn packet_or_end<P>(read: Result<Option<P>, SymphoniaError>) -> Result<Option<P>, SymphoniaError> {
    match read {
        Err(SymphoniaError::IoError(error))
            if error.kind() == std::io::ErrorKind::UnexpectedEof =>
        {
            Ok(None)
        }
        read => read,
    }
}

fn samples_held(frames: u64, channels: usize, rate: u32, sample_rate: f32) -> u64 {
    let resampled = (frames as f64 * f64::from(sample_rate) / f64::from(rate)).ceil();
    let most = frames.max(resampled as u64);
    most.saturating_mul(channels as u64)
}

#[cfg(test)]
mod tests {
    use waos_cap_audio::web_audio_api::context::OfflineAudioContext;

    use super::*;

    fn wav(rate: u32, frames: usize, value: i16) -> Vec<u8> {
        let data_size = (frames * 2) as u32;
        let mut file = Vec::with_capacity(44 + frames * 2);
        file.extend_from_slice(b"RIFF");
        file.extend_from_slice(&(36 + data_size).to_le_bytes());
        file.extend_from_slice(b"WAVEfmt ");
        file.extend_from_slice(&16u32.to_le_bytes());
        file.extend_from_slice(&1u16.to_le_bytes());
        file.extend_from_slice(&1u16.to_le_bytes());
        file.extend_from_slice(&rate.to_le_bytes());
        file.extend_from_slice(&(rate * 2).to_le_bytes());
        file.extend_from_slice(&2u16.to_le_bytes());
        file.extend_from_slice(&16u16.to_le_bytes());
        file.extend_from_slice(b"data");
        file.extend_from_slice(&data_size.to_le_bytes());
        for _ in 0..frames {
            file.extend_from_slice(&value.to_le_bytes());
        }
        file
    }

    fn context() -> ConcreteBaseAudioContext {
        OfflineAudioContext::new(1, 128, 48_000.0).base().clone()
    }

    #[test]
    fn decodes_valid_wav_and_refuses_oversized_or_invalid_data() {
        let buffer = decoded(wav(24_000, 64, 8192), &context()).unwrap();
        assert_eq!(buffer.sample_rate(), 48_000.0);
        assert_eq!(buffer.length(), 128);
        assert_eq!(buffer.get_channel_data(0)[0], 0.25);

        let oversized = wav(1, 22_400, 0);
        let refused = decoded(oversized, &context()).unwrap_err();
        assert!(matches!(refused, AudioError::NotSupported(_)));

        let garbage = decoded(b"not audio".to_vec(), &context()).unwrap_err();
        assert!(matches!(garbage, AudioError::Encoding(_)));
    }
}
