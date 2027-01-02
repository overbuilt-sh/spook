//! Sound of microphones and calls in a graph, and of a graph in calls:
//! <https://webaudio.github.io/web-audio-api/#MediaStreamAudioSourceNode>,
//! <https://webaudio.github.io/web-audio-api/#MediaStreamAudioDestinationNode>

use super::Context;
use super::nodes::{Layout, Node, Origin, construct, finish};
use crate::capture::{Stream, Track, stream, track};
use crate::webidl::Member::Get;
use crate::webidl::{Cx, Interface, interface};
use spook_js::{JsResult, Tracer, Value};
use spook_media::{Feeder, Live, LiveSource, Moment, RATE, Resampler, Taker};
use spook_webaudio::{Drain, Feed, Handle, Processor};
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Instant;

/// How much waits before it is used, as it does not come evenly, and how much may
/// wait at most, both in moments of a track.
const START: usize = RATE as usize / 50;
const MOST: usize = RATE as usize / 5;

fn is_live(source: &Weak<LiveSource>, has_ended: &AtomicBool) -> bool {
    !has_ended.load(Ordering::Relaxed) && source.upgrade().is_some_and(|source| !source.has_ended())
}

/// A node that goes on as long as its track, even without the object that scripts
/// have for it.
pub struct Tie {
    source: Weak<LiveSource>,
    has_ended: Arc<AtomicBool>,
    /// The track that is heard.
    track: Value,
    _node: Rc<Handle>,
}

impl Tie {
    fn is_live(&self) -> bool {
        is_live(&self.source, &self.has_ended)
    }

    pub fn trace(&self, tracer: &mut Tracer) {
        if self.is_live() {
            tracer.value(self.track);
        }
    }
}

fn tie(context: &Context, source: &Arc<LiveSource>, has_ended: Arc<AtomicBool>, track: Value, node: &Node) {
    let mut ties = context.ties.borrow_mut();
    ties.retain(Tie::is_live);
    ties.push(Tie { source: Arc::downgrade(source), has_ended, track, _node: node.handle.clone() });
}

type Queue = Arc<Mutex<VecDeque<Moment>>>;

fn lock(queue: &Queue) -> MutexGuard<'_, VecDeque<Moment>> {
    queue.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What a track gives, until a graph takes it.
struct Ear {
    source: Weak<LiveSource>,
    is_enabled: Arc<AtomicBool>,
    has_ended: Arc<AtomicBool>,
    _taker: Taker,
    queue: Queue,
    /// Whether enough waited once.
    is_going: bool,
    /// How many moments of a track one of the graph takes.
    step: f64,
    resampler: Resampler,
    taken: Vec<Moment>,
    made: Vec<Moment>,
    waiting: VecDeque<Moment>,
}

impl Ear {
    fn new(
        source: &Arc<LiveSource>,
        is_enabled: Arc<AtomicBool>,
        has_ended: Arc<AtomicBool>,
        rate: f64,
    ) -> Self {
        let queue = Queue::default();
        let filled = queue.clone();
        let taker = source.take(move |live| {
            if let Live::Sound(sound) = live {
                let mut queue = lock(&filled);
                queue.extend(sound.iter());
                // Nobody takes it, or too slowly.
                if queue.len() > MOST {
                    let late = queue.len() - START.max(sound.len());
                    queue.drain(..late);
                }
            }
        });
        let step = f64::from(RATE) / rate;
        Self {
            source: Arc::downgrade(source),
            is_enabled,
            has_ended,
            _taker: taker,
            queue,
            is_going: false,
            step,
            resampler: Resampler::new(step),
            taken: Vec::new(),
            made: Vec::new(),
            waiting: VecDeque::new(),
        }
    }
}

impl Feed for Ear {
    fn is_on(&self) -> bool {
        is_live(&self.source, &self.has_ended)
    }

    fn fill(&mut self, left: &mut [f32], right: &mut [f32], _: Instant) -> usize {
        while self.waiting.len() < left.len() {
            let count = ((left.len() - self.waiting.len()) as f64 * self.step).ceil().max(1.0) as usize;
            self.taken.clear();
            {
                let mut queue = lock(&self.queue);
                self.is_going = queue.len() >= if self.is_going { count } else { START.max(count) };
                if self.is_going {
                    self.taken.extend(queue.drain(..count));
                }
            }
            self.taken.resize(count, [0.0; 2]);
            self.made.clear();
            self.resampler.push(&self.taken, &mut self.made);
            self.waiting.extend(&self.made);
        }
        let is_enabled = self.is_enabled.load(Ordering::Relaxed);
        let mut is_mono = true;
        let count = left.len();
        let sides = left.iter_mut().zip(right.iter_mut());
        for ((left, right), moment) in sides.zip(self.waiting.drain(..count)) {
            [*left, *right] = if is_enabled { moment } else { [0.0; 2] };
            is_mono &= *left == *right;
        }
        if is_mono { 1 } else { 2 }
    }
}

/// Gives a track what a graph makes.
struct Mouth {
    feeder: Feeder,
    resampler: Resampler,
    taken: Vec<Moment>,
    made: Vec<Moment>,
}

impl Drain for Mouth {
    fn take(&mut self, left: &[f32], right: &[f32]) {
        self.taken.clear();
        self.taken.extend(left.iter().zip(right).map(|(left, right)| [*left, *right]));
        self.resampler.push(&self.taken, &mut self.made);
        // As much at once as a microphone gives.
        if self.made.len() >= RATE as usize / 100 {
            self.feeder.give(&Live::Sound(self.made.as_slice().into()));
            self.made.clear();
        }
    }
}

/// Hears one track, which scripts can choose, or the first of a stream.
fn hear(cx: &mut Cx, context: &Rc<Context>, origin: Origin, name: &str, track: Value) -> JsResult {
    let Some(state) = cx.state_of::<Track>(track) else { return cx.type_error("There is no such track") };
    // One that has ended stays silent.
    let source = state.source().unwrap_or_else(|| {
        let source = LiveSource::new();
        source.feeder().give(&Live::End);
        source
    });
    let ear = Ear::new(&source, state.is_enabled.clone(), state.has_ended.clone(), f64::from(context.rate));
    let processor = Processor::Feed(Box::new(ear));
    let object = finish(cx, context, origin, name, processor, &[], Layout::default())?;
    if let Some(node) = cx.state_of::<Node>(object) {
        tie(context, &source, state.has_ended.clone(), track, &node);
        context.wake();
    }
    Ok(object)
}

/// <https://webaudio.github.io/web-audio-api/#dom-audiocontext-createmediastreamsource>
pub fn stream_source(cx: &mut Cx, context: &Rc<Context>, origin: Origin) -> JsResult {
    let stream = match origin {
        Origin::New(options) => cx.member(options, "mediaStream")?.unwrap_or_default(),
        Origin::Method => cx.arg(0),
    };
    let Some(state) = cx.state_of::<Stream>(stream) else {
        return cx.type_error("The argument is not a MediaStream");
    };
    if context.live().is_none() {
        return cx.type_error("The context is not an AudioContext");
    }
    let mut tracks = state.tracks(cx);
    tracks.retain(|(_, track)| !track.is_video);
    let Some((track, _)) = tracks.into_iter().min_by(|a, b| a.1.id().cmp(b.1.id())) else {
        return cx.throw("InvalidStateError", "The stream has no sound");
    };
    let object = hear(cx, context, origin, "MediaStreamAudioSourceNode", track.into())?;
    cx.set_cached_in(object, "mediaStream", stream);
    Ok(object)
}

/// <https://webaudio.github.io/web-audio-api/#dom-audiocontext-createmediastreamdestination>
pub fn stream_destination(cx: &mut Cx, context: &Rc<Context>, origin: Origin) -> JsResult {
    if context.live().is_none() {
        return cx.type_error("The context is not an AudioContext");
    }
    let layout = Layout::read(cx, origin)?;
    let source = LiveSource::new();
    let mouth = Mouth {
        feeder: source.feeder(),
        resampler: Resampler::new(f64::from(context.rate) / f64::from(RATE)),
        taken: Vec::new(),
        made: Vec::new(),
    };
    let processor = Processor::Drain(Box::new(mouth));
    let name = "MediaStreamAudioDestinationNode";
    let object = finish(cx, context, origin, name, processor, &[], layout)?;
    cx.hold(&[object]);
    let track = track::make(cx, false, source.clone(), None, Default::default())?;
    let Value::Object(id) = track else { return Ok(object) };
    cx.hold(&[track]);
    let stream = stream::make(cx, vec![id])?;
    cx.set_cached_in(object, "stream", stream);
    if let Some(node) = cx.state_of::<Node>(object) {
        // Nothing of the page is kept by this, only the node by the track.
        tie(context, &source, Arc::default(), Value::Null, &node);
    }
    Ok(object)
}

pub const STREAM_SOURCE: Interface = interface("MediaStreamAudioSourceNode")
    .extends("AudioNode")
    .constructor(2, |cx| construct(cx, stream_source))
    .members(&[Get("mediaStream", |cx| cx.cached("mediaStream", |_| Ok(Value::Null)))]);

pub const STREAM_DESTINATION: Interface = interface("MediaStreamAudioDestinationNode")
    .extends("AudioNode")
    .constructor(1, |cx| construct(cx, stream_destination))
    .members(&[Get("stream", |cx| cx.cached("stream", |_| Ok(Value::Null)))]);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sound_of_a_track_goes_through_a_graph() {
        for rate in [48_000.0, 44_100.0, 16_000.0] {
            let source = LiveSource::new();
            let is_enabled = Arc::new(AtomicBool::new(true));
            let has_ended = Arc::<AtomicBool>::default();
            let mut ear = Ear::new(&source, is_enabled.clone(), has_ended.clone(), rate);
            let feeder = source.feeder();
            let (mut left, mut right) = ([1.0; 128], [1.0; 128]);
            // Nothing yet, and then too little to begin.
            assert_eq!((ear.fill(&mut left, &mut right, Instant::now()), left[127]), (1, 0.0));
            feeder.give(&Live::Sound(vec![[0.5, 0.25]; 480].into()));
            ear.fill(&mut left, &mut right, Instant::now());
            assert_eq!(left[127], 0.0);
            let mut heard = 0;
            for _ in 0..100 {
                feeder.give(&Live::Sound(vec![[0.5, 0.25]; 480].into()));
                for _ in 0..(rate / 12_800.0) as usize {
                    ear.fill(&mut left, &mut right, Instant::now());
                    heard += usize::from((left[64] - 0.5).abs() < 0.01 && (right[64] - 0.25).abs() < 0.01);
                }
            }
            assert!(heard > (rate / 12_800.0) as usize * 90, "{heard} at {rate}");
            // What nobody takes does not pile up.
            for _ in 0..100 {
                feeder.give(&Live::Sound(vec![[0.5, 0.25]; 480].into()));
            }
            assert!(lock(&ear.queue).len() <= MOST);
            is_enabled.store(false, Ordering::Relaxed);
            ear.fill(&mut left, &mut right, Instant::now());
            assert_eq!((left, right), ([0.0; 128], [0.0; 128]));
            // Copies of the track may go on.
            assert!(ear.is_on());
            has_ended.store(true, Ordering::Relaxed);
            assert!(!ear.is_on() && feeder.is_wanted());
            has_ended.store(false, Ordering::Relaxed);
            feeder.give(&Live::End);
            assert!(!ear.is_on());
        }
    }
}
