//! Audio graphs as the Web Audio API describes them:
//! <https://webaudio.github.io/web-audio-api/>
//!
//! A [`Graph`] holds nodes and makes sound one render quantum at a time. It
//! knows nothing about scripts, which hold its nodes by [`Handle`]s, or sound
//! cards.

mod block;
mod buffer;
mod error;
mod fft;
mod graph;
mod ledger;
mod nodes;
mod offline;
mod param;
mod shared;

pub use block::{Block, CountMode, Interpretation};
pub use buffer::{MOST_CHANNELS, MOST_SAMPLES, RATES, Sound, check_buffer};
pub use error::{Fault, Kind, Result};
pub use graph::{Graph, Handle, NodeId, Target};
pub use ledger::Ledger;
pub use nodes::Processor;
pub use nodes::analyser::Analyser;
pub use nodes::biquad::{Biquad, Kind as FilterKind};
pub use nodes::compressor::Compressor;
pub use nodes::convolver::{Convolver, check as check_response};
pub use nodes::delay::Delay;
pub use nodes::feed::{Drain, Feed};
pub use nodes::iir::Iir;
pub use nodes::oscillator::{Oscillator, Shape, Wave};
pub use nodes::panner::{Distance, Model, Panner, Settings as PannerSettings};
pub use nodes::player::Player;
pub use nodes::schedule::Schedule;
pub use nodes::script::{Request, Samples, Script};
pub use nodes::shaper::{Oversample, Shaper};
pub use nodes::worklet::{Lane, Passage, Pending, Performer, Reply, Worklet};
pub use offline::{Offline, Pause};
pub use param::{Param, Rate, Traits};
pub use shared::{Guard, Shared};
