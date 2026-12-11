//! Concrete type aliases for each Web Audio node resource mapped in `bindgen!`.

use waos_cap_audio::web_audio_api::node;

use crate::{Node, Source};

pub type AudioDestinationNode = Node<node::AudioDestinationNode>;
pub type GainNode = Node<node::GainNode>;
pub type OscillatorNode = Source<node::OscillatorNode>;
pub type AudioBufferSourceNode = Source<node::AudioBufferSourceNode>;
pub type ConstantSourceNode = Source<node::ConstantSourceNode>;
pub type DelayNode = Node<node::DelayNode>;
pub type BiquadFilterNode = Node<node::BiquadFilterNode>;
pub type IirFilterNode = Node<node::IIRFilterNode>;
pub type DynamicsCompressorNode = Node<node::DynamicsCompressorNode>;
pub type ConvolverNode = Node<node::ConvolverNode>;
pub type WaveShaperNode = Node<node::WaveShaperNode>;
pub type StereoPannerNode = Node<node::StereoPannerNode>;
pub type PannerNode = Node<node::PannerNode>;
pub type AnalyserNode = Node<node::AnalyserNode>;
pub type ChannelSplitterNode = Node<node::ChannelSplitterNode>;
pub type ChannelMergerNode = Node<node::ChannelMergerNode>;
