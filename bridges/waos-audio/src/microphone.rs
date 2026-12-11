//! `microphone-node`: closes its media stream tracks on drop.

use waos_cap_audio::web_audio_api::media_streams::MediaStream;
use waos_cap_audio::web_audio_api::node::MediaStreamAudioSourceNode;

use crate::nodes::{AnyNode, Node};

pub struct Microphone {
    node: Node<MediaStreamAudioSourceNode>,
    stream: MediaStream,
}

impl Microphone {
    pub(crate) fn new(source: MediaStreamAudioSourceNode, stream: MediaStream) -> Self {
        Self {
            node: Node::new(source),
            stream,
        }
    }

    pub(crate) fn any(&self) -> AnyNode {
        self.node.any()
    }
}

impl Drop for Microphone {
    fn drop(&mut self) {
        for track in self.stream.get_tracks() {
            track.close();
        }
    }
}
