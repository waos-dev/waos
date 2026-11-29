# Media

- **Media goes through the system's own players and codecs:** playing, cameras, reading media, and decoding and encoding images, so formats and hardware decoding work as in the system's own apps. ([media_players](/crates/waos-engine/src/media_players/mod.rs))
- **The system can draw a video or a camera's picture under the app's drawing,** on a composition layer the app places, with no copy through the app, as a native video view does. ([media_players](/crates/waos-engine/src/media_players/mod.rs))
- **Or the app draws the frames itself:** a frame reader hands over the system's decoded frames, which the app uses as textures with no copy. ([video_frames](/crates/waos-engine/src/video_frames/mod.rs), [gpu_interop](/crates/waos-engine/src/gpu_interop/mod.rs))
- **An app that reads video itself has the system decode it:** it hands over the encoded pictures and gets back the decoder's own frames, hardware decoding included, with no copy and nothing converted. It asks for the decoders of its GPU device's GPU (`wasdk:gpu`), so the frames are in the memory it draws from. *Today:* H.264 on macOS, through Waft's VideoToolbox decoders; elsewhere an app is told the system has none. ([video_decoders](/crates/waos-engine/src/video_decoders/mod.rs), [the app's](/apps/waos/src/state/video_decoders.rs))
- **A source passes the app's own rules:** a link must be reachable on the app's network, a path inside its files. A refused source fails, saying why, and the system's player never sees it. ([media_players](/crates/waos-engine/src/media_players/mod.rs))
- **A camera opens once the user allows it;** "Simulated" gives the app a test pattern instead. ([cameras](/crates/waos-engine/src/cameras/mod.rs))
- **Sound is Web Audio's graph,** every node but AudioWorklet, played on the system's audio. ([audio](/crates/waos-engine/src/audio/mod.rs))
- **Subtitles look as the user set captions on the system.** The app draws them, with the user's caption settings. ([caption_settings](/crates/waos-engine/src/caption_settings/mod.rs))
- **An app's drawing never waits on the screen.** ([hardware_buffers](/crates/waos-engine/src/hardware_buffers/mod.rs))
  - *Why:* the system's compositor keeps each frame's buffer a while after showing it and never says when it's done, so WaOS hands the app a fresh buffer instead of making it wait, as Flutter and Firefox do.
