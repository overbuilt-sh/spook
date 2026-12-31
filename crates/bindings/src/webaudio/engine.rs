//! Renders the graph of a context a little ahead of the sound card. A thread of
//! its own does that, as the one of the sound card must never wait. Without a
//! sound card, the clock on the wall says how much was heard.
//!
//! While nothing plays, the thread sleeps and the sound card is not used. The
//! time of the context goes on: whoever asks for it moves the graph there.
//!
//! Whoever needs both locks takes the graph before the state.

use crate::post::Rest;
use spook_media::{Moment, RATE, Resampler, Source};
use spook_webaudio::{Graph, Guard, Shared};
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// How long the sound card may be silent before the clock on the wall counts.
const PATIENCE: Duration = Duration::from_millis(200);
/// How long before a source starts the thread wakes up, in seconds.
const LEAD: f64 = 0.5;
/// How long nothing plays before the thread sleeps, in seconds. Sources that
/// start before that keep it awake.
const REST: f64 = 1.0;
/// The longest that a thread sleeps at once if there is a start to wait for.
const LONGEST: f64 = 86_400.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Goal {
    Suspended,
    Running,
    Closed,
}

/// The time of the context at some moment while nothing plays.
#[derive(Clone, Copy)]
struct Idle {
    since: Instant,
    frame: u64,
}

impl Idle {
    fn frame_at(self, now: Instant, rate: f64) -> u64 {
        let passed = now.saturating_duration_since(self.since).as_secs_f64();
        self.frame.saturating_add((passed * rate) as u64)
    }
}

struct Inside {
    goal: Goal,
    idle: Option<Idle>,
    /// The first frame at which a source starts, while this is idle.
    next: Option<u64>,
    /// Whether the graph has changed since the thread last looked.
    is_kicked: bool,
    has_thread: bool,
    /// Whether the page knows that there is news.
    is_told: bool,
    /// Whether the page waits for this to find out if anything plays.
    is_awaited: bool,

    /// What is to be heard next.
    ring: VecDeque<Moment>,
    /// The time of the context at the end of that.
    end: f64,
    /// How many moments it should have.
    ahead: usize,
    is_filling: bool,

    has_card: bool,
    /// When the sound card last asked for something, or could have.
    asked: Instant,
    /// Since when the clock on the wall counts, and how many moments it had.
    clock: Option<(Instant, u64)>,
    /// A time of the context, and when it is heard.
    heard: Option<(f64, Instant)>,
    latency: Duration,
}

fn seconds(moments: usize) -> f64 {
    moments as f64 / f64::from(RATE)
}

impl Inside {
    /// Whether no sound card takes the sound.
    fn is_alone(&self, now: Instant) -> bool {
        !self.has_card || now.saturating_duration_since(self.asked) >= PATIENCE
    }

    /// Lets go of what would have been heard by now.
    fn pass(&mut self, now: Instant) {
        let (start, gone) = *self.clock.get_or_insert((now, 0));
        let passed = now.saturating_duration_since(start).as_secs_f64();
        let due = (passed * f64::from(RATE)) as u64;
        let count = (due.saturating_sub(gone) as usize).min(self.ring.len());
        self.ring.drain(..count);
        self.clock = Some((start, due));
        self.latency = Duration::ZERO;
        self.heard = Some((self.first(), now));
    }

    /// The time of the context at the start of the ring.
    fn first(&self) -> f64 {
        (self.end - seconds(self.ring.len())).max(0.0)
    }

    /// The time that is heard now, given that of the context.
    fn output(&self, now: Instant, time: f64, latency: f64) -> Option<(f64, Instant)> {
        if self.goal != Goal::Running {
            return self.heard;
        }
        if self.idle.is_some() {
            return Some(((time - latency).max(0.0), now));
        }
        let (heard, at) = self.heard?;
        let since = now.saturating_duration_since(at).as_secs_f64();
        let until = at.saturating_duration_since(now).as_secs_f64();
        Some(((heard + since - until).clamp(0.0, time), now))
    }
}

/// What the thread needs for itself.
struct Tape {
    resampler: Resampler,
    sound: Vec<Moment>,
    made: Vec<Moment>,
    /// For how many frames nothing has played.
    quiet: u64,
}

pub struct Engine {
    shared: Arc<Shared>,
    rate: f64,
    quantum: usize,
    /// How far ahead this renders at least, in seconds.
    latency: f64,
    state: Mutex<Inside>,
    changed: Condvar,
    /// Has the page look at this soon, from any thread.
    tell: Box<dyn Fn() + Send + Sync>,
}

impl Engine {
    pub fn new(shared: Arc<Shared>, latency: f64, tell: impl Fn() + Send + Sync + 'static) -> Arc<Self> {
        let (rate, quantum) = {
            let graph = shared.lock();
            (f64::from(graph.rate()), graph.quantum())
        };
        let latency = latency.max(2.0 * quantum as f64 / rate);
        let now = Instant::now();
        let state = Inside {
            goal: Goal::Suspended,
            idle: Some(Idle { since: now, frame: 0 }),
            next: None,
            is_kicked: false,
            has_thread: false,
            is_told: false,
            is_awaited: false,
            ring: VecDeque::new(),
            end: 0.0,
            ahead: (latency * f64::from(RATE)).ceil() as usize,
            is_filling: true,
            has_card: false,
            asked: now,
            clock: None,
            heard: None,
            latency: Duration::ZERO,
        };
        let (state, changed) = (Mutex::new(state), Condvar::new());
        Arc::new(Self { shared, rate, quantum, latency, state, changed, tell: Box::new(tell) })
    }

    fn lock(&self) -> MutexGuard<'_, Inside> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// How far ahead this renders, in seconds.
    pub fn base_latency(&self) -> f64 {
        self.latency
    }

    /// How long the sound card takes, in seconds.
    pub fn output_latency(&self) -> f64 {
        let latency = self.lock().latency;
        (latency.as_secs_f64() * 1000.0).round() / 1000.0
    }

    /// The time of the context that is heard at a moment close to now. Nothing if
    /// it never ran.
    pub fn output(&self) -> Option<(f64, Instant)> {
        let mut graph = self.shared.lock();
        self.catch_up(&mut graph);
        let time = graph.time();
        self.lock().output(Instant::now(), time, self.latency)
    }

    /// Whether nothing plays, so that the time goes on by itself.
    pub fn is_idle(&self) -> bool {
        let state = self.lock();
        state.goal == Goal::Running && state.idle.is_some()
    }

    pub fn is_running(&self) -> bool {
        self.lock().goal == Goal::Running
    }

    /// Whether the sound card has to ask for sound.
    pub fn wants_card(&self) -> bool {
        let state = self.lock();
        state.goal == Goal::Running && state.idle.is_none()
    }

    /// Whether something plays or will, or may do so after a change.
    pub fn has_plans(&self) -> bool {
        let state = self.lock();
        state.idle.is_none() || state.next.is_some() || state.is_kicked
    }

    /// Whether scripts may hear something of this without doing anything more. The
    /// page is told if that turns out to be wrong.
    pub fn rest(&self) -> Rest {
        let mut state = self.lock();
        let now = Instant::now();
        match (state.goal, state.idle) {
            (Goal::Suspended | Goal::Closed, _) => Rest::Forever,
            (Goal::Running, None) => Rest::Until(now + Duration::from_secs(1)),
            (Goal::Running, Some(_)) if state.is_kicked => {
                state.is_awaited = true;
                Rest::Until(now)
            }
            (Goal::Running, Some(idle)) => state.next.map_or(Rest::Forever, |next| {
                let frames = next.saturating_sub(idle.frame_at(now, self.rate));
                Rest::Until(now + Duration::from_secs_f64((frames as f64 / self.rate).min(LONGEST)))
            }),
        }
    }

    /// Brings the graph to the time that it is, if nothing plays.
    pub fn catch_up(&self, graph: &mut Graph) {
        let state = self.lock();
        if state.goal == Goal::Running
            && let Some(idle) = state.idle
        {
            self.skip(graph, idle, Instant::now());
        }
    }

    /// The first frame that is still to come.
    pub fn frame(&self) -> u64 {
        let mut graph = self.shared.lock();
        self.catch_up(&mut graph);
        graph.frame()
    }

    fn skip(&self, graph: &mut Graph, idle: Idle, now: Instant) {
        let frame = idle.frame_at(now, self.rate);
        // This looks at all nodes, so it is only done if it changes anything.
        if frame >= graph.frame().saturating_add(self.quantum as u64) {
            graph.skip_to(frame);
        }
    }

    /// The page looks at the news now.
    pub fn heed(&self) {
        self.lock().is_told = false;
    }

    /// Whether a sound card takes the sound from now on.
    pub fn set_card(&self, has_card: bool) {
        let mut state = self.lock();
        state.has_card = has_card;
        state.asked = Instant::now();
        drop(state);
        self.changed.notify_all();
    }

    /// Says that something in the graph may play now that did not before.
    pub fn kick(self: &Arc<Self>) {
        let mut state = self.lock();
        state.is_kicked = true;
        self.start_thread(&mut state);
        drop(state);
        self.changed.notify_all();
    }

    pub fn set_goal(self: &Arc<Self>, goal: Goal) {
        // This waits for the quantum that is being rendered, so that nothing
        // changes any more once this is suspended.
        let mut graph = self.shared.lock();
        self.catch_up(&mut graph);
        let mut state = self.lock();
        if state.goal == goal || state.goal == Goal::Closed {
            return;
        }
        let now = Instant::now();
        if goal == Goal::Running {
            state.idle = state.idle.map(|_| Idle { since: now, frame: graph.frame() });
            state.heard = state.heard.map(|(time, _)| (time, now));
            state.clock = None;
            state.asked = now;
        } else {
            state.heard = state.output(now, graph.time(), self.latency);
        }
        state.goal = goal;
        if state.is_kicked || state.idle.is_none() || state.next.is_some() {
            self.start_thread(&mut state);
        }
        drop(state);
        drop(graph);
        self.changed.notify_all();
    }

    /// The thread is only there once there is something to do.
    fn start_thread(self: &Arc<Self>, state: &mut Inside) {
        if state.has_thread || state.goal != Goal::Running {
            return;
        }
        let engine = self.clone();
        let thread = std::thread::Builder::new().name("web audio".to_owned());
        state.has_thread = thread.spawn(move || engine.run()).is_ok();
    }

    fn run(self: &Arc<Self>) {
        let resampler = Resampler::new(self.rate / f64::from(RATE));
        let mut tape = Tape { resampler, sound: Vec::new(), made: Vec::new(), quiet: 0 };
        while self.wait() {
            if self.render(&mut tape) {
                (self.tell)();
            }
        }
    }

    /// Waits until there is something to render. Returns whether there ever is.
    fn wait(&self) -> bool {
        let mut guard = self.lock();
        loop {
            let state = &mut *guard;
            let now = Instant::now();
            let most = match (state.goal, state.idle) {
                (Goal::Closed, _) => return false,
                (Goal::Suspended, _) => None,
                (Goal::Running, Some(_)) if state.is_kicked => return true,
                (Goal::Running, Some(idle)) => match state.next {
                    None => None,
                    Some(next) => {
                        let frames = next.saturating_sub(idle.frame_at(now, self.rate));
                        let left = frames as f64 / self.rate - LEAD;
                        if left <= 0.0 {
                            return true;
                        }
                        Some(Duration::from_secs_f64(left.min(LONGEST)))
                    }
                },
                (Goal::Running, None) => {
                    let is_alone = state.is_alone(now);
                    if is_alone {
                        state.pass(now);
                    } else {
                        state.clock = None;
                    }
                    let low = if state.is_filling { state.ahead } else { state.ahead / 2 };
                    state.is_filling = state.ring.len() < low;
                    if state.is_filling {
                        return true;
                    }
                    // The sound card wakes this up as well.
                    let left = if is_alone {
                        Duration::from_secs_f64(seconds(state.ring.len() - state.ahead / 2 + 1))
                    } else {
                        PATIENCE.saturating_sub(now.saturating_duration_since(state.asked))
                    };
                    Some(left.max(Duration::from_millis(1)))
                }
            };
            guard = match most {
                Some(most) => {
                    self.changed.wait_timeout(guard, most).unwrap_or_else(PoisonError::into_inner).0
                }
                None => self.changed.wait(guard).unwrap_or_else(PoisonError::into_inner),
            };
        }
    }

    /// Renders a quantum. While a script works on it, the page can have the graph.
    /// Returns nothing once this is closed.
    fn render_quantum<'a>(self: &'a Arc<Self>, mut graph: Guard<'a>) -> Option<Guard<'a>> {
        while let Some(pending) = graph.advance() {
            drop(graph);
            let engine = self.clone();
            pending.then(move || {
                // Whoever looked before this is waiting by now.
                drop(engine.lock());
                engine.changed.notify_all();
            });
            graph = loop {
                let mut state = self.lock();
                while state.goal != Goal::Running || !pending.is_done() {
                    if state.goal == Goal::Closed {
                        return None;
                    }
                    state = self.changed.wait(state).unwrap_or_else(PoisonError::into_inner);
                }
                drop(state);
                // The time stands still from the moment that this is suspended,
                // so the rest of the quantum comes after that.
                let graph = self.shared.lock_to_render();
                if self.lock().goal == Goal::Running {
                    break graph;
                }
            };
            graph.resume(pending);
        }
        Some(graph)
    }

    /// Renders a quantum, or finds that nothing plays. Returns whether the page
    /// has to hear of it.
    fn render(self: &Arc<Self>, tape: &mut Tape) -> bool {
        let mut graph = self.shared.lock_to_render();
        let mut state = self.lock();
        if state.goal != Goal::Running {
            return false;
        }
        let now = Instant::now();
        if let Some(idle) = state.idle {
            self.skip(&mut graph, idle, now);
        }
        // Whoever changes the graph after this kicks again.
        state.is_kicked = false;
        let rest = ((self.rate * REST) as u64).max(4 * self.quantum as u64);
        if state.idle.is_some() || tape.quiet >= rest {
            let next = graph.next_start();
            let is_near = next.is_some_and(|next| next <= graph.frame().saturating_add(rest));
            if !is_near && !graph.is_due() {
                state.next = next;
                if state.idle.is_some() {
                    let is_awaited = std::mem::take(&mut state.is_awaited);
                    return is_awaited && !std::mem::replace(&mut state.is_told, true);
                }
                state.idle = Some(Idle { since: now, frame: graph.frame() });
                state.ring.clear();
                return !std::mem::replace(&mut state.is_told, true);
            }
        }
        let has_begun = state.idle.take().is_some();
        if has_begun {
            tape.quiet = 0;
            state.end = graph.time();
            state.heard = Some(((state.end - self.latency).max(0.0), now));
            state.clock = None;
            state.asked = now;
            state.is_filling = true;
        }
        let time = graph.time();
        let heard =
            state.heard.map_or(now, |(first, at)| at + Duration::from_secs_f64((time - first).max(0.0)));
        graph.set_heard(heard);
        drop(state);

        let Some(graph) = self.render_quantum(graph) else { return false };
        tape.quiet = if graph.is_busy() { 0 } else { tape.quiet + self.quantum as u64 };
        let output = graph.output();
        let (left, right) = (output.channel(0), output.channel(output.channels().min(2) - 1));
        // One bad number must not spoil the sound of all others.
        let clean = |sample: f32| if sample.is_nan() { 0.0 } else { sample.clamp(-1.0, 1.0) };
        tape.sound.clear();
        tape.sound.extend(left.iter().zip(right).map(|(left, right)| [clean(*left), clean(*right)]));
        let has_news = has_begun || graph.has_requests() || graph.has_ended();
        let time = graph.time();
        drop(graph);

        tape.made.clear();
        tape.resampler.push(&tape.sound, &mut tape.made);
        let mut state = self.lock();
        state.ring.extend(&tape.made);
        state.end = time;
        has_news && !std::mem::replace(&mut state.is_told, true)
    }
}

impl Source for Engine {
    fn mix_into(&self, out: &mut [Moment], heard: Instant) {
        let mut guard = self.lock();
        let state = &mut *guard;
        if state.goal != Goal::Running || state.idle.is_some() {
            return;
        }
        let now = Instant::now();
        state.asked = now;
        state.latency = heard.saturating_duration_since(now);
        state.heard = Some((state.first(), heard));
        // It has to be enough for the next time, too.
        state.ahead = state.ahead.max((2 * out.len()).min(RATE as usize));
        let count = out.len().min(state.ring.len());
        for (out, moment) in out.iter_mut().zip(state.ring.drain(..count)) {
            out[0] += moment[0];
            out[1] += moment[1];
        }
        drop(guard);
        self.changed.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use spook_webaudio::{Handle, Passage, Performer, Processor, Reply, Worklet};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc::{Sender, channel};

    struct Stage {
        shared: Arc<Shared>,
        engine: Arc<Engine>,
        told: Arc<AtomicUsize>,
    }

    impl Drop for Stage {
        fn drop(&mut self) {
            self.engine.set_goal(Goal::Closed);
        }
    }

    fn stage() -> Stage {
        let shared = Arc::new(Shared::new(Graph::new(48_000.0, 128, 2, false).unwrap()));
        let told = Arc::new(AtomicUsize::new(0));
        let count = told.clone();
        let engine = Engine::new(shared.clone(), 0.02, move || _ = count.fetch_add(1, Ordering::Relaxed));
        Stage { shared, engine, told }
    }

    impl Stage {
        /// A source with a constant value.
        fn play(&self, value: f32, start: f64, stop: f64) -> Handle {
            let mut graph = self.shared.lock();
            self.engine.catch_up(&mut graph);
            let source = graph.add(Processor::Constant(Default::default()), &[value]).unwrap();
            let destination = 0;
            graph.connect(source.id(), 0, destination, 0).unwrap();
            graph.start(source.id(), start).unwrap();
            graph.stop(source.id(), stop).unwrap();
            drop(graph);
            self.engine.kick();
            source
        }

        fn time(&self) -> f64 {
            let mut graph = self.shared.lock();
            self.engine.catch_up(&mut graph);
            graph.time()
        }

        fn until(&self, what: &str, is_so: impl Fn(&Self) -> bool) {
            let end = Instant::now() + Duration::from_secs(60);
            while !is_so(self) {
                assert!(Instant::now() < end, "{what}");
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }

    #[test]
    fn the_sound_card_gets_what_the_graph_makes() {
        let stage = stage();
        stage.engine.set_goal(Goal::Running);
        let _source = stage.play(0.5, 0.0, f64::INFINITY);
        stage.until("the page hears nothing", |stage| stage.told.load(Ordering::Relaxed) == 1);
        assert!(stage.engine.wants_card());
        stage.engine.set_card(true);
        let mut out = [[0.25; 2]; 256];
        stage.until("nothing is heard", |stage| {
            let mut part = [[0.0; 2]; 256];
            stage.engine.mix_into(&mut part, Instant::now());
            part[255] == [0.5; 2]
        });
        stage.until("it does not go on", |stage| stage.engine.lock().ring.len() >= 256);
        stage.engine.mix_into(&mut out, Instant::now());
        assert_eq!(out, [[0.75; 2]; 256]);
    }

    #[test]
    fn nothing_runs_while_nothing_plays() {
        let stage = stage();
        assert_eq!(stage.time(), 0.0);
        stage.engine.set_goal(Goal::Running);
        assert!(stage.engine.is_idle() && !stage.engine.lock().has_thread);
        stage.until("the time stands still", |stage| stage.time() > 0.01);
        // The change may be one that plays, which only the thread finds out.
        stage.engine.kick();
        stage.until("it looks for ever", |stage| !stage.engine.lock().is_kicked);
        assert!(stage.engine.is_idle() && !stage.engine.has_plans());
        assert_eq!(stage.told.load(Ordering::Relaxed), 0);
        stage.engine.set_goal(Goal::Suspended);
        let time = stage.time();
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(stage.time(), time);
    }

    #[test]
    fn it_rests_after_the_last_sound() {
        let stage = stage();
        stage.engine.set_goal(Goal::Running);
        let _source = stage.play(1.0, 0.0, 0.01);
        stage.until("it does not play", |stage| !stage.engine.is_idle());
        stage.until("it never rests", |stage| stage.engine.is_idle());
        assert!(stage.shared.lock().has_ended() && !stage.engine.has_plans());
        let time = stage.time();
        assert!(time > 0.9);
        // It sleeps until shortly before something starts.
        let start = time + 100.0;
        let _late = stage.play(1.0, start, f64::INFINITY);
        stage.until("it does not notice", |stage| stage.engine.lock().next.is_some());
        assert!(stage.engine.is_idle() && stage.engine.has_plans());
    }

    #[test]
    fn the_page_is_not_at_rest_before_the_last_sound() {
        let stage = stage();
        assert_eq!(stage.engine.rest(), Rest::Forever);
        stage.engine.set_goal(Goal::Running);
        assert_eq!(stage.engine.rest(), Rest::Forever);
        let _source = stage.play(1.0, 0.0, 0.01);
        assert_ne!(stage.engine.rest(), Rest::Forever);
        stage.until("it never rests", |stage| stage.engine.rest() == Rest::Forever);
        assert!(stage.shared.lock().has_ended());
        // Whoever asked before it was clear that nothing plays hears of that.
        stage.engine.heed();
        let told = stage.told.load(Ordering::Relaxed);
        stage.engine.kick();
        if stage.engine.rest() != Rest::Forever {
            stage.until("nobody hears of it", |stage| stage.told.load(Ordering::Relaxed) > told);
        }
        stage.until("it is awaited for ever", |stage| stage.engine.rest() == Rest::Forever);
        let _late = stage.play(1.0, stage.time() + 100.0, f64::INFINITY);
        assert_ne!(stage.engine.rest(), Rest::Forever);
    }

    #[test]
    fn suspending_stops_at_once() {
        let stage = stage();
        stage.engine.set_goal(Goal::Running);
        let _source = stage.play(1.0, 0.0, f64::INFINITY);
        stage.until("it does not play", |stage| stage.time() > 0.05);
        stage.engine.set_goal(Goal::Suspended);
        let (time, output) = (stage.time(), stage.engine.output());
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!((stage.time(), stage.engine.output()), (time, output));
        assert!(output.is_some_and(|(heard, _)| heard <= time));
        stage.engine.set_goal(Goal::Running);
        stage.until("it does not go on", |stage| stage.time() > time + 0.05);
    }

    struct Slow(Sender<(Passage, Reply)>);

    impl Performer for Slow {
        fn perform(&mut self, passage: Passage, reply: Reply) {
            _ = self.0.send((passage, reply));
        }
    }

    #[test]
    fn scripts_that_never_end_hold_up_nobody() {
        let stage = stage();
        let (sender, calls) = channel();
        let worklet = Worklet::new(Slow(sender), 0, 1, None, Vec::new()).unwrap();
        let node = stage.shared.lock().add(Processor::Worklet(Box::new(worklet)), &[]).unwrap();
        stage.engine.set_goal(Goal::Running);
        stage.engine.kick();
        let long = Duration::from_secs(60);
        let (passage, reply) = calls.recv_timeout(long).unwrap();
        // The page can use the graph, and suspend it in the middle of a quantum.
        stage.shared.lock().connect(node.id(), 0, 0, 0).unwrap();
        stage.engine.set_goal(Goal::Suspended);
        let time = stage.time();
        reply.send(Passage { is_source: true, ..passage });
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(stage.time(), time);
        stage.engine.set_goal(Goal::Running);
        let (passage, _reply) = calls.recv_timeout(long).unwrap();
        assert_eq!(passage.frame, 128);
        let owners = |stage: &Stage| Arc::strong_count(&stage.engine);
        stage.until("the thread does not wait", |stage| owners(stage) == 3);
        // Closing it ends the thread although the script goes on.
        stage.engine.set_goal(Goal::Closed);
        stage.until("the thread waits for ever", |stage| owners(stage) == 2);
    }
}
