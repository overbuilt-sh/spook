//! Nodes, what connects them, and the order in which they make sound:
//! <https://webaudio.github.io/web-audio-api/#rendering-loop>

use crate::block::{Block, CountMode, Interpretation, mix_to_mono};
use crate::buffer::{MOST_CHANNELS, RATES};
use crate::error::{Fault, Result};
use crate::ledger::{Ledger, Reserved};
use crate::nodes::script::{Request, Samples};
use crate::nodes::worklet::Pending;
use crate::nodes::{Activity, Input, Io, Processor};
use crate::param::Param;
use std::collections::HashSet;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

pub type NodeId = usize;

const DESTINATION: NodeId = 0;
const LISTENER: NodeId = 1;

/// The most nodes for quanta of the usual size. Longer ones allow fewer.
const MOST_NODES: usize = 1 << 15;
const FEWEST_NODES: usize = 64;
const MOST_LINKS: usize = 1 << 18;
/// How many samples can be mixed in one quantum, so that none takes for ever.
const MOST_WORK: usize = 1 << 24;
/// How many bytes the inputs and outputs of nodes can take together.
const MOST_BLOCK_BYTES: usize = 1 << 30;
/// How many quanta pass before nodes that nobody needs are looked for.
const SWEEP_AFTER: u32 = 64;
/// How many nodes without a handle there are before new ones are added.
const MOST_RELEASED: usize = 256;

/// Keeps a node. Those without any stay for as long as they can be heard.
#[derive(Debug)]
pub struct Handle {
    id: NodeId,
    released: Arc<Mutex<Vec<NodeId>>>,
}

impl Handle {
    pub fn id(&self) -> NodeId {
        self.id
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // The graph may be busy, so it looks at this later.
        self.released.lock().unwrap_or_else(PoisonError::into_inner).push(self.id);
    }
}

/// A connection. The port is an input, or a parameter after all inputs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Link {
    from: NodeId,
    output: usize,
    to: NodeId,
    port: usize,
}

/// What to disconnect a node from.
#[derive(Clone, Copy, Debug)]
pub enum Target {
    Everything,
    /// A node, or only one of its inputs.
    Node(NodeId, Option<usize>),
    Param(NodeId, usize),
}

struct Node {
    processor: Processor,
    params: Vec<Param>,
    inputs: Vec<Input>,
    outputs: Vec<Block>,
    /// What is connected to each port, and where the outputs go.
    sources: Vec<Vec<Link>>,
    targets: Vec<Link>,
    channel_count: usize,
    count_mode: CountMode,
    interpretation: Interpretation,
    activity: Activity,
    is_handled: bool,
    /// Whether this is in a cycle without any delay.
    is_muted: bool,
    /// The size of all blocks.
    block_bytes: usize,
    _reserved: Reserved,
}

#[derive(Clone, Copy, Debug)]
enum Step {
    Process(NodeId),
    /// Gives a delay in a cycle its input, once that is known.
    Write(NodeId),
}

pub struct Graph {
    rate: f32,
    quantum: usize,
    frame: u64,
    /// When that frame is heard.
    heard: Instant,
    is_offline: bool,
    nodes: Vec<Option<Box<Node>>>,
    free: Vec<NodeId>,
    links: HashSet<Link>,
    /// The order of the nodes, unless the connections have changed.
    order: Option<Arc<Vec<Step>>>,
    /// The order of the quantum that is being made, and how much of it is done,
    /// while a script works on it.
    progress: Option<(Arc<Vec<Step>>, usize)>,
    ledger: Ledger,
    released: Arc<Mutex<Vec<NodeId>>>,
    /// Whether there may be nodes that nobody needs, and since when.
    needs_sweep: bool,
    since_sweep: u32,
    /// Sources that have ended since the page last asked.
    ended: Vec<NodeId>,
    block_bytes: usize,
    work: usize,
    is_busy: bool,
    mono: Vec<f32>,
}

fn rules(processor: &Processor) -> (usize, CountMode, Interpretation) {
    let speakers = Interpretation::Speakers;
    match processor {
        Processor::Splitter(outputs) => (*outputs, CountMode::Explicit, Interpretation::Discrete),
        Processor::Merger(_) => (1, CountMode::Explicit, speakers),
        Processor::Script(script) => (script.inputs, CountMode::Explicit, speakers),
        Processor::Convolver(_)
        | Processor::Panner(_)
        | Processor::StereoPanner
        | Processor::Compressor(_) => (2, CountMode::ClampedMax, speakers),
        Processor::Destination(most) => (*most, CountMode::Explicit, speakers),
        Processor::Drain(_) => (2, CountMode::Explicit, speakers),
        _ => (2, CountMode::Max, speakers),
    }
}

impl Graph {
    /// A graph whose destination has `channels`, and if `is_offline` always will.
    pub fn new(rate: f32, quantum: usize, channels: usize, is_offline: bool) -> Result<Self> {
        if !RATES.contains(&rate) {
            return Err(Fault::not_supported("The sample rate is not supported"));
        }
        if !(1..=MOST_CHANNELS).contains(&channels) {
            return Err(Fault::not_supported("The number of channels is not supported"));
        }
        if quantum == 0 || quantum as f64 > 6.0 * f64::from(rate) {
            return Err(Fault::not_supported("The size of a render quantum is not supported"));
        }
        let mut graph = Self {
            rate,
            quantum,
            frame: 0,
            heard: Instant::now(),
            is_offline,
            nodes: Vec::new(),
            free: Vec::new(),
            links: HashSet::new(),
            order: None,
            progress: None,
            ledger: Ledger::default(),
            released: Arc::default(),
            needs_sweep: false,
            since_sweep: 0,
            ended: Vec::new(),
            block_bytes: 0,
            work: 0,
            is_busy: false,
            mono: vec![0.0; quantum],
        };
        graph.insert(Processor::Destination(channels), &[])?;
        graph.insert(Processor::Listener, &[])?;
        graph.node_mut(DESTINATION).outputs[0].silence(channels);
        Ok(graph)
    }

    pub fn rate(&self) -> f32 {
        self.rate
    }

    pub fn quantum(&self) -> usize {
        self.quantum
    }

    /// The first frame of the next quantum.
    pub fn frame(&self) -> u64 {
        self.frame
    }

    /// The time of that frame, in seconds.
    pub fn time(&self) -> f64 {
        self.frame as f64 / f64::from(self.rate)
    }

    /// Says when the next quantum will be heard.
    pub fn set_heard(&mut self, heard: Instant) {
        self.heard = heard;
    }

    pub fn ledger(&self) -> &Ledger {
        &self.ledger
    }

    /// Another handle of a node that has one, or of the destination or listener.
    fn handle(&mut self, id: NodeId) -> Handle {
        self.node_mut(id).is_handled = true;
        Handle { id, released: self.released.clone() }
    }

    /// This is to be called only once.
    pub fn destination(&mut self) -> Handle {
        self.handle(DESTINATION)
    }

    /// This is to be called only once.
    pub fn listener(&mut self) -> Handle {
        self.handle(LISTENER)
    }

    fn node(&self, id: NodeId) -> &Node {
        self.nodes[id].as_ref().expect("nodes with handles stay")
    }

    fn node_mut(&mut self, id: NodeId) -> &mut Node {
        self.nodes[id].as_mut().expect("nodes with handles stay")
    }

    pub fn most_nodes(&self) -> usize {
        (MOST_NODES * 128 / self.quantum).clamp(FEWEST_NODES, MOST_NODES)
    }

    /// Adds a node. Parameters without a value in `values` have their default.
    pub fn add(&mut self, processor: Processor, values: &[f32]) -> Result<Handle> {
        // What scripts have let go of still takes memory.
        let released = self.released.lock().unwrap_or_else(PoisonError::into_inner).len();
        if released >= MOST_RELEASED || self.nodes.len() - self.free.len() >= self.most_nodes() {
            self.sweep();
            if self.nodes.len() - self.free.len() >= self.most_nodes() {
                return Err(Fault::not_supported("The audio graph has too many nodes"));
            }
        }
        let id = self.insert(processor, values)?;
        Ok(self.handle(id))
    }

    fn insert(&mut self, processor: Processor, values: &[f32]) -> Result<NodeId> {
        let (inputs, outputs) = processor.ports();
        let bytes = (inputs + outputs) * self.quantum * size_of::<f32>();
        let reserved = self.ledger.take(bytes + size_of::<Node>())?;
        let traits = processor.params(self.rate);
        let value = |index: usize, default: f32| values.get(index).copied().unwrap_or(default);
        let params = traits.iter().enumerate().map(|(index, traits)| {
            Param::new(*traits, value(index, traits.default), self.quantum, &self.ledger)
        });
        let params = params.collect::<Result<Vec<_>>>()?;
        let (channel_count, count_mode, interpretation) = rules(&processor);
        let input = |_| Input { block: Block::new(1, self.quantum), is_active: false };
        let node = Box::new(Node {
            sources: vec![Vec::new(); inputs + params.len()],
            targets: Vec::new(),
            inputs: (0..inputs).map(input).collect(),
            outputs: (0..outputs).map(|_| Block::new(1, self.quantum)).collect(),
            processor,
            params,
            channel_count,
            count_mode,
            interpretation,
            activity: Activity::IDLE,
            is_handled: false,
            is_muted: false,
            block_bytes: bytes,
            _reserved: reserved,
        });
        self.block_bytes += bytes;
        self.order = None;
        // What is left of a quantum must not take this for a node that is gone.
        let free = if self.progress.is_none() { self.free.pop() } else { None };
        Ok(match free {
            Some(id) => {
                self.nodes[id] = Some(node);
                id
            }
            None => {
                self.nodes.push(Some(node));
                self.nodes.len() - 1
            }
        })
    }

    pub fn processor(&self, id: NodeId) -> &Processor {
        &self.node(id).processor
    }

    pub fn processor_mut(&mut self, id: NodeId) -> &mut Processor {
        &mut self.node_mut(id).processor
    }

    pub fn params(&self, id: NodeId) -> &[Param] {
        &self.node(id).params
    }

    pub fn param_mut(&mut self, id: NodeId, index: usize) -> &mut Param {
        &mut self.node_mut(id).params[index]
    }

    pub fn channel_count(&self, id: NodeId) -> usize {
        self.node(id).channel_count
    }

    pub fn count_mode(&self, id: NodeId) -> CountMode {
        self.node(id).count_mode
    }

    pub fn interpretation(&self, id: NodeId) -> Interpretation {
        self.node(id).interpretation
    }

    pub fn set_channel_count(&mut self, id: NodeId, count: usize) -> Result<()> {
        let is_offline = self.is_offline;
        let node = self.node_mut(id);
        let is_same = count == node.channel_count;
        match &node.processor {
            Processor::Splitter(_) | Processor::Merger(_) if !is_same => {
                return Err(Fault::invalid_state("The channel count of this node cannot change"));
            }
            Processor::Destination(_) if is_offline && !is_same => {
                return Err(Fault::invalid_state("The channel count of an offline context cannot change"));
            }
            Processor::Destination(most) if !(1..=*most).contains(&count) => {
                return Err(Fault::index_size("The destination does not have so many channels"));
            }
            Processor::Script(_) if !is_same => {
                return Err(Fault::not_supported("The channel count of this node cannot change"));
            }
            Processor::Script(_) => {}
            Processor::Convolver(_)
            | Processor::Panner(_)
            | Processor::StereoPanner
            | Processor::Compressor(_)
                if count > 2 =>
            {
                return Err(Fault::not_supported("This node has at most two channels"));
            }
            _ if !(1..=MOST_CHANNELS).contains(&count) => {
                return Err(Fault::not_supported("The channel count is not supported"));
            }
            _ => {}
        }
        node.channel_count = count;
        Ok(())
    }

    pub fn set_count_mode(&mut self, id: NodeId, mode: CountMode) -> Result<()> {
        let is_offline = self.is_offline;
        let node = self.node_mut(id);
        match &node.processor {
            Processor::Splitter(_) | Processor::Merger(_) if mode != CountMode::Explicit => {
                return Err(Fault::invalid_state("The channel count mode of this node cannot change"));
            }
            Processor::Destination(_) if is_offline && mode != CountMode::Explicit => {
                return Err(Fault::invalid_state("The count mode of an offline context cannot change"));
            }
            Processor::Script(_) if mode != CountMode::Explicit => {
                return Err(Fault::not_supported("The channel count mode of this node cannot change"));
            }
            Processor::Convolver(_)
            | Processor::Panner(_)
            | Processor::StereoPanner
            | Processor::Compressor(_)
                if mode == CountMode::Max =>
            {
                return Err(Fault::not_supported("This node has at most two channels"));
            }
            _ => {}
        }
        node.count_mode = mode;
        Ok(())
    }

    pub fn set_interpretation(&mut self, id: NodeId, interpretation: Interpretation) -> Result<()> {
        let node = self.node_mut(id);
        if matches!(node.processor, Processor::Splitter(_)) && interpretation != Interpretation::Discrete {
            return Err(Fault::invalid_state("The channel interpretation of this node cannot change"));
        }
        node.interpretation = interpretation;
        Ok(())
    }

    /// Starts a source that has no other options.
    pub fn start(&mut self, id: NodeId, when: f64) -> Result<()> {
        let now = self.time();
        match self.processor_mut(id).schedule_mut() {
            Some(schedule) => schedule.start(when, now),
            None => Ok(()),
        }
    }

    pub fn stop(&mut self, id: NodeId, when: f64) -> Result<()> {
        let now = self.time();
        match self.processor_mut(id).schedule_mut() {
            Some(schedule) => schedule.stop(when, now),
            None => Ok(()),
        }
    }

    pub fn connect(&mut self, from: NodeId, output: usize, to: NodeId, input: usize) -> Result<()> {
        if input >= self.node(to).inputs.len() {
            return Err(Fault::index_size("The node does not have this input"));
        }
        self.link(Link { from, output, to, port: input })
    }

    pub fn connect_param(&mut self, from: NodeId, output: usize, to: NodeId, param: usize) -> Result<()> {
        let port = self.node(to).inputs.len() + param;
        self.link(Link { from, output, to, port })
    }

    fn link(&mut self, link: Link) -> Result<()> {
        if link.output >= self.node(link.from).outputs.len() {
            return Err(Fault::index_size("The node does not have this output"));
        }
        if self.links.contains(&link) {
            return Ok(());
        }
        if self.links.len() >= MOST_LINKS {
            return Err(Fault::not_supported("The audio graph has too many connections"));
        }
        self.links.insert(link);
        self.node_mut(link.from).targets.push(link);
        self.node_mut(link.to).sources[link.port].push(link);
        self.order = None;
        Ok(())
    }

    /// Fails if there was nothing to disconnect from a certain target.
    pub fn disconnect(&mut self, from: NodeId, output: Option<usize>, target: Target) -> Result<()> {
        if output.is_some_and(|output| output >= self.node(from).outputs.len()) {
            return Err(Fault::index_size("The node does not have this output"));
        }
        let (to, ports) = match target {
            Target::Everything => (None, 0..usize::MAX),
            Target::Node(to, input) => {
                let count = self.node(to).inputs.len();
                match input {
                    Some(input) if input >= count => {
                        return Err(Fault::index_size("The node does not have this input"));
                    }
                    Some(input) => (Some(to), input..input + 1),
                    None => (Some(to), 0..count),
                }
            }
            Target::Param(to, param) => {
                let port = self.node(to).inputs.len() + param;
                (Some(to), port..port + 1)
            }
        };
        let is_meant = |link: &Link| {
            output.is_none_or(|output| link.output == output)
                && to.is_none_or(|to| link.to == to)
                && ports.contains(&link.port)
        };
        let gone: Vec<Link> = self.node_mut(from).targets.extract_if(.., |link| is_meant(link)).collect();
        if gone.is_empty() && to.is_some() {
            return Err(Fault::invalid_access("The nodes are not connected"));
        }
        for link in &gone {
            self.links.remove(link);
            self.node_mut(link.to).sources[link.port].retain(|known| known != link);
        }
        if !gone.is_empty() {
            self.order = None;
            self.needs_sweep = true;
        }
        Ok(())
    }

    /// Whether anything is connected to a node, or it to anything.
    pub fn is_connected(&self, id: NodeId) -> bool {
        let node = self.node(id);
        !node.targets.is_empty() || node.sources.iter().any(|sources| !sources.is_empty())
    }

    /// Sources that have ended since the last time.
    pub fn take_ended(&mut self) -> Vec<NodeId> {
        std::mem::take(&mut self.ended)
    }

    pub fn has_ended(&self) -> bool {
        !self.ended.is_empty()
    }

    fn scripts(&mut self) -> impl Iterator<Item = (NodeId, &mut crate::nodes::script::Script)> {
        self.nodes.iter_mut().enumerate().filter_map(|(id, node)| match &mut node.as_mut()?.processor {
            Processor::Script(script) => Some((id, &mut **script)),
            _ => None,
        })
    }

    pub fn has_requests(&self) -> bool {
        self.nodes.iter().flatten().any(|node| match &node.processor {
            Processor::Script(script) => script.has_request(),
            _ => false,
        })
    }

    /// What script processors want from the page.
    pub fn take_requests(&mut self) -> Vec<(NodeId, Request)> {
        self.scripts().filter_map(|(id, script)| Some((id, script.take_request()?))).collect()
    }

    /// Gives a script processor what the page made, if it is still there.
    pub fn answer(&mut self, id: NodeId, samples: Samples) {
        if let Some(Some(node)) = self.nodes.get_mut(id)
            && let Processor::Script(script) = &mut node.processor
        {
            script.answer(samples);
        }
    }

    /// Whether the last quantum had anything that goes on in the next one.
    pub fn is_busy(&self) -> bool {
        self.is_busy
    }

    /// Whether anything plays now, or would go on by itself.
    pub fn is_due(&self) -> bool {
        self.nodes.iter().flatten().any(|node| node.activity.has_tail || self.is_playing(node))
    }

    /// The frame at which the next source starts, if any will.
    pub fn next_start(&self) -> Option<u64> {
        let starts = self.nodes.iter().flatten().filter_map(|node| {
            let schedule = node.processor.schedule()?;
            schedule.start_time().filter(|_| schedule.is_pending())
        });
        let first = starts.fold(f64::INFINITY, f64::min) * f64::from(self.rate);
        first.is_finite().then_some(first as u64)
    }

    /// Passes over time in which nothing is heard, but not back, and not past
    /// the start of a source.
    pub fn skip_to(&mut self, frame: u64) {
        let quantum = self.quantum as u64;
        let frame = self.next_start().map_or(frame, |start| start.min(frame));
        self.frame = self.frame.max(frame / quantum * quantum);
    }

    /// The last quantum that was rendered.
    pub fn output(&self) -> &Block {
        &self.node(DESTINATION).outputs[0]
    }

    /// Renders a quantum, and waits for scripts as long as they take. Whoever
    /// shares the graph uses [`Self::advance`] instead.
    pub fn render(&mut self) {
        while let Some(pending) = self.advance() {
            while !pending.wait(Duration::from_secs(1)) {}
            self.resume(pending);
        }
    }

    /// Renders a quantum, or what is left of it, up to where a script has to do
    /// something. Then this returns what to wait for and give to [`Self::resume`]
    /// before the next call. Until then the graph may change.
    pub fn advance(&mut self) -> Option<Pending> {
        let (order, mut next) = self.progress.take().unwrap_or_else(|| (self.begin(), 0));
        while let Some(step) = order.get(next) {
            next += 1;
            match *step {
                Step::Process(id) => {
                    if let Some(pending) = self.process(id) {
                        self.progress = Some((order, next));
                        return Some(pending);
                    }
                }
                Step::Write(id) => self.write(id),
            }
        }
        self.frame += self.quantum as u64;
        None
    }

    fn begin(&mut self) -> Arc<Vec<Step>> {
        self.since_sweep += 1;
        let has_released = !self.released.lock().unwrap_or_else(PoisonError::into_inner).is_empty();
        if self.since_sweep >= SWEEP_AFTER && (self.needs_sweep || has_released) {
            self.sweep();
        }
        self.work = 0;
        self.is_busy = false;
        let order = self.order.take().unwrap_or_else(|| Arc::new(self.sort()));
        self.order = Some(order.clone());
        order
    }

    /// Takes what a script made.
    pub fn resume(&mut self, pending: Pending) {
        let (id, passage) = pending.take();
        // It may be gone by now.
        let Some(mut node) = self.nodes.get_mut(id).and_then(Option::take) else { return };
        let Node { processor, outputs, .. } = &mut *node;
        let activity = match processor {
            Processor::Worklet(worklet) => worklet.finish(passage, outputs),
            _ => Activity::IDLE,
        };
        self.settle(id, node, activity, true);
    }

    /// Lets a node make its outputs. If a script has to do that, this returns
    /// what to wait for.
    fn process(&mut self, id: NodeId) -> Option<Pending> {
        let mut node = self.nodes[id].take()?;
        self.compute_params(&mut node);
        let is_delayed = matches!(&node.processor, Processor::Delay(delay, _) if delay.is_in_cycle);
        if !is_delayed && !node.is_muted {
            self.mix_inputs(id, &mut node);
        }
        let had_ended = node.processor.schedule().is_none_or(|schedule| schedule.is_over());
        // There is no more room for long quanta with many channels.
        let more = match &node.processor {
            Processor::Worklet(worklet) => worklet.output_bytes(self.quantum),
            _ => 0,
        };
        let is_muted = node.is_muted || self.block_bytes + more > MOST_BLOCK_BYTES;
        let Node { processor, inputs, params, .. } = &mut *node;
        if let Processor::Worklet(worklet) = processor
            && !is_muted
            && let Some(pending) = worklet.start(id, self.frame, self.quantum, inputs, params)
        {
            self.nodes[id] = Some(node);
            return Some(pending);
        }
        let activity = if is_muted {
            let (frame, frames, rate) = (self.frame, self.quantum, f64::from(self.rate));
            if let Some(schedule) = node.processor.schedule_mut() {
                schedule.window(frame, frames, rate);
            }
            Activity::IDLE
        } else {
            let listener: &[Param] = match &self.nodes[LISTENER] {
                Some(listener) if matches!(node.processor, Processor::Panner(_)) => &listener.params,
                _ => &[],
            };
            let mut io = Io {
                frame: self.frame,
                rate: f64::from(self.rate),
                frames: self.quantum,
                heard: self.heard,
                inputs: &node.inputs,
                params: &node.params,
                listener,
                outputs: &mut node.outputs,
                interpretation: node.interpretation,
            };
            node.processor.process(&mut io)
        };
        self.settle(id, node, activity, had_ended);
        None
    }

    /// Puts a node back that has made its outputs.
    fn settle(&mut self, id: NodeId, mut node: Box<Node>, activity: Activity, had_ended: bool) {
        let had_tail = std::mem::replace(&mut node.activity, activity).has_tail;
        if !node.activity.is_active {
            let count = if id == DESTINATION { node.channel_count } else { 1 };
            node.outputs.iter_mut().for_each(|output| output.silence(count));
        }
        if let Some(schedule) = node.processor.schedule()
            && !had_ended
            && schedule.is_over()
        {
            self.ended.push(id);
            self.needs_sweep = true;
        }
        self.needs_sweep |= had_tail && !node.activity.has_tail;
        self.is_busy |= node.activity.has_tail || self.is_playing(&node);
        self.count_blocks(&mut node);
        self.nodes[id] = Some(node);
    }

    /// Whether something about a node goes on by itself.
    fn is_playing(&self, node: &Node) -> bool {
        match &node.processor {
            Processor::Script(script) if script.outputs > 0 => !node.targets.is_empty(),
            Processor::Script(_) => !node.sources[0].is_empty(),
            Processor::Feed(feed) => feed.is_on(),
            Processor::Worklet(worklet) => worklet.is_source(),
            processor => processor.schedule().is_some_and(|schedule| {
                let next = (self.frame + self.quantum as u64) as f64 / f64::from(self.rate);
                schedule.is_pending() && schedule.start_time().is_some_and(|start| start <= next)
            }),
        }
    }

    fn write(&mut self, id: NodeId) {
        let Some(mut node) = self.nodes[id].take() else { return };
        self.mix_inputs(id, &mut node);
        let io = Io {
            frame: self.frame,
            rate: f64::from(self.rate),
            frames: self.quantum,
            heard: self.heard,
            inputs: &node.inputs,
            params: &node.params,
            listener: &[],
            outputs: &mut [],
            interpretation: node.interpretation,
        };
        if let Processor::Delay(delay, _) = &mut node.processor {
            delay.write(&io);
        }
        self.is_busy |= node.inputs[0].is_active;
        self.count_blocks(&mut node);
        self.nodes[id] = Some(node);
    }

    fn count_blocks(&mut self, node: &mut Node) {
        let blocks = node.inputs.iter().map(|input| &input.block).chain(&node.outputs);
        let bytes: usize = blocks.map(|block| block.channels() * block.frames() * size_of::<f32>()).sum();
        self.block_bytes = self.block_bytes - node.block_bytes + bytes;
        node.block_bytes = bytes;
    }

    fn compute_params(&mut self, node: &mut Node) {
        let inputs = node.inputs.len();
        for (param, sources) in node.params.iter_mut().zip(&node.sources[inputs..]) {
            let mut has_input = false;
            for link in sources.iter().filter(|_| !node.is_muted) {
                let Some(source) = self.nodes[link.from].as_ref().filter(|source| source.activity.is_active)
                else {
                    continue;
                };
                if !std::mem::replace(&mut has_input, true) {
                    self.mono.fill(0.0);
                }
                self.work += self.quantum;
                if self.work <= MOST_WORK.max(FEWEST_NODES * self.quantum) {
                    mix_to_mono(&mut self.mono, &source.outputs[link.output]);
                }
            }
            param.compute(self.frame, f64::from(self.rate), has_input.then_some(self.mono.as_slice()));
        }
    }

    /// <https://webaudio.github.io/web-audio-api/#channel-up-mixing-and-down-mixing>
    fn mix_inputs(&mut self, id: NodeId, node: &mut Node) {
        let Node { inputs, outputs, sources, activity, .. } = node;
        for (input, sources) in inputs.iter_mut().zip(sources.iter()) {
            let source = |link: &Link| {
                // A delay can be its own source.
                let (activity, outputs) = if link.from == id {
                    (*activity, &*outputs)
                } else {
                    let node = self.nodes[link.from].as_ref()?;
                    (node.activity, &node.outputs)
                };
                activity.is_active.then(|| &outputs[link.output])
            };
            let most = sources.iter().filter_map(source).map(Block::channels).max();
            input.is_active = most.is_some();
            let count = match (most, node.count_mode) {
                (_, CountMode::Explicit) if id == DESTINATION => node.channel_count,
                (None, _) => 1,
                (Some(most), CountMode::Max) => most,
                (Some(most), CountMode::ClampedMax) => most.min(node.channel_count),
                (_, CountMode::Explicit) => node.channel_count,
            };
            input.block.silence(count);
            for block in sources.iter().filter_map(source) {
                self.work += self.quantum * count.max(block.channels());
                if self.work <= MOST_WORK.max(FEWEST_NODES * self.quantum) {
                    input.block.mix(block, node.interpretation);
                }
            }
        }
    }

    /// Orders the nodes so that each comes after all that it needs. Cycles are
    /// cut at their delays, and those without any are muted:
    /// <https://webaudio.github.io/web-audio-api/#rendering-loop>
    fn sort(&mut self) -> Vec<Step> {
        let mut cut = vec![false; self.nodes.len()];
        let mut cycles = self.groups(&cut);
        cycles.retain(|group| self.is_cycle(group, &cut));
        for id in cycles.into_iter().flatten() {
            cut[id] = matches!(self.node(id).processor, Processor::Delay(..));
        }
        let groups = self.groups(&cut);
        let mut order = Vec::with_capacity(self.nodes.len());
        for group in &groups {
            let is_muted = self.is_cycle(group, &cut);
            for &id in group {
                let node = self.node_mut(id);
                node.is_muted = is_muted;
                if let Processor::Delay(delay, _) = &mut node.processor {
                    delay.is_in_cycle = cut[id];
                }
                order.push(Step::Process(id));
            }
        }
        let is_written = |id: &NodeId| cut[*id];
        order.extend((0..cut.len()).filter(is_written).map(Step::Write));
        order
    }

    /// The nodes that a node needs first, by their place in a list of all of
    /// them. Nothing is after the last one.
    fn need(&self, id: NodeId, cut: &[bool], place: usize) -> Option<NodeId> {
        let node = self.node(id);
        let mut left = place;
        // The input of a delay that is cut is only needed later.
        for sources in &node.sources[usize::from(cut[id])..] {
            match sources.get(left) {
                Some(link) => return Some(link.from),
                None => left -= sources.len(),
            }
        }
        (left == 0 && matches!(node.processor, Processor::Panner(_))).then_some(LISTENER)
    }

    fn is_cycle(&self, group: &[NodeId], cut: &[bool]) -> bool {
        let [id] = *group else { return true };
        (0..).map_while(|place| self.need(id, cut, place)).any(|need| need == id)
    }

    /// The strongly connected components, each after those that it needs. This
    /// is the algorithm of Tarjan without recursion.
    fn groups(&self, cut: &[bool]) -> Vec<Vec<NodeId>> {
        const NEW: usize = usize::MAX;
        let count = self.nodes.len();
        let (mut index, mut low) = (vec![NEW; count], vec![0; count]);
        let mut is_open = vec![false; count];
        let (mut open, mut path, mut groups) = (Vec::new(), Vec::new(), Vec::new());
        let mut next = 0;
        for root in (0..count).filter(|id| self.nodes[*id].is_some()) {
            if index[root] != NEW {
                continue;
            }
            path.push((root, 0));
            while let Some((id, place)) = path.last_mut() {
                let id = *id;
                if *place == 0 {
                    (index[id], low[id]) = (next, next);
                    next += 1;
                    open.push(id);
                    is_open[id] = true;
                }
                let need = self.need(id, cut, *place);
                *place += 1;
                match need {
                    Some(need) if index[need] == NEW => path.push((need, 0)),
                    Some(need) => {
                        if is_open[need] {
                            low[id] = low[id].min(index[need]);
                        }
                    }
                    None => {
                        path.pop();
                        if let Some((parent, _)) = path.last() {
                            low[*parent] = low[*parent].min(low[id]);
                        }
                        if low[id] == index[id] {
                            let start = open.iter().rposition(|known| *known == id).unwrap_or(0);
                            let group = open.split_off(start);
                            group.iter().for_each(|id| is_open[*id] = false);
                            groups.push(group);
                        }
                    }
                }
            }
        }
        groups
    }

    /// Removes nodes that scripts cannot reach and that nobody will hear.
    fn sweep(&mut self) {
        self.since_sweep = 0;
        self.needs_sweep = false;
        let released = std::mem::take(&mut *self.released.lock().unwrap_or_else(PoisonError::into_inner));
        for id in released {
            self.node_mut(id).is_handled = false;
        }
        let is_kept = |id: NodeId, node: &Node| {
            id == DESTINATION
                || id == LISTENER
                || node.is_handled
                || node.processor.schedule().is_some_and(|schedule| schedule.is_pending())
                || matches!(&node.processor, Processor::Worklet(worklet) if worklet.is_source())
        };
        // Scripts may do something with what they get even if nobody hears it.
        let listens = |node: &Node| {
            matches!(&node.processor, Processor::Worklet(worklet) if worklet.is_alive())
                && node.sources[..node.inputs.len()].iter().any(|sources| !sources.is_empty())
        };
        let nodes = || self.nodes.iter().enumerate().filter_map(|(id, node)| Some((id, node.as_ref()?)));
        let roots: Vec<NodeId> = nodes().filter(|(id, node)| is_kept(*id, node)).map(|(id, _)| id).collect();
        let tails = nodes().filter(|(_, node)| node.activity.has_tail).map(|(id, _)| id);
        // What may get a sound, and what it is good for.
        let fed = self.reach(roots.iter().copied().chain(tails).collect(), |node, next| {
            next.extend(node.targets.iter().map(|link| link.to));
        });
        let listeners = nodes().filter(|(_, node)| listens(node)).map(|(id, _)| id);
        let heard = self.reach(roots.iter().copied().chain(listeners).collect(), |node, next| {
            next.extend(node.sources.iter().flatten().map(|link| link.from));
        });
        let mut is_root = vec![false; self.nodes.len()];
        roots.iter().for_each(|id| is_root[*id] = true);
        for id in 0..self.nodes.len() {
            if !is_root[id] && !(fed[id] && heard[id]) {
                self.remove(id);
            }
        }
    }

    fn reach(&self, mut next: Vec<NodeId>, follow: impl Fn(&Node, &mut Vec<NodeId>)) -> Vec<bool> {
        let mut found = vec![false; self.nodes.len()];
        while let Some(id) = next.pop() {
            if !std::mem::replace(&mut found[id], true) {
                follow(self.node(id), &mut next);
            }
        }
        found
    }

    fn remove(&mut self, id: NodeId) {
        let Some(node) = self.nodes[id].take() else { return };
        for link in node.targets.iter().chain(node.sources.iter().flatten()) {
            self.links.remove(link);
            // The other end may be the same node, or one that is gone too.
            if let Some(source) = &mut self.nodes[link.from] {
                source.targets.retain(|known| known != link);
            }
            if let Some(target) = &mut self.nodes[link.to] {
                target.sources[link.port].retain(|known| known != link);
            }
        }
        self.block_bytes -= node.block_bytes;
        self.free.push(id);
        self.order = None;
    }

    /// How many nodes there are besides the destination and listener.
    pub fn len(&self) -> usize {
        self.nodes.len() - self.free.len() - 2
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Looks for nodes that nobody needs at once, for tests.
    pub fn collect(&mut self) {
        self.sweep();
    }
}

#[cfg(test)]
mod tests;
