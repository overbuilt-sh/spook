//! Web Audio: sound made of nodes joined into a graph, rendered in quanta
//! without scripts, documents or sound cards:
//! <https://webaudio.github.io/web-audio-api/>
//!
//! A [`Graph`] holds the nodes, their parameters and what is connected to
//! what. [`Offline`] renders a graph as fast as it can into an [`AudioBuffer`],
//! stopping at the times scripts ask to change it. What scripts see is put
//! together in `spook-bindings`, which only forwards here.

pub mod block;
pub mod buffer;
pub mod error;
pub mod graph;
pub mod offline;
pub mod param;

pub use block::{AudioBlock, ChannelCountMode, ChannelInterpretation, QUANTUM};
pub use buffer::{AudioBuffer, MAX_BUFFER_BYTES, MAX_CHANNELS, MAX_SAMPLE_RATE, MIN_SAMPLE_RATE};
pub use error::{Fault, Kind, Result};
pub use graph::{DEFAULT_SAMPLE_RATE, Graph, NodeId, OscillatorType, ParamIndex};
pub use offline::{Offline, Step};
pub use param::{AutomationRate, Param};
