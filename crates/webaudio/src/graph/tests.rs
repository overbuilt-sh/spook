use super::*;
use crate::buffer::Sound;
use crate::error::Kind;
use crate::nodes::biquad::Biquad;
use crate::nodes::delay::Delay;
use crate::nodes::feed::Feed;
use crate::nodes::oscillator::Oscillator;
use crate::nodes::player::Player;
use crate::nodes::script::Script;
use crate::nodes::shaper::Shaper;
use crate::nodes::worklet::{Passage, Performer, Reply, Worklet};
use crate::offline::{Offline, Pause};
use crate::param::Traits;
use crate::shared::Shared;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

const RATE: f32 = 8192.0;

fn graph(channels: usize) -> Graph {
    Graph::new(RATE, 128, channels, true).unwrap()
}

/// The first channel of some quanta.
fn rendered(graph: &mut Graph, quanta: usize) -> Vec<f32> {
    let mut samples = Vec::new();
    for _ in 0..quanta {
        graph.render();
        samples.extend_from_slice(graph.output().channel(0));
    }
    samples
}

fn constant(graph: &mut Graph, value: f32) -> Handle {
    let source = graph.add(Processor::Constant(Default::default()), &[value]).unwrap();
    graph.start(source.id(), 0.0).unwrap();
    source
}

fn player(graph: &mut Graph, samples: &[f32]) -> Handle {
    let mut player = Player::default();
    player.set_sound(Some(Arc::new(Sound { channels: vec![samples.into()], rate: RATE })));
    graph.add(Processor::Player(player), &[]).unwrap()
}

fn delay(graph: &mut Graph, frames: f32) -> Handle {
    let delay = Delay::new(1.0, f64::from(RATE), graph.quantum(), graph.ledger()).unwrap();
    graph.add(Processor::Delay(Box::new(delay), 1.0), &[frames / RATE]).unwrap()
}

#[test]
fn sources_add_up_and_stop_on_time() {
    let mut graph = graph(1);
    let (one, two) = (constant(&mut graph, 1.0), constant(&mut graph, 2.0));
    let gain = graph.add(Processor::Gain, &[0.5]).unwrap();
    for source in [&one, &two, &one] {
        graph.connect(source.id(), 0, gain.id(), 0).unwrap();
    }
    graph.connect(gain.id(), 0, DESTINATION, 0).unwrap();
    graph.stop(two.id(), 200.0 / f64::from(RATE)).unwrap();
    let samples = rendered(&mut graph, 3);
    assert!(samples[..200].iter().all(|sample| *sample == 1.5));
    assert!(samples[200..].iter().all(|sample| *sample == 0.5));
    assert_eq!((graph.take_ended(), graph.take_ended()), (vec![two.id()], vec![]));
}

#[test]
fn parameters_take_what_is_connected() {
    let mut graph = graph(1);
    let (source, control) = (constant(&mut graph, 2.0), constant(&mut graph, 3.0));
    let gain = graph.add(Processor::Gain, &[1.0]).unwrap();
    graph.connect(source.id(), 0, gain.id(), 0).unwrap();
    graph.connect_param(control.id(), 0, gain.id(), 0).unwrap();
    graph.connect(gain.id(), 0, DESTINATION, 0).unwrap();
    assert_eq!(rendered(&mut graph, 1), [8.0; 128]);
    graph.disconnect(control.id(), None, Target::Param(gain.id(), 0)).unwrap();
    assert_eq!(rendered(&mut graph, 1), [2.0; 128]);
}

#[test]
fn only_what_is_connected_can_be_disconnected() {
    let mut graph = graph(1);
    let source = constant(&mut graph, 1.0);
    let gain = graph.add(Processor::Gain, &[]).unwrap();
    let kind = |result: Result<()>| result.unwrap_err().kind;
    let to_gain = Target::Node(gain.id(), None);
    assert_eq!(kind(graph.disconnect(source.id(), None, to_gain)), Kind::InvalidAccess);
    graph.disconnect(source.id(), None, Target::Everything).unwrap();
    assert_eq!(kind(graph.disconnect(source.id(), Some(1), Target::Everything)), Kind::IndexSize);
    assert_eq!(kind(graph.connect(source.id(), 1, gain.id(), 0)), Kind::IndexSize);
    assert_eq!(kind(graph.connect(source.id(), 0, gain.id(), 1)), Kind::IndexSize);
    graph.connect_param(source.id(), 0, gain.id(), 0).unwrap();
    assert_eq!(kind(graph.disconnect(source.id(), None, to_gain)), Kind::InvalidAccess);
    graph.connect(source.id(), 0, gain.id(), 0).unwrap();
    graph.disconnect(source.id(), Some(0), Target::Node(gain.id(), Some(0))).unwrap();
}

#[test]
fn channels_are_split_and_merged() {
    let mut graph = graph(2);
    let (left, right) = (constant(&mut graph, 1.0), constant(&mut graph, 2.0));
    let merger = graph.add(Processor::Merger(2), &[]).unwrap();
    let splitter = graph.add(Processor::Splitter(3), &[]).unwrap();
    let back = graph.add(Processor::Merger(2), &[]).unwrap();
    graph.connect(left.id(), 0, merger.id(), 0).unwrap();
    graph.connect(right.id(), 0, merger.id(), 1).unwrap();
    graph.connect(merger.id(), 0, splitter.id(), 0).unwrap();
    graph.connect(splitter.id(), 0, back.id(), 1).unwrap();
    graph.connect(splitter.id(), 1, back.id(), 0).unwrap();
    graph.connect(back.id(), 0, DESTINATION, 0).unwrap();
    graph.render();
    let output = graph.output();
    assert_eq!((output.channel(0)[5], output.channel(1)[5]), (2.0, 1.0));
    assert_eq!(graph.set_channel_count(merger.id(), 2).unwrap_err().kind, Kind::InvalidState);
    assert_eq!(graph.set_channel_count(DESTINATION, 1).unwrap_err().kind, Kind::InvalidState);
}

#[test]
fn buffers_play_exactly() {
    let mut graph = graph(1);
    let samples: Vec<f32> = (1..=300).map(|sample| sample as f32).collect();
    let source = player(&mut graph, &samples);
    graph.connect(source.id(), 0, DESTINATION, 0).unwrap();
    let now = graph.time();
    let Processor::Player(player) = graph.processor_mut(source.id()) else { unreachable!() };
    player.start(10.0 / f64::from(RATE), 0.0, None, now).unwrap();
    let made = rendered(&mut graph, 3);
    assert_eq!((&made[..10], &made[10..310], &made[310..]), (&[0.0; 10][..], &samples[..], &[0.0; 74][..]));
    assert_eq!(graph.take_ended(), [source.id()]);
}

#[test]
fn buffers_repeat_and_change_speed() {
    let mut graph = graph(1);
    let source = player(&mut graph, &[0.0, 1.0, 2.0, 3.0, 4.0, 5.0]);
    graph.connect(source.id(), 0, DESTINATION, 0).unwrap();
    let Processor::Player(player) = graph.processor_mut(source.id()) else { unreachable!() };
    player.is_looping = true;
    (player.loop_start, player.loop_end) = (2.0 / f64::from(RATE), 4.0 / f64::from(RATE));
    player.start(0.0, 0.0, None, 0.0).unwrap();
    assert_eq!(rendered(&mut graph, 1)[..8], [0.0, 1.0, 2.0, 3.0, 2.0, 3.0, 2.0, 3.0]);
    graph.param_mut(source.id(), 0).set_value(0.5, 0.0).unwrap();
    // The place after an even number of samples is the start of the loop.
    assert_eq!(rendered(&mut graph, 1)[..5], [2.0, 2.5, 3.0, 2.5, 2.0]);
}

#[test]
fn delays_are_exact_and_can_feed_themselves() {
    let mut graph = graph(1);
    let source = player(&mut graph, &[1.0]);
    let Processor::Player(player) = graph.processor_mut(source.id()) else { unreachable!() };
    player.start(0.0, 0.0, None, 0.0).unwrap();
    let line = delay(&mut graph, 5.0);
    graph.connect(source.id(), 0, line.id(), 0).unwrap();
    graph.connect(line.id(), 0, DESTINATION, 0).unwrap();
    let made = rendered(&mut graph, 1);
    assert_eq!((made[5], made.iter().sum::<f32>()), (1.0, 1.0));

    let mut graph = self::graph(1);
    let source = self::player(&mut graph, &[1.0]);
    let Processor::Player(player) = graph.processor_mut(source.id()) else { unreachable!() };
    player.start(0.0, 0.0, None, 0.0).unwrap();
    let (line, half) = (delay(&mut graph, 5.0), graph.add(Processor::Gain, &[0.5]).unwrap());
    graph.connect(source.id(), 0, line.id(), 0).unwrap();
    graph.connect(line.id(), 0, half.id(), 0).unwrap();
    graph.connect(half.id(), 0, line.id(), 0).unwrap();
    graph.connect(line.id(), 0, DESTINATION, 0).unwrap();
    let made = rendered(&mut graph, 4);
    // In a cycle a delay takes at least a quantum.
    let heard: Vec<_> = made.iter().enumerate().filter(|(_, sample)| **sample != 0.0).collect();
    assert_eq!(heard, [(128, &1.0), (256, &0.5), (384, &0.25)]);
}

#[test]
fn cycles_without_a_delay_are_silent() {
    let mut graph = graph(1);
    let source = constant(&mut graph, 1.0);
    let (one, two) = (graph.add(Processor::Gain, &[]).unwrap(), graph.add(Processor::Gain, &[]).unwrap());
    for (from, to) in [(&source, &one), (&one, &two), (&two, &one)] {
        graph.connect(from.id(), 0, to.id(), 0).unwrap();
    }
    graph.connect(two.id(), 0, DESTINATION, 0).unwrap();
    graph.connect(source.id(), 0, DESTINATION, 0).unwrap();
    assert_eq!(rendered(&mut graph, 1), [1.0; 128]);
    graph.disconnect(two.id(), None, Target::Node(one.id(), None)).unwrap();
    assert_eq!(rendered(&mut graph, 1), [2.0; 128]);
}

#[test]
fn oscillators_are_sines() {
    let mut graph = graph(1);
    let source = graph.add(Processor::Oscillator(Oscillator::default()), &[RATE / 8.0]).unwrap();
    graph.connect(source.id(), 0, DESTINATION, 0).unwrap();
    graph.start(source.id(), 0.0).unwrap();
    for (index, sample) in rendered(&mut graph, 4).iter().enumerate() {
        let expected = (index as f64 * std::f64::consts::FRAC_PI_4).sin();
        assert!((f64::from(*sample) - expected).abs() < 1e-6, "{index}");
    }
}

#[test]
fn nodes_nobody_needs_are_removed() {
    let mut graph = graph(1);
    // A source plays on without its handle, and through nodes without theirs.
    let source = constant(&mut graph, 1.0);
    let gain = graph.add(Processor::Gain, &[]).unwrap();
    let unheard = graph.add(Processor::Gain, &[]).unwrap();
    graph.connect(source.id(), 0, gain.id(), 0).unwrap();
    graph.connect(source.id(), 0, unheard.id(), 0).unwrap();
    graph.connect(gain.id(), 0, DESTINATION, 0).unwrap();
    graph.stop(source.id(), 2.0).unwrap();
    drop((source, gain, unheard));
    graph.collect();
    assert_eq!((graph.len(), graph.links.len()), (2, 2));
    let made = rendered(&mut graph, 200);
    assert!(made[..16_384].iter().all(|sample| *sample == 1.0) && made[16_384] == 0.0);
    assert!(graph.is_empty() && graph.links.is_empty());
}

#[test]
fn tails_are_heard_before_their_node_goes() {
    let mut graph = graph(1);
    let source = constant(&mut graph, 1.0);
    let line = delay(&mut graph, 1024.0);
    graph.connect(source.id(), 0, line.id(), 0).unwrap();
    graph.connect(line.id(), 0, DESTINATION, 0).unwrap();
    graph.stop(source.id(), 128.0 / f64::from(RATE)).unwrap();
    graph.render();
    drop((source, line));
    graph.collect();
    assert_eq!(graph.len(), 1);
    assert_eq!(rendered(&mut graph, 8)[7 * 128], 1.0);
    rendered(&mut graph, 200);
    assert!(graph.is_empty() && !graph.is_busy());
}

/// Counts up, on so many channels.
struct Counter {
    channels: Arc<AtomicUsize>,
    next: f32,
    heard: Arc<Mutex<Option<Instant>>>,
}

impl Feed for Counter {
    fn is_on(&self) -> bool {
        self.channels.load(Ordering::Relaxed) > 0
    }

    fn fill(&mut self, left: &mut [f32], right: &mut [f32], heard: Instant) -> usize {
        *self.heard.lock().unwrap() = Some(heard);
        for (left, right) in left.iter_mut().zip(right) {
            (*left, *right) = (self.next, -self.next);
            self.next += 1.0;
        }
        self.channels.load(Ordering::Relaxed)
    }
}

#[test]
fn feeds_are_asked_once_for_each_quantum() {
    let mut graph = graph(2);
    let channels = Arc::new(AtomicUsize::new(0));
    let last = Arc::new(Mutex::new(None));
    let counter = Counter { channels: channels.clone(), next: 0.0, heard: last.clone() };
    let feed = graph.add(Processor::Feed(Box::new(counter)), &[]).unwrap();
    graph.connect(feed.id(), 0, DESTINATION, 0).unwrap();
    assert_eq!(rendered(&mut graph, 1), [0.0; 128]);
    assert!(!graph.is_busy() && !graph.is_due());

    channels.store(2, Ordering::Relaxed);
    assert!(graph.is_due());
    let heard = Instant::now();
    graph.set_heard(heard);
    assert_eq!(rendered(&mut graph, 1)[127], 127.0);
    assert_eq!(graph.output().channel(1)[127], -127.0);
    assert!(graph.is_busy() && *last.lock().unwrap() == Some(heard));

    // One channel is heard on both sides.
    channels.store(1, Ordering::Relaxed);
    assert_eq!(rendered(&mut graph, 1)[0], 128.0);
    assert_eq!(graph.output().channel(1)[0], 128.0);

    // It goes on where nobody listens, as the pictures of a film do.
    graph.disconnect(feed.id(), None, Target::Everything).unwrap();
    assert_eq!(rendered(&mut graph, 1), [0.0; 128]);
    graph.connect(feed.id(), 0, DESTINATION, 0).unwrap();
    assert_eq!(rendered(&mut graph, 1)[0], 384.0);
    channels.store(0, Ordering::Relaxed);
    assert_eq!(rendered(&mut graph, 1), [0.0; 128]);
    assert!(!graph.is_busy());
}

#[test]
fn quiet_graphs_are_not_busy() {
    let mut graph = graph(1);
    let filter = graph.add(Processor::Biquad(Biquad::default()), &[]).unwrap();
    let shaper = graph.add(Processor::Shaper(Shaper::default()), &[]).unwrap();
    graph.connect(filter.id(), 0, shaper.id(), 0).unwrap();
    graph.connect(shaper.id(), 0, DESTINATION, 0).unwrap();
    graph.render();
    assert!(!graph.is_busy() && graph.next_start().is_none());
    let source = graph.add(Processor::Constant(Default::default()), &[]).unwrap();
    graph.connect(source.id(), 0, filter.id(), 0).unwrap();
    graph.start(source.id(), 1.0).unwrap();
    graph.stop(source.id(), 1.5).unwrap();
    graph.render();
    assert!(!graph.is_busy() && graph.next_start() == Some(8192));
    graph.skip_to(8192);
    graph.render();
    assert!(graph.is_busy());
    rendered(&mut graph, 400);
    assert!(!graph.is_busy() && graph.next_start().is_none());
}

#[test]
fn graphs_have_limits() {
    assert!(Graph::new(RATE, 0, 1, true).is_err() && Graph::new(RATE, 49_153, 1, true).is_err());
    assert!(Graph::new(RATE, 128, 33, true).is_err() && Graph::new(1.0, 128, 1, true).is_err());
    let mut graph = Graph::new(RATE, 49_152, 1, true).unwrap();
    let nodes: Vec<Handle> = (0..).map_while(|_| graph.add(Processor::Gain, &[]).ok()).collect();
    assert_eq!(nodes.len() + 2, graph.most_nodes());
    // What is not used any more makes room.
    drop(nodes);
    assert!(graph.add(Processor::Gain, &[]).is_ok());
}

#[test]
fn offline_rendering_pauses_and_ends() {
    let mut graph = graph(2);
    let source = constant(&mut graph, 0.5);
    graph.connect(source.id(), 0, DESTINATION, 0).unwrap();
    let shared = Shared::new(graph);
    let mut offline = Offline::new(2, 300).unwrap();
    let long = Duration::from_secs(60);
    assert_eq!(offline.render(&shared, Some(128), long), Pause::Stop);
    assert_eq!(shared.lock().frame(), 128);
    assert_eq!(offline.render(&shared, None, Duration::ZERO), Pause::Break);
    assert_eq!(offline.render(&shared, None, long), Pause::Finished);
    assert_eq!(shared.lock().frame(), 384);
    assert_eq!(offline.into_samples(), [vec![0.5; 300], vec![0.5; 300]]);
}

#[test]
fn scripts_answer_one_buffer_later() {
    let mut graph = graph(1);
    let source = constant(&mut graph, 1.0);
    let script = Script::new(256, 1, 1).unwrap();
    let script = graph.add(Processor::Script(Box::new(script)), &[]).unwrap();
    graph.connect(source.id(), 0, script.id(), 0).unwrap();
    graph.connect(script.id(), 0, DESTINATION, 0).unwrap();
    assert_eq!(rendered(&mut graph, 2), [0.0; 256]);
    let requests = graph.take_requests();
    assert_eq!((requests.len(), requests[0].0), (1, script.id()));
    assert_eq!((&requests[0].1.input, requests[0].1.time), (&vec![vec![1.0; 256]], 512.0 / f64::from(RATE)));
    graph.answer(script.id(), vec![vec![0.25; 256]]);
    assert_eq!(rendered(&mut graph, 2), [0.25; 256]);
    assert!(graph.is_busy());
}

/// Answers at once.
struct Quick<F>(F);

impl<F: FnMut(&mut Passage) + Send> Performer for Quick<F> {
    fn perform(&mut self, mut passage: Passage, reply: Reply) {
        self.0(&mut passage);
        reply.send(passage);
    }
}

/// Leaves everything to the test.
struct Slow(std::sync::mpsc::Sender<(Passage, Reply)>);

impl Performer for Slow {
    fn perform(&mut self, passage: Passage, reply: Reply) {
        _ = self.0.send((passage, reply));
    }
}

fn worklet(graph: &mut Graph, performer: impl Performer + 'static) -> Handle {
    let worklet = Worklet::new(performer, 1, 1, None, vec![Traits::any(2.0)]).unwrap();
    graph.add(Processor::Worklet(Box::new(worklet)), &[]).unwrap()
}

#[test]
fn worklets_get_what_plays_into_them() {
    let mut graph = graph(1);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let all = seen.clone();
    let node = worklet(
        &mut graph,
        Quick(move |passage: &mut Passage| {
            let input = &passage.inputs[0];
            let first = input.samples.first().copied();
            all.lock().unwrap().push((passage.frame, input.channels, first, passage.params[0].clone()));
            passage.outputs[0].samples.fill(first.unwrap_or(0.0) * passage.params[0][0]);
        }),
    );
    graph.connect(node.id(), 0, DESTINATION, 0).unwrap();
    // It is called at first, but then only while something plays.
    assert_eq!(rendered(&mut graph, 2), [0.0; 256]);
    assert_eq!(*seen.lock().unwrap(), [(0, 0, None, vec![2.0])]);
    let source = constant(&mut graph, 0.25);
    graph.connect(source.id(), 0, node.id(), 0).unwrap();
    assert_eq!(rendered(&mut graph, 1), [0.5; 128]);
    assert_eq!(seen.lock().unwrap()[1], (256, 1, Some(0.25), vec![2.0]));
}

#[test]
fn worklets_that_fail_are_silent() {
    struct Broken(Arc<AtomicUsize>);
    impl Performer for Broken {
        fn perform(&mut self, _: Passage, _: Reply) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }
    let mut graph = graph(1);
    let count = Arc::new(AtomicUsize::new(0));
    let node = worklet(&mut graph, Broken(count.clone()));
    let source = constant(&mut graph, 1.0);
    graph.connect(source.id(), 0, node.id(), 0).unwrap();
    graph.connect(node.id(), 0, DESTINATION, 0).unwrap();
    assert_eq!(rendered(&mut graph, 3), [0.0; 384]);
    assert_eq!(count.load(Ordering::Relaxed), 1);
}

#[test]
fn the_graph_can_change_while_a_script_works() {
    let mut graph = graph(1);
    let (sender, calls) = std::sync::mpsc::channel();
    let node = worklet(&mut graph, Slow(sender));
    graph.connect(node.id(), 0, DESTINATION, 0).unwrap();
    let shared = Shared::new(graph);
    let mut offline = Offline::new(1, 128).unwrap();
    assert_eq!(offline.render(&shared, None, Duration::ZERO), Pause::Script);
    // Nobody holds the graph, and the quantum is not over.
    let gain = shared.lock().add(Processor::Gain, &[]).unwrap();
    shared.lock().connect(node.id(), 0, gain.id(), 0).unwrap();
    assert_eq!(shared.lock().frame(), 0);
    let is_told = Arc::new(AtomicUsize::new(0));
    let told = is_told.clone();
    offline.when_ready(move || _ = told.fetch_add(1, Ordering::Relaxed));
    assert_eq!(is_told.load(Ordering::Relaxed), 0);
    let (mut passage, reply) = calls.try_recv().unwrap();
    passage.outputs[0].samples.fill(0.5);
    reply.send(passage);
    assert_eq!(is_told.load(Ordering::Relaxed), 1);
    assert_eq!(offline.render(&shared, None, Duration::ZERO), Pause::Finished);
    assert_eq!(offline.into_samples(), [vec![0.5; 128]]);
}

#[test]
fn time_stands_still_after_the_end() {
    let mut graph = graph(1);
    let (sender, calls) = std::sync::mpsc::channel();
    let node = worklet(&mut graph, Slow(sender));
    graph.connect(node.id(), 0, DESTINATION, 0).unwrap();
    let shared = Shared::new(graph);
    let mut offline = Offline::new(1, 256).unwrap();
    assert_eq!(offline.render(&shared, None, Duration::ZERO), Pause::Script);
    shared.end();
    // The script is stopped, which the thread sees while it still has time.
    let (passage, reply) = calls.try_recv().unwrap();
    reply.send(passage);
    assert_eq!(offline.render(&shared, None, Duration::from_secs(10)), Pause::Break);
    assert_eq!(shared.lock().frame(), 0);
    assert!(calls.try_recv().is_err());
}

#[test]
fn worklets_stay_while_they_want_to() {
    let mut graph = graph(1);
    let goes_on = Arc::new(AtomicUsize::new(1));
    let wish = goes_on.clone();
    let node = worklet(
        &mut graph,
        Quick(move |passage: &mut Passage| passage.is_source = wish.load(Ordering::Relaxed) == 1),
    );
    rendered(&mut graph, 1);
    drop(node);
    graph.collect();
    assert_eq!(graph.len(), 1);
    assert!(graph.is_busy());
    goes_on.store(0, Ordering::Relaxed);
    rendered(&mut graph, 1);
    graph.collect();
    assert!(graph.is_empty() && !graph.is_due());
}
