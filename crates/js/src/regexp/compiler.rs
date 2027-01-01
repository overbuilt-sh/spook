//! Regular expression syntax tree to instructions.

use super::parser::{Flags, Node, Pattern};
use super::set::{self, CharSet};

/// A set with a bitmap for the most common characters.
#[derive(Clone, Debug)]
pub struct FastSet {
    low: [u64; 4],
    set: CharSet,
}

impl FastSet {
    fn new(set: CharSet) -> Self {
        let mut low = [0u64; 4];
        for c in 0..256u32 {
            if set.contains(c) {
                low[c as usize / 64] |= 1 << (c % 64);
            }
        }
        Self { low, set }
    }

    #[inline(always)]
    pub fn contains(&self, c: u32) -> bool {
        if c < 256 { self.low[c as usize / 64] >> (c % 64) & 1 == 1 } else { self.set.contains(c) }
    }
}

/// What the first characters of a match have to be, to find where one can start
/// with a look at each character of a text. This is the shift-and algorithm.
#[derive(Clone, Debug)]
pub struct Starts {
    /// At which places each character below 256 can be, as bits.
    places: Box<[u8; 256]>,
    /// The bit of the last place.
    last: u8,
}

impl Starts {
    const MOST: usize = 4;

    fn new(node: &Node) -> Option<Self> {
        let mut sets = Vec::new();
        prefix(node, &mut sets);
        sets.truncate(Self::MOST);
        let last = 1 << sets.len().checked_sub(1)?;
        let mut places = Box::new([0; 256]);
        for (at, set) in sets.iter().enumerate() {
            for (start, end) in set.ranges().iter().filter(|(start, _)| *start < 256) {
                places[*start as usize..=(*end).min(255) as usize].iter_mut().for_each(|own| *own |= 1 << at);
            }
        }
        Some(Self { places, last })
    }

    /// The first place from `start` on where a match is possible.
    pub fn find(&self, text: &[u8], start: usize) -> Option<usize> {
        let mut state = 0;
        let found = text.get(start..)?.iter().position(|c| {
            state = (state << 1 | 1) & self.places[usize::from(*c)];
            state & self.last != 0
        })?;
        Some(start + found - self.last.trailing_zeros() as usize)
    }
}

/// Adds the sets that the first characters of a match are in, one by one.
/// Returns whether all matches are just as long as that.
fn prefix(node: &Node, sets: &mut Vec<CharSet>) -> bool {
    match node {
        Node::Set(set) => sets.push(set.clone()),
        // Assertions only restrict the characters around them further.
        Node::Empty
        | Node::LineStart { .. }
        | Node::LineEnd { .. }
        | Node::WordBoundary { .. }
        | Node::Look { .. } => {}
        Node::Sequence(nodes) => {
            return nodes.iter().all(|node| prefix(node, sets) && sets.len() < Starts::MOST);
        }
        Node::Choice(nodes) => {
            let mut all: Option<Vec<CharSet>> = None;
            let mut is_whole = true;
            for node in nodes {
                let mut own = Vec::new();
                is_whole &= prefix(node, &mut own);
                let Some(all) = &mut all else {
                    all = Some(own);
                    continue;
                };
                is_whole &= all.len() == own.len();
                all.truncate(own.len());
                all.iter_mut().zip(&own).for_each(|(all, own)| all.union(own));
            }
            sets.extend(all.unwrap_or_default());
            return is_whole;
        }
        Node::Capture(node, _) => return prefix(node, sets),
        Node::Repeat { node, min, max, .. } => {
            for _ in 0..*min {
                if !prefix(node, sets) || sets.len() >= Starts::MOST {
                    return false;
                }
            }
            return min == max;
        }
        Node::BackReference { .. } | Node::NamedReference { .. } => return false,
    }
    true
}

/// Instructions of the backtracking matcher. Targets are instruction indices.
#[derive(Clone, Debug)]
pub enum Inst {
    /// One character, moving forwards or backwards.
    Char {
        c: u32,
        back: bool,
    },
    Set {
        set: u32,
        back: bool,
    },
    /// Up to `max` characters of a set, giving some back when needed.
    SetRun {
        set: u32,
        min: u32,
        max: u32,
        greedy: bool,
        back: bool,
    },
    Jump(u32),
    /// Tries `first`, then `second`.
    Split {
        first: u32,
        second: u32,
    },
    /// Remembers the position in a register.
    Save(u32),
    /// Forgets the captures of groups in a range.
    ResetGroups {
        first: u32,
        end: u32,
    },
    SetCounter(u32),
    /// Decides whether to go round again, into the next instruction, or to `exit`.
    Loop {
        counter: u32,
        min: u32,
        max: u32,
        greedy: bool,
        exit: u32,
    },
    /// Fails if an optional round matched nothing. The position register is `counter + 1`.
    CheckProgress {
        counter: u32,
        min: u32,
    },
    BackReference {
        groups: u32,
        ignore_case: bool,
        back: bool,
    },
    LineStart {
        multiline: bool,
    },
    LineEnd {
        multiline: bool,
    },
    WordBoundary {
        negate: bool,
        set: u32,
    },
    /// Matches the following instructions up to `LookEnd` in place, then goes to `end`.
    Look {
        negate: bool,
        end: u32,
    },
    LookEnd,
    Match,
}

/// A compiled regular expression.
#[derive(Clone, Debug)]
pub struct Program {
    pub(crate) insts: Vec<Inst>,
    pub(crate) sets: Vec<FastSet>,
    pub(crate) references: Vec<Vec<u32>>,
    pub(crate) flags: Flags,
    pub(crate) group_count: usize,
    pub(crate) register_count: usize,
    /// Names in order of appearance with the groups they stand for, as text that
    /// other threads can use.
    pub(crate) names: Vec<(Box<[u16]>, Vec<u32>)>,
    /// What a match has to start with, if that is known.
    pub(crate) first: Option<FastSet>,
    /// More about that, for texts of small characters.
    pub(crate) starts: Option<Starts>,
}

const MAX_INSTRUCTIONS: usize = 1 << 22;

struct Compiler {
    program: Program,
    set_index: Vec<(CharSet, u32)>,
}

pub fn compile(pattern: &Pattern, flags: Flags) -> Result<Program, String> {
    let names = pattern.names.iter().map(|(name, groups)| {
        let mut text = crate::string::StringBuilder::new();
        name.iter().for_each(|p| text.push_code_point(*p));
        (text.finish().to_units().into(), groups.clone())
    });
    let group_count = pattern.group_count as usize;
    let program = Program {
        insts: Vec::new(),
        sets: Vec::new(),
        references: Vec::new(),
        flags,
        group_count,
        // The matcher knows group 0 from the match bounds. Only captures need
        // group-indexed registers; loops allocate their counters separately.
        register_count: if group_count == 1 { 0 } else { group_count * 2 },
        names: names.collect(),
        first: first_set(&pattern.node).map(FastSet::new),
        starts: Starts::new(&pattern.node),
    };
    let mut compiler = Compiler { program, set_index: Vec::new() };
    compiler.node(&pattern.node, false)?;
    compiler.program.insts.push(Inst::Match);
    Ok(compiler.program)
}

/// The characters a match can start with, or `None` if it can be empty or is
/// not worth knowing.
fn first_set(node: &Node) -> Option<CharSet> {
    match node {
        Node::Set(set) => Some(set.clone()),
        Node::Sequence(nodes) => {
            let mut result = CharSet::default();
            for node in nodes {
                match node {
                    // Assertions only restrict what follows further.
                    Node::LineStart { .. }
                    | Node::WordBoundary { .. }
                    | Node::Look { .. }
                    | Node::LineEnd { .. }
                    | Node::Empty => {}
                    Node::Repeat { node, min: 0, .. } => result.union(&first_set(node)?),
                    node => {
                        result.union(&first_set(node)?);
                        return Some(result);
                    }
                }
            }
            None
        }
        Node::Choice(nodes) => {
            let mut result = CharSet::default();
            for node in nodes {
                result.union(&first_set(node)?);
            }
            Some(result)
        }
        Node::Capture(node, _) => first_set(node),
        Node::Repeat { node, min: 1.., .. } => first_set(node),
        _ => None,
    }
}

impl Compiler {
    fn emit(&mut self, inst: Inst) -> Result<usize, String> {
        if self.program.insts.len() >= MAX_INSTRUCTIONS {
            return Err("Regular expression too large".to_owned());
        }
        self.program.insts.push(inst);
        Ok(self.program.insts.len() - 1)
    }

    fn here(&self) -> u32 {
        self.program.insts.len() as u32
    }

    fn set(&mut self, set: &CharSet) -> u32 {
        if let Some((_, index)) = self.set_index.iter().rev().take(32).find(|(s, _)| s == set) {
            return *index;
        }
        let index = self.program.sets.len() as u32;
        self.program.sets.push(FastSet::new(set.clone()));
        self.set_index.push((set.clone(), index));
        index
    }

    fn registers(&mut self, count: usize) -> u32 {
        self.program.register_count += count;
        (self.program.register_count - count) as u32
    }

    /// `back` is for lookbehind, which matches from right to left.
    fn node(&mut self, node: &Node, back: bool) -> Result<(), String> {
        match node {
            Node::Empty => {}
            Node::Set(set) => {
                let inst = match set.single() {
                    Some(c) => Inst::Char { c, back },
                    None => Inst::Set { set: self.set(set), back },
                };
                self.emit(inst)?;
            }
            Node::Sequence(nodes) => {
                if back {
                    nodes.iter().rev().try_for_each(|n| self.node(n, back))?;
                } else {
                    nodes.iter().try_for_each(|n| self.node(n, back))?;
                }
            }
            Node::Choice(nodes) => {
                let mut jumps = Vec::new();
                for (index, node) in nodes.iter().enumerate() {
                    if index + 1 == nodes.len() {
                        self.node(node, back)?;
                        break;
                    }
                    let split = self.emit(Inst::Split { first: self.here() + 1, second: 0 })?;
                    self.node(node, back)?;
                    jumps.push(self.emit(Inst::Jump(0))?);
                    let next = self.here();
                    if let Inst::Split { second, .. } = &mut self.program.insts[split] {
                        *second = next;
                    }
                }
                let end = self.here();
                for jump in jumps {
                    self.program.insts[jump] = Inst::Jump(end);
                }
            }
            Node::Capture(node, group) => {
                let (start, end) = (group * 2, group * 2 + 1);
                self.emit(Inst::Save(if back { end } else { start }))?;
                self.node(node, back)?;
                self.emit(Inst::Save(if back { start } else { end }))?;
            }
            Node::BackReference { groups, ignore_case } => {
                self.program.references.push(groups.clone());
                let groups = self.program.references.len() as u32 - 1;
                self.emit(Inst::BackReference { groups, ignore_case: *ignore_case, back })?;
            }
            Node::NamedReference { .. } => {}
            Node::LineStart { multiline } => {
                self.emit(Inst::LineStart { multiline: *multiline })?;
            }
            Node::LineEnd { multiline } => {
                self.emit(Inst::LineEnd { multiline: *multiline })?;
            }
            Node::WordBoundary { negate, ignore_case } => {
                let set = set::word(*ignore_case, self.program.flags.by_code_point());
                let set = self.set(&set);
                self.emit(Inst::WordBoundary { negate: *negate, set })?;
            }
            Node::Look { behind, negate, node } => {
                let look = self.emit(Inst::Look { negate: *negate, end: 0 })?;
                self.node(node, *behind)?;
                self.emit(Inst::LookEnd)?;
                let here = self.here();
                if let Inst::Look { end, .. } = &mut self.program.insts[look] {
                    *end = here;
                }
            }
            Node::Repeat { node, min, max, greedy, first_group, end_group } => {
                self.repeat(node, (*min, *max), *greedy, (*first_group, *end_group), back)?;
            }
        }
        Ok(())
    }

    fn repeat(
        &mut self,
        node: &Node,
        (min, max): (u32, u32),
        greedy: bool,
        (first, end): (u32, u32),
        back: bool,
    ) -> Result<(), String> {
        if max == 0 {
            return Ok(());
        }
        if let Node::Set(set) = node {
            let set = self.set(set);
            self.emit(Inst::SetRun { set, min, max, greedy, back })?;
            return Ok(());
        }
        let counter = self.registers(2);
        self.emit(Inst::SetCounter(counter))?;
        let head = self.emit(Inst::Loop { counter, min, max, greedy, exit: 0 })?;
        if end > first {
            self.emit(Inst::ResetGroups { first, end })?;
        }
        self.node(node, back)?;
        self.emit(Inst::CheckProgress { counter, min })?;
        self.emit(Inst::Jump(head as u32))?;
        let here = self.here();
        if let Inst::Loop { exit, .. } = &mut self.program.insts[head] {
            *exit = here;
        }
        Ok(())
    }
}
