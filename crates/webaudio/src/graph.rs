//! The audio graph: nodes, their connections, parameters, and the rendering of
//! one quantum after another: <https://webaudio.github.io/web-audio-api/#rendering-a-graph>

use crate::block::{
    AudioBlock, ChannelCountMode, ChannelInterpretation, QUANTUM, downmix_mono_into, mix_into,
};
use crate::buffer::MAX_CHANNELS;
use crate::error::{Fault, Result};
use crate::param::{AutomationRate, Param};

pub type NodeId = usize;
pub type ParamIndex = usize;

/// The sample rate of a context that does not ask for one.
pub const DEFAULT_SAMPLE_RATE: f32 = 44_100.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OscillatorType {
    Sine,
    Square,
    Sawtooth,
    Triangle,
    Custom,
}

impl OscillatorType {
    pub fn name(self) -> &'static str {
        match self {
            Self::Sine => "sine",
            Self::Square => "square",
            Self::Sawtooth => "sawtooth",
            Self::Triangle => "triangle",
            Self::Custom => "custom",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "sine" => Some(Self::Sine),
            "square" => Some(Self::Square),
            "sawtooth" => Some(Self::Sawtooth),
            "triangle" => Some(Self::Triangle),
            "custom" => Some(Self::Custom),
            _ => None,
        }
    }
}

/// How an `AudioScheduledSourceNode` is playing: §1.7.
#[derive(Clone, Debug)]
struct Source {
    started: bool,
    start_time: f64,
    stop_time: f64,
    ended: bool,
}

impl Default for Source {
    fn default() -> Self {
        Self { started: false, start_time: 0.0, stop_time: f64::INFINITY, ended: false }
    }
}

#[derive(Clone, Debug)]
enum Kind {
    Destination { fixed_channels: Option<u32>, max_channels: u32 },
    Gain,
    ConstantSource(Source),
}

#[derive(Clone, Copy, Debug)]
struct Connection {
    from: NodeId,
    output: usize,
}

#[derive(Clone, Debug)]
struct Node {
    kind: Kind,
    channel_count: u32,
    mode: ChannelCountMode,
    interpretation: ChannelInterpretation,
    params: Vec<Param>,
    /// Connections into each input.
    incoming: Vec<Vec<Connection>>,
    /// Connections into each parameter.
    param_incoming: Vec<Vec<Connection>>,
    /// What the node wrote in the last rendered quantum.
    output: AudioBlock,
    out_channels: usize,
}

impl Node {
    fn inputs(&self) -> usize {
        self.incoming.len()
    }

    fn outputs(&self) -> usize {
        1
    }
}

/// A graph of nodes, for one context. It knows no scripts and no sound card.
#[derive(Clone, Debug)]
pub struct Graph {
    sample_rate: f32,
    nodes: Vec<Node>,
    destination: NodeId,
    order: Vec<NodeId>,
    cycles: Vec<bool>,
    order_valid: bool,
    frame: u64,
    param_in: Vec<f32>,
    input_block: AudioBlock,
    ended_queue: Vec<NodeId>,
}

impl Graph {
    /// A graph whose destination has `channels` channels and is the output of
    /// an `OfflineAudioContext`.
    pub fn new_offline(channels: usize, sample_rate: f32) -> Result<Self> {
        if channels == 0 || channels > MAX_CHANNELS {
            return Err(Fault::not_supported("The number of channels is not supported"));
        }
        if !sample_rate.is_finite()
            || !(crate::buffer::MIN_SAMPLE_RATE..=crate::buffer::MAX_SAMPLE_RATE).contains(&sample_rate)
        {
            return Err(Fault::not_supported("The sample rate is not supported"));
        }
        let destination = Node {
            kind: Kind::Destination { fixed_channels: Some(channels as u32), max_channels: channels as u32 },
            channel_count: channels as u32,
            mode: ChannelCountMode::Explicit,
            interpretation: ChannelInterpretation::Speakers,
            params: Vec::new(),
            incoming: vec![Vec::new()],
            param_incoming: Vec::new(),
            output: AudioBlock::new(channels),
            out_channels: channels,
        };
        Ok(Self {
            sample_rate,
            nodes: vec![destination],
            destination: 0,
            order: Vec::new(),
            cycles: Vec::new(),
            order_valid: false,
            frame: 0,
            param_in: vec![0.0; QUANTUM],
            input_block: AudioBlock::new(1),
            ended_queue: Vec::new(),
        })
    }

    pub fn sample_rate(&self) -> f32 {
        self.sample_rate
    }

    pub fn destination(&self) -> NodeId {
        self.destination
    }

    pub fn current_frame(&self) -> u64 {
        self.frame
    }

    pub fn current_time(&self) -> f64 {
        self.frame as f64 / f64::from(self.sample_rate)
    }

    /// Adds a node to the graph.
    fn add(&mut self, kind: Kind, params: Vec<Param>) -> NodeId {
        let (inputs, channel_count, mode, interpretation) = match &kind {
            Kind::Destination { .. } => (1, 2, ChannelCountMode::Explicit, ChannelInterpretation::Speakers),
            Kind::Gain => (1, 2, ChannelCountMode::Max, ChannelInterpretation::Speakers),
            Kind::ConstantSource(_) => (0, 2, ChannelCountMode::Max, ChannelInterpretation::Speakers),
        };
        let node = Node {
            kind,
            channel_count,
            mode,
            interpretation,
            params,
            incoming: vec![Vec::new(); inputs],
            param_incoming: Vec::new(),
            output: AudioBlock::new(1),
            out_channels: 1,
        };
        let id = self.nodes.len();
        self.nodes.push(node);
        self.order_valid = false;
        id
    }

    fn add_with_params(&mut self, kind: Kind, params: Vec<Param>) -> NodeId {
        let count = params.len();
        let id = self.add(kind, params);
        if let Some(node) = self.nodes.get_mut(id) {
            node.param_incoming = vec![Vec::new(); count];
        }
        id
    }

    pub fn create_gain(&mut self, gain: f32) -> NodeId {
        let param = Param::new(gain, -f32::MAX, f32::MAX, AutomationRate::ARate);
        self.add_with_params(Kind::Gain, vec![param])
    }

    pub fn create_constant_source(&mut self, offset: f32) -> NodeId {
        let param = Param::new(offset, -f32::MAX, f32::MAX, AutomationRate::ARate);
        self.add_with_params(Kind::ConstantSource(Source::default()), vec![param])
    }

    fn node(&self, id: NodeId) -> Result<&Node> {
        self.nodes.get(id).ok_or_else(|| Fault::invalid_access("The node does not exist"))
    }

    fn node_mut(&mut self, id: NodeId) -> Result<&mut Node> {
        self.nodes.get_mut(id).ok_or_else(|| Fault::invalid_access("The node does not exist"))
    }

    pub fn is_source(&self, id: NodeId) -> bool {
        matches!(self.node(id), Ok(node) if matches!(node.kind, Kind::ConstantSource(_)))
    }

    // AudioNode attributes, §1.5.4.

    pub fn number_of_inputs(&self, id: NodeId) -> u32 {
        self.node(id).map_or(0, |node| node.inputs() as u32)
    }

    pub fn number_of_outputs(&self, id: NodeId) -> u32 {
        self.node(id).map_or(0, |node| node.outputs() as u32)
    }

    pub fn max_channel_count(&self, id: NodeId) -> u32 {
        match self.node(id).map(|node| &node.kind) {
            Ok(Kind::Destination { max_channels, .. }) => *max_channels,
            _ => 0,
        }
    }

    pub fn channel_count(&self, id: NodeId) -> u32 {
        self.node(id).map_or(0, |node| node.channel_count)
    }

    pub fn channel_count_mode(&self, id: NodeId) -> ChannelCountMode {
        self.node(id).map_or(ChannelCountMode::Max, |node| node.mode)
    }

    pub fn channel_interpretation(&self, id: NodeId) -> ChannelInterpretation {
        self.node(id).map_or(ChannelInterpretation::Speakers, |node| node.interpretation)
    }

    pub fn set_channel_count(&mut self, id: NodeId, count: u32) -> Result<()> {
        let node = self.node_mut(id)?;
        if let Kind::Destination { fixed_channels: Some(fixed), .. } = node.kind
            && count != fixed
        {
            return Err(Fault::not_supported("The destination's channel count cannot be changed"));
        }
        if count == 0 || count as usize > MAX_CHANNELS {
            return Err(Fault::not_supported("The channel count is not supported"));
        }
        node.channel_count = count;
        Ok(())
    }

    pub fn set_channel_count_mode(&mut self, id: NodeId, mode: ChannelCountMode) -> Result<()> {
        let node = self.node_mut(id)?;
        if let Kind::Destination { fixed_channels: Some(_), .. } = node.kind
            && mode != ChannelCountMode::Explicit
        {
            return Err(Fault::invalid_state("The destination's channel count mode cannot be changed"));
        }
        node.mode = mode;
        Ok(())
    }

    pub fn set_channel_interpretation(
        &mut self,
        id: NodeId,
        interpretation: ChannelInterpretation,
    ) -> Result<()> {
        self.node_mut(id)?.interpretation = interpretation;
        Ok(())
    }

    // Connections, §1.5.5.

    pub fn connect(
        &mut self,
        source: NodeId,
        output: usize,
        destination: NodeId,
        input: usize,
    ) -> Result<()> {
        let outputs = self.node(source)?.outputs();
        if output >= outputs {
            return Err(Fault::index_size("The output does not exist"));
        }
        let inputs = self.node(destination)?.inputs();
        if input >= inputs {
            return Err(Fault::index_size("The input does not exist"));
        }
        let incoming = &mut self.node_mut(destination)?.incoming[input];
        if incoming.iter().any(|known| known.from == source && known.output == output) {
            return Ok(());
        }
        incoming.push(Connection { from: source, output });
        self.order_valid = false;
        Ok(())
    }

    pub fn connect_param(
        &mut self,
        source: NodeId,
        output: usize,
        destination: NodeId,
        param: ParamIndex,
    ) -> Result<()> {
        let outputs = self.node(source)?.outputs();
        if output >= outputs {
            return Err(Fault::index_size("The output does not exist"));
        }
        let params = self.node(destination)?.params.len();
        if param >= params {
            return Err(Fault::index_size("The parameter does not exist"));
        }
        let incoming = &mut self.node_mut(destination)?.param_incoming[param];
        if incoming.iter().any(|known| known.from == source && known.output == output) {
            return Ok(());
        }
        incoming.push(Connection { from: source, output });
        self.order_valid = false;
        Ok(())
    }

    pub fn disconnect_all(&mut self, source: NodeId) -> Result<()> {
        self.node(source)?;
        for node in &mut self.nodes {
            for list in node.incoming.iter_mut().chain(node.param_incoming.iter_mut()) {
                list.retain(|known| known.from != source);
            }
        }
        self.order_valid = false;
        Ok(())
    }

    pub fn disconnect_output(&mut self, source: NodeId, output: usize) -> Result<()> {
        let outputs = self.node(source)?.outputs();
        if output >= outputs {
            return Err(Fault::index_size("The output does not exist"));
        }
        for node in &mut self.nodes {
            for list in node.incoming.iter_mut().chain(node.param_incoming.iter_mut()) {
                list.retain(|known| !(known.from == source && known.output == output));
            }
        }
        self.order_valid = false;
        Ok(())
    }

    pub fn disconnect_from_node(
        &mut self,
        source: NodeId,
        destination: NodeId,
        output: Option<usize>,
        input: Option<usize>,
    ) -> Result<()> {
        if let Some(output) = output
            && output >= self.node(source)?.outputs()
        {
            return Err(Fault::index_size("The output does not exist"));
        }
        let inputs = self.node(destination)?.inputs();
        if let Some(input) = input
            && input >= inputs
        {
            return Err(Fault::index_size("The input does not exist"));
        }
        let mut removed = 0;
        for (index, list) in self.node_mut(destination)?.incoming.iter_mut().enumerate() {
            if input.is_some_and(|input| input != index) {
                continue;
            }
            let before = list.len();
            list.retain(|known| known.from != source || output.is_some_and(|output| output != known.output));
            removed += before - list.len();
        }
        if removed == 0 {
            return Err(Fault::invalid_access("There is no such connection"));
        }
        self.order_valid = false;
        Ok(())
    }

    pub fn disconnect_from_param(
        &mut self,
        source: NodeId,
        destination: NodeId,
        param: ParamIndex,
        output: Option<usize>,
    ) -> Result<()> {
        if let Some(output) = output
            && output >= self.node(source)?.outputs()
        {
            return Err(Fault::index_size("The output does not exist"));
        }
        let node = self.node_mut(destination)?;
        let Some(list) = node.param_incoming.get_mut(param) else {
            return Err(Fault::index_size("The parameter does not exist"));
        };
        let before = list.len();
        list.retain(|known| known.from != source || output.is_some_and(|output| output != known.output));
        if list.len() == before {
            return Err(Fault::invalid_access("There is no such connection"));
        }
        self.order_valid = false;
        Ok(())
    }

    // Sources, §1.7.

    pub fn start_source(&mut self, node: NodeId, when: f64) -> Result<()> {
        if !when.is_finite() || when < 0.0 {
            return Err(Fault::range("The start time must be finite and not negative"));
        }
        let now = self.current_time();
        let when = when.max(now);
        let node = self.node_mut(node)?;
        match &mut node.kind {
            Kind::ConstantSource(source) => {
                if source.started {
                    return Err(Fault::invalid_state("The source has already started"));
                }
                source.started = true;
                source.start_time = when;
                Ok(())
            }
            _ => Err(Fault::invalid_state("This node is not a source")),
        }
    }

    pub fn stop_source(&mut self, node: NodeId, when: f64) -> Result<()> {
        if !when.is_finite() || when < 0.0 {
            return Err(Fault::range("The stop time must be finite and not negative"));
        }
        let now = self.current_time();
        let when = when.max(now);
        let node = self.node_mut(node)?;
        match &mut node.kind {
            Kind::ConstantSource(source) => {
                if !source.started {
                    return Err(Fault::invalid_state("The source has not started"));
                }
                if !source.ended {
                    source.stop_time = when;
                }
                Ok(())
            }
            _ => Err(Fault::invalid_state("This node is not a source")),
        }
    }

    pub fn is_ended(&self, node: NodeId) -> bool {
        match self.node(node).map(|node| &node.kind) {
            Ok(Kind::ConstantSource(source)) => source.ended,
            _ => true,
        }
    }

    /// The sources that stopped since this was last asked.
    pub fn take_ended(&mut self) -> Vec<NodeId> {
        std::mem::take(&mut self.ended_queue)
    }

    // AudioParam, §1.6.

    fn param(&self, node: NodeId, index: ParamIndex) -> Result<&Param> {
        self.node(node)?
            .params
            .get(index)
            .ok_or_else(|| Fault::invalid_access("The parameter does not exist"))
    }

    fn param_mut(&mut self, node: NodeId, index: ParamIndex) -> Result<&mut Param> {
        self.node_mut(node)?
            .params
            .get_mut(index)
            .ok_or_else(|| Fault::invalid_access("The parameter does not exist"))
    }

    pub fn param_default_value(&self, node: NodeId, index: ParamIndex) -> f32 {
        self.param(node, index).map_or(0.0, Param::default_value)
    }

    pub fn param_min_value(&self, node: NodeId, index: ParamIndex) -> f32 {
        self.param(node, index).map_or(0.0, Param::min_value)
    }

    pub fn param_max_value(&self, node: NodeId, index: ParamIndex) -> f32 {
        self.param(node, index).map_or(0.0, Param::max_value)
    }

    pub fn param_automation_rate(&self, node: NodeId, index: ParamIndex) -> AutomationRate {
        self.param(node, index).map_or(AutomationRate::ARate, Param::rate)
    }

    pub fn set_param_automation_rate(
        &mut self,
        node: NodeId,
        index: ParamIndex,
        rate: AutomationRate,
    ) -> Result<()> {
        self.param_mut(node, index)?.set_rate(rate)
    }

    pub fn param_value(&self, node: NodeId, index: ParamIndex) -> f32 {
        self.param(node, index).map_or(0.0, Param::value)
    }

    pub fn set_param_value(&mut self, node: NodeId, index: ParamIndex, value: f32) -> Result<()> {
        let now = self.current_time();
        self.param_mut(node, index)?.set_value(value, now)
    }

    pub fn set_param_value_at_time(
        &mut self,
        node: NodeId,
        index: ParamIndex,
        value: f32,
        start_time: f64,
    ) -> Result<()> {
        let now = self.current_time();
        self.param_mut(node, index)?.set_value_at_time(value, start_time, now)
    }

    pub fn linear_ramp_param_to_value_at_time(
        &mut self,
        node: NodeId,
        index: ParamIndex,
        value: f32,
        end_time: f64,
    ) -> Result<()> {
        let now = self.current_time();
        self.param_mut(node, index)?.linear_ramp_to_value_at_time(value, end_time, now)
    }

    pub fn exponential_ramp_param_to_value_at_time(
        &mut self,
        node: NodeId,
        index: ParamIndex,
        value: f32,
        end_time: f64,
    ) -> Result<()> {
        let now = self.current_time();
        self.param_mut(node, index)?.exponential_ramp_to_value_at_time(value, end_time, now)
    }

    pub fn set_param_target_at_time(
        &mut self,
        node: NodeId,
        index: ParamIndex,
        target: f32,
        start_time: f64,
        time_constant: f32,
    ) -> Result<()> {
        let now = self.current_time();
        self.param_mut(node, index)?.set_target_at_time(target, start_time, time_constant, now)
    }

    pub fn set_param_value_curve_at_time(
        &mut self,
        node: NodeId,
        index: ParamIndex,
        values: Vec<f32>,
        start_time: f64,
        duration: f64,
    ) -> Result<()> {
        let now = self.current_time();
        self.param_mut(node, index)?.set_value_curve_at_time(values, start_time, duration, now)
    }

    pub fn cancel_scheduled_param_values(
        &mut self,
        node: NodeId,
        index: ParamIndex,
        cancel_time: f64,
    ) -> Result<()> {
        let now = self.current_time();
        self.param_mut(node, index)?.cancel_scheduled_values(cancel_time, now)
    }

    pub fn cancel_and_hold_param_at_time(
        &mut self,
        node: NodeId,
        index: ParamIndex,
        cancel_time: f64,
    ) -> Result<()> {
        let now = self.current_time();
        self.param_mut(node, index)?.cancel_and_hold_at_time(cancel_time, now)
    }

    // Rendering.

    /// Orders the nodes that do something before those that take their output.
    fn rebuild_order(&mut self) {
        let count = self.nodes.len();
        let mut edges: Vec<Vec<usize>> = vec![Vec::new(); count];
        for (to, node) in self.nodes.iter().enumerate() {
            for list in node.incoming.iter().chain(node.param_incoming.iter()) {
                for connection in list {
                    if connection.from < count {
                        edges[connection.from].push(to);
                    }
                }
            }
        }
        // A node in a cycle is muted; §2.6 Rendering an Audio Graph.
        let mut cycles = vec![false; count];
        for start in 0..count {
            let mut seen = vec![false; count];
            let mut stack = edges[start].clone();
            while let Some(next) = stack.pop() {
                if next == start {
                    cycles[start] = true;
                    break;
                }
                if !seen[next] {
                    seen[next] = true;
                    stack.extend(edges[next].iter().copied());
                }
            }
        }
        let mut indegree = vec![0usize; count];
        for (from, list) in edges.iter().enumerate() {
            if cycles[from] {
                continue;
            }
            for &to in list {
                if !cycles[to] {
                    indegree[to] += 1;
                }
            }
        }
        let mut queue: Vec<usize> = (0..count).filter(|id| !cycles[*id] && indegree[*id] == 0).collect();
        let mut order = Vec::with_capacity(count);
        let mut next = 0;
        while next < queue.len() {
            let id = queue[next];
            next += 1;
            order.push(id);
            for &to in &edges[id] {
                if cycles[to] {
                    continue;
                }
                indegree[to] -= 1;
                if indegree[to] == 0 {
                    queue.push(to);
                }
            }
        }
        self.order = order;
        self.cycles = cycles;
        self.order_valid = true;
    }

    /// How many channels an input of a node has, §1.5.4.
    fn input_channels(nodes: &[Node], id: NodeId, input: usize) -> usize {
        let Some(node) = nodes.get(id) else { return 1 };
        let connections = node.incoming.get(input).map_or(&[][..], Vec::as_slice);
        match node.mode {
            ChannelCountMode::Explicit => node.channel_count as usize,
            ChannelCountMode::Max | ChannelCountMode::ClampedMax => {
                let most = connections
                    .iter()
                    .filter_map(|connection| nodes.get(connection.from))
                    .map(|source| source.out_channels)
                    .max()
                    .unwrap_or(1);
                if node.mode == ChannelCountMode::ClampedMax {
                    most.min(node.channel_count as usize)
                } else {
                    most
                }
            }
        }
    }

    /// Renders the next [`QUANTUM`] frames into the destination's output.
    pub fn render_quantum(&mut self) {
        if !self.order_valid {
            self.rebuild_order();
        }
        let frame = self.frame;
        let Graph { nodes, order, cycles, param_in, input_block, sample_rate, ended_queue, .. } = self;
        param_in.resize(QUANTUM, 0.0);
        // Nodes in cycles output one channel of silence.
        for (index, node) in nodes.iter_mut().enumerate() {
            if cycles.get(index).copied().unwrap_or(false) {
                node.out_channels = 1;
                node.output.silence(1);
            }
        }
        for &id in order.iter() {
            // Parameters that have signals connected to them sum those first.
            let param_count = nodes[id].params.len();
            for index in 0..param_count {
                param_in.fill(0.0);
                for connection in &nodes[id].param_incoming[index] {
                    if connection.output == 0
                        && let Some(source) = nodes.get(connection.from)
                    {
                        downmix_mono_into(param_in, &source.output);
                    }
                }
                let node = &mut nodes[id];
                node.params[index].compute(frame, *sample_rate, param_in);
            }
            let has_inputs = !nodes[id].incoming.is_empty();
            let mut mixed_channels = 0;
            if has_inputs {
                let channels = Self::input_channels(nodes, id, 0);
                input_block.silence(channels);
                let interpretation = nodes[id].interpretation;
                for connection in &nodes[id].incoming[0] {
                    if connection.output == 0
                        && let Some(source) = nodes.get(connection.from)
                    {
                        mix_into(input_block, &source.output, interpretation);
                    }
                }
                mixed_channels = channels;
            }
            let node = &mut nodes[id];
            match &mut node.kind {
                Kind::Destination { .. } => {
                    let channels = node.channel_count as usize;
                    node.out_channels = channels;
                    node.output.silence(channels);
                    mix_into(&mut node.output, input_block, node.interpretation);
                }
                Kind::Gain => {
                    let channels = mixed_channels.max(1);
                    node.out_channels = channels;
                    node.output.silence(channels);
                    let Node { output, params, .. } = node;
                    let values = params[0].values();
                    let input_channels = input_block.channels();
                    for channel in 0..channels {
                        let out = output.channel_mut(channel);
                        let input = input_block.channel(channel.min(input_channels - 1));
                        for (o, (i, g)) in out.iter_mut().zip(input.iter().zip(values)) {
                            *o = *i * *g;
                        }
                    }
                }
                Kind::ConstantSource(source) => {
                    node.out_channels = 1;
                    node.output.silence(1);
                    let Node { output, params, .. } = node;
                    let values = params[0].values();
                    let out = output.channel_mut(0);
                    let mut ended_now = false;
                    if source.started {
                        let rate = f64::from(*sample_rate);
                        let start = source.start_time;
                        let stop = source.stop_time;
                        for (index, slot) in out.iter_mut().enumerate() {
                            let time = (frame + index as u64) as f64 / rate;
                            *slot = if time >= start && time < stop { values[index] } else { 0.0 };
                        }
                        let last_time = (frame + (QUANTUM - 1) as u64) as f64 / rate;
                        if !source.ended && stop <= last_time {
                            source.ended = true;
                            ended_now = true;
                        }
                    }
                    if ended_now {
                        ended_queue.push(id);
                    }
                }
            }
        }
        self.frame = frame + QUANTUM as u64;
    }

    /// What the destination rendered in the last quantum.
    pub fn destination_output(&self) -> &AudioBlock {
        &self.nodes[self.destination].output
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Kind as ErrorKind;

    fn render(graph: &mut Graph, frames: usize) -> Vec<Vec<f32>> {
        let channels = graph.nodes[graph.destination].channel_count as usize;
        let mut out = vec![Vec::with_capacity(frames); channels];
        let mut done = 0;
        while done < frames {
            graph.render_quantum();
            let block = graph.destination_output();
            let take = (frames - done).min(QUANTUM);
            for (channel, into) in out.iter_mut().enumerate() {
                into.extend_from_slice(&block.channel(channel)[..take]);
            }
            done += take;
        }
        out
    }

    #[test]
    fn a_gain_changes_what_passes_through_it() {
        let mut graph = Graph::new_offline(1, 44_100.0).unwrap();
        let source = graph.create_constant_source(0.5);
        let gain = graph.create_gain(0.25);
        let destination = graph.destination();
        graph.connect(source, 0, gain, 0).unwrap();
        graph.connect(gain, 0, destination, 0).unwrap();
        graph.start_source(source, 0.0).unwrap();
        let out = render(&mut graph, 256);
        assert!(out[0].iter().all(|sample| (*sample - 0.125).abs() < 1e-6));
    }

    #[test]
    fn gain_is_a_rate_and_can_be_driven_by_a_source() {
        let mut graph = Graph::new_offline(1, 8000.0).unwrap();
        let sound = graph.create_constant_source(1.0);
        let control = graph.create_constant_source(0.5);
        let gain = graph.create_gain(1.0);
        let destination = graph.destination();
        graph.connect(sound, 0, gain, 0).unwrap();
        graph.connect(gain, 0, destination, 0).unwrap();
        graph.connect_param(control, 0, gain, 0).unwrap();
        graph.start_source(sound, 0.0).unwrap();
        graph.start_source(control, 0.0).unwrap();
        let out = render(&mut graph, 128);
        assert!(out[0].iter().all(|sample| (*sample - 1.5).abs() < 1e-6));
    }

    #[test]
    fn a_source_scheduled_later_starts_there() {
        let mut graph = Graph::new_offline(1, 8000.0).unwrap();
        let source = graph.create_constant_source(1.0);
        let destination = graph.destination();
        graph.connect(source, 0, destination, 0).unwrap();
        graph.start_source(source, 0.01).unwrap();
        let out = render(&mut graph, 256);
        assert!(out[0][..80].iter().all(|sample| *sample == 0.0));
        assert!(out[0][80..].iter().all(|sample| (*sample - 1.0).abs() < 1e-6));
    }

    #[test]
    fn a_source_stops_and_says_so() {
        let mut graph = Graph::new_offline(1, 8000.0).unwrap();
        let source = graph.create_constant_source(1.0);
        let destination = graph.destination();
        graph.connect(source, 0, destination, 0).unwrap();
        graph.start_source(source, 0.0).unwrap();
        graph.stop_source(source, 0.005).unwrap();
        let out = render(&mut graph, 128);
        assert!(out[0][..40].iter().all(|sample| (*sample - 1.0).abs() < 1e-6));
        assert!(out[0][40..].iter().all(|sample| *sample == 0.0));
        assert_eq!(graph.take_ended(), vec![source]);
        assert!(graph.is_ended(source));
        assert!(graph.take_ended().is_empty());
    }

    #[test]
    fn starting_twice_is_refused_and_stopping_before_start_too() {
        let mut graph = Graph::new_offline(1, 44_100.0).unwrap();
        let source = graph.create_constant_source(1.0);
        assert_eq!(graph.stop_source(source, 0.0).unwrap_err().kind, ErrorKind::InvalidState);
        graph.start_source(source, 0.0).unwrap();
        assert_eq!(graph.start_source(source, 0.0).unwrap_err().kind, ErrorKind::InvalidState);
        assert_eq!(graph.start_source(source, -1.0).unwrap_err().kind, ErrorKind::Range);
        assert_eq!(graph.start_source(source, f64::NAN).unwrap_err().kind, ErrorKind::Range);
    }

    #[test]
    fn a_cycle_is_muted_and_the_rest_still_renders() {
        let mut graph = Graph::new_offline(1, 8000.0).unwrap();
        let a = graph.create_gain(1.0);
        let b = graph.create_gain(1.0);
        let sound = graph.create_constant_source(1.0);
        let destination = graph.destination();
        graph.connect(a, 0, b, 0).unwrap();
        graph.connect(b, 0, a, 0).unwrap();
        graph.connect(sound, 0, destination, 0).unwrap();
        graph.connect(a, 0, destination, 0).unwrap();
        graph.start_source(sound, 0.0).unwrap();
        let out = render(&mut graph, 128);
        assert!(out[0].iter().all(|sample| (*sample - 1.0).abs() < 1e-6));
    }

    #[test]
    fn the_destination_of_an_offline_context_keeps_its_channels() {
        let mut graph = Graph::new_offline(2, 44_100.0).unwrap();
        let destination = graph.destination();
        assert_eq!(graph.channel_count(destination), 2);
        assert_eq!(graph.max_channel_count(destination), 2);
        assert_eq!(graph.set_channel_count(destination, 1).unwrap_err().kind, ErrorKind::NotSupported);
        assert_eq!(graph.set_channel_count(destination, 2).unwrap(), ());
        assert_eq!(
            graph.set_channel_count_mode(destination, ChannelCountMode::Max).unwrap_err().kind,
            ErrorKind::InvalidState
        );
    }

    #[test]
    fn connecting_twice_makes_one_connection() {
        let mut graph = Graph::new_offline(1, 8000.0).unwrap();
        let source = graph.create_constant_source(1.0);
        let destination = graph.destination();
        graph.connect(source, 0, destination, 0).unwrap();
        graph.connect(source, 0, destination, 0).unwrap();
        graph.start_source(source, 0.0).unwrap();
        let out = render(&mut graph, 128);
        assert!(out[0].iter().all(|sample| (*sample - 1.0).abs() < 1e-6));
        graph.disconnect_from_node(source, destination, None, None).unwrap();
        assert_eq!(
            graph.disconnect_from_node(source, destination, None, None).unwrap_err().kind,
            ErrorKind::InvalidAccess
        );
    }

    #[test]
    fn disconnecting_checks_what_is_connected() {
        let mut graph = Graph::new_offline(1, 8000.0).unwrap();
        let source = graph.create_constant_source(1.0);
        let destination = graph.destination();
        graph.connect(source, 0, destination, 0).unwrap();
        assert_eq!(graph.disconnect_output(source, 1).unwrap_err().kind, ErrorKind::IndexSize);
        assert_eq!(
            graph.disconnect_from_node(source, destination, Some(1), None).unwrap_err().kind,
            ErrorKind::IndexSize
        );
        assert_eq!(
            graph.disconnect_from_node(source, destination, Some(0), Some(1)).unwrap_err().kind,
            ErrorKind::IndexSize
        );
        graph.disconnect_output(source, 0).unwrap();
        assert_eq!(graph.disconnect_output(source, 0).unwrap(), ());
    }

    #[test]
    fn channels_change_as_the_graph_says() {
        let mut graph = Graph::new_offline(2, 8000.0).unwrap();
        let source = graph.create_constant_source(1.0);
        let gain = graph.create_gain(1.0);
        let destination = graph.destination();
        graph.connect(source, 0, gain, 0).unwrap();
        graph.connect(gain, 0, destination, 0).unwrap();
        graph.start_source(source, 0.0).unwrap();
        graph.set_channel_count(gain, 1).unwrap();
        graph.set_channel_count_mode(gain, ChannelCountMode::Explicit).unwrap();
        let out = render(&mut graph, 128);
        assert!(out[0].iter().all(|sample| (*sample - 1.0).abs() < 1e-6));
        assert!(out[1].iter().all(|sample| (*sample - 1.0).abs() < 1e-6));
    }
}
