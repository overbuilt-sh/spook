//! Runs compiled regular expressions by backtracking.

use super::compiler::{Inst, Program, Starts};
use super::set::equal_ignoring_case;
use crate::string::JsString;

/// Why a match was given up without a result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MatchError {
    /// The caller asked to stop.
    Interrupted,
    /// It took too many steps or too much memory.
    TooComplex,
}

/// Start and end of each group that took part.
pub type Captures = Vec<Option<(usize, usize)>>;

const NONE: usize = usize::MAX;
const MAX_STEPS: u64 = 1 << 30;
const MAX_BACKTRACK: usize = 1 << 22;
/// Steps between questions whether to go on.
const CHECK_EVERY: u32 = 1 << 14;

#[cfg(test)]
thread_local! {
    /// How many places were tried.
    pub static RUNS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

trait Input {
    fn len(&self) -> usize;
    fn unit(&self, index: usize) -> u32;
    /// The first place from `at` on where a match can start, or `None` if this
    /// cannot tell.
    fn next(&self, _starts: &Starts, _at: usize) -> Option<Option<usize>> {
        None
    }
}

impl Input for &[u8] {
    fn len(&self) -> usize {
        <[u8]>::len(self)
    }
    fn next(&self, starts: &Starts, at: usize) -> Option<Option<usize>> {
        Some(starts.find(self, at))
    }
    #[inline(always)]
    fn unit(&self, index: usize) -> u32 {
        u32::from(self[index])
    }
}

impl Input for &[u16] {
    fn len(&self) -> usize {
        <[u16]>::len(self)
    }
    #[inline(always)]
    fn unit(&self, index: usize) -> u32 {
        u32::from(self[index])
    }
}

/// Something to undo or try when the current path fails.
#[derive(Clone, Copy, Debug)]
enum Entry {
    Branch {
        pc: u32,
        at: usize,
    },
    Register {
        index: u32,
        old: usize,
    },
    /// A run of set characters from `min` to `at` that can still get shorter.
    Shorter {
        pc: u32,
        min: usize,
        at: usize,
    },
    /// The same backwards.
    ShorterBack {
        pc: u32,
        min: usize,
        at: usize,
    },
    /// A lazy run that can still take `left` more.
    Longer {
        pc: u32,
        at: usize,
        left: u32,
    },
    /// Another round of a lazy loop, by its `Loop` instruction.
    Round {
        pc: u32,
        at: usize,
    },
    /// The start of a lookaround: where, and the `Look` instruction.
    Look {
        pc: u32,
        at: usize,
    },
}

impl Program {
    /// Looks for a match starting at `start` or, unless `sticky`, after it.
    pub(crate) fn find(
        &self,
        input: &JsString,
        start: usize,
        sticky: bool,
        interrupt: &mut dyn FnMut() -> bool,
    ) -> Result<Option<Captures>, MatchError> {
        match input {
            // Most texts have no match, which needs nothing else to see.
            JsString::Latin1(s)
                if !sticky && self.starts.as_ref().is_some_and(|starts| starts.find(s, start).is_none()) =>
            {
                Ok(None)
            }
            JsString::Latin1(s) => Matcher::new(self, &**s, interrupt).find(start, sticky),
            JsString::Utf16(s) => Matcher::new(self, &**s, interrupt).find(start, sticky),
        }
    }
}

struct Matcher<'a, I> {
    program: &'a Program,
    input: I,
    by_code_point: bool,
    registers: Vec<usize>,
    stack: Vec<Entry>,
    steps: u64,
    until_check: u32,
    interrupt: &'a mut dyn FnMut() -> bool,
}

impl<'a, I: Input> Matcher<'a, I> {
    fn new(program: &'a Program, input: I, interrupt: &'a mut dyn FnMut() -> bool) -> Self {
        Self {
            program,
            input,
            by_code_point: program.flags.by_code_point(),
            registers: vec![NONE; program.register_count],
            stack: Vec::new(),
            steps: 0,
            until_check: CHECK_EVERY,
            interrupt,
        }
    }

    fn find(&mut self, start: usize, sticky: bool) -> Result<Option<Captures>, MatchError> {
        let program = self.program;
        let mut at = start;
        // The second half of a surrogate pair belongs to the character before it.
        if self.by_code_point && start < self.input.len() && self.input.unit(start) & 0xFC00 == 0xDC00 {
            at -= self.char_before(start + 1).map_or(0, |(_, size)| size - 1);
        }
        while at <= self.input.len() {
            let next = program.starts.as_ref().filter(|_| !sticky);
            if let Some(next) = next.and_then(|starts| self.input.next(starts, at)) {
                let Some(next) = next else { return Ok(None) };
                at = next;
                self.count(1)?;
            } else if let Some(first) = &program.first
                && !sticky
            {
                // A pair starts with its high surrogate, so look at whole characters.
                while let Some((c, size)) = self.char_at(at)
                    && !first.contains(c)
                {
                    at += size;
                }
                if at >= self.input.len() {
                    return Ok(None);
                }
                self.count(1)?;
            }
            if let Some(end) = self.run(at)? {
                let mut captures = vec![Some((at, end))];
                for group in 1..program.group_count {
                    let (from, to) = (self.registers[group * 2], self.registers[group * 2 + 1]);
                    captures.push((from != NONE && to != NONE).then_some((from, to)));
                }
                return Ok(Some(captures));
            }
            if sticky {
                break;
            }
            at += self.char_at(at).map_or(1, |(_, size)| size);
        }
        Ok(None)
    }

    #[inline(always)]
    fn char_at(&self, at: usize) -> Option<(u32, usize)> {
        if at >= self.input.len() {
            return None;
        }
        let unit = self.input.unit(at);
        if self.by_code_point && (0xD800..0xDC00).contains(&unit) && at + 1 < self.input.len() {
            let low = self.input.unit(at + 1);
            if (0xDC00..0xE000).contains(&low) {
                return Some((0x10000 + ((unit - 0xD800) << 10) + (low - 0xDC00), 2));
            }
        }
        Some((unit, 1))
    }

    #[inline(always)]
    fn char_before(&self, at: usize) -> Option<(u32, usize)> {
        if at == 0 {
            return None;
        }
        let unit = self.input.unit(at - 1);
        if self.by_code_point && (0xDC00..0xE000).contains(&unit) && at >= 2 {
            let high = self.input.unit(at - 2);
            if (0xD800..0xDC00).contains(&high) {
                return Some((0x10000 + ((high - 0xD800) << 10) + (unit - 0xDC00), 2));
            }
        }
        Some((unit, 1))
    }

    /// The character next to `at` in reading direction, and where it ends.
    #[inline(always)]
    fn step(&self, at: usize, back: bool) -> Option<(u32, usize)> {
        if back {
            self.char_before(at).map(|(c, size)| (c, at - size))
        } else {
            self.char_at(at).map(|(c, size)| (c, at + size))
        }
    }

    #[inline(always)]
    fn count(&mut self, steps: u32) -> Result<(), MatchError> {
        self.until_check = self.until_check.saturating_sub(steps);
        if self.until_check > 0 { Ok(()) } else { self.check() }
    }

    #[cold]
    fn check(&mut self) -> Result<(), MatchError> {
        self.until_check = CHECK_EVERY;
        self.steps += u64::from(CHECK_EVERY);
        if (self.interrupt)() {
            return Err(MatchError::Interrupted);
        }
        if self.steps > MAX_STEPS || self.stack.len() > MAX_BACKTRACK {
            return Err(MatchError::TooComplex);
        }
        Ok(())
    }

    #[inline(always)]
    fn set_register(&mut self, index: u32, value: usize) {
        let old = std::mem::replace(&mut self.registers[index as usize], value);
        self.stack.push(Entry::Register { index, old });
    }

    fn start_round(&mut self, counter: u32, at: usize) {
        self.set_register(counter + 1, at);
        self.set_register(counter, self.registers[counter as usize] + 1);
    }

    /// Matches at exactly `start`. Returns the end.
    fn run(&mut self, start: usize) -> Result<Option<usize>, MatchError> {
        #[cfg(test)]
        RUNS.set(RUNS.get() + 1);
        let program = self.program;
        self.registers.fill(NONE);
        self.stack.clear();
        let mut pc = 0;
        let mut at = start;
        loop {
            self.count(1)?;
            let matched = match &program.insts[pc] {
                Inst::Char { c, back } => match self.step(at, *back) {
                    Some((found, next)) if found == *c => {
                        at = next;
                        true
                    }
                    _ => false,
                },
                Inst::Set { set, back } => match self.step(at, *back) {
                    Some((found, next)) if program.sets[*set as usize].contains(found) => {
                        at = next;
                        true
                    }
                    _ => false,
                },
                Inst::SetRun { set, min, max, greedy, back } => {
                    let wanted = if *greedy { *max } else { *min };
                    let (taken, required, end) = self.set_run(at, *set, *min, wanted, *back);
                    self.count(taken)?;
                    if taken < *min {
                        false
                    } else {
                        let next = pc as u32 + 1;
                        // With just this run and Match, nothing can fail after the run.
                        // Leave the stack unallocated and still count Match normally.
                        let standalone = program.insts.len() == 2;
                        if !standalone && *greedy && taken > *min {
                            self.stack.push(if *back {
                                Entry::ShorterBack { pc: next, min: required, at: end }
                            } else {
                                Entry::Shorter { pc: next, min: required, at: end }
                            });
                        } else if !standalone && !*greedy && *max > *min {
                            self.stack.push(Entry::Longer { pc: pc as u32, at: end, left: max - min });
                        }
                        at = end;
                        true
                    }
                }
                Inst::Jump(target) => {
                    pc = *target as usize;
                    continue;
                }
                Inst::Split { first, second } => {
                    self.stack.push(Entry::Branch { pc: *second, at });
                    pc = *first as usize;
                    continue;
                }
                Inst::Save(register) => {
                    self.set_register(*register, at);
                    true
                }
                Inst::ResetGroups { first, end } => {
                    for register in first * 2..end * 2 {
                        if self.registers[register as usize] != NONE {
                            self.set_register(register, NONE);
                        }
                    }
                    true
                }
                Inst::SetCounter(counter) => {
                    self.set_register(*counter, 0);
                    true
                }
                Inst::Loop { counter, min, max, greedy, exit } => {
                    let count = self.registers[*counter as usize];
                    if *max != u32::MAX && count >= *max as usize {
                        pc = *exit as usize;
                        continue;
                    }
                    if count >= *min as usize {
                        if !*greedy {
                            self.stack.push(Entry::Round { pc: pc as u32, at });
                            pc = *exit as usize;
                            continue;
                        }
                        self.stack.push(Entry::Branch { pc: *exit, at });
                    }
                    self.start_round(*counter, at);
                    true
                }
                Inst::CheckProgress { counter, min } => {
                    let count = self.registers[*counter as usize];
                    !(count > *min as usize && self.registers[*counter as usize + 1] == at)
                }
                Inst::BackReference { groups, ignore_case, back } => {
                    match self.back_reference(at, &program.references[*groups as usize], *ignore_case, *back)
                    {
                        Some(next) => {
                            self.count(next.abs_diff(at) as u32)?;
                            at = next;
                            true
                        }
                        None => false,
                    }
                }
                Inst::LineStart { multiline } => {
                    at == 0 || (*multiline && is_line_terminator(self.input.unit(at - 1)))
                }
                Inst::LineEnd { multiline } => {
                    at == self.input.len() || (*multiline && is_line_terminator(self.input.unit(at)))
                }
                Inst::WordBoundary { negate, set } => {
                    let set = &program.sets[*set as usize];
                    let before = self.char_before(at).is_some_and(|(c, _)| set.contains(c));
                    let after = self.char_at(at).is_some_and(|(c, _)| set.contains(c));
                    (before != after) != *negate
                }
                Inst::Look { .. } => {
                    self.stack.push(Entry::Look { pc: pc as u32, at });
                    true
                }
                Inst::LookEnd => match self.end_look() {
                    Some((next, position)) => {
                        pc = next as usize;
                        at = position;
                        continue;
                    }
                    None => false,
                },
                Inst::Match => return Ok(Some(at)),
            };
            if matched {
                pc += 1;
                continue;
            }
            match self.backtrack() {
                Some((next, position)) => {
                    pc = next as usize;
                    at = position;
                }
                None => return Ok(None),
            }
        }
    }

    /// Takes up to `wanted` characters of a set. Returns how many, the position
    /// after the first `min`, and the end.
    fn set_run(&self, start: usize, set: u32, min: u32, wanted: u32, back: bool) -> (u32, usize, usize) {
        let set = &self.program.sets[set as usize];
        let mut at = start;
        let mut required = start;
        let mut taken = 0;
        while taken < wanted {
            match self.step(at, back) {
                Some((c, next)) if set.contains(c) => at = next,
                _ => break,
            }
            taken += 1;
            if taken == min {
                required = at;
            }
        }
        (taken, required, at)
    }

    fn back_reference(&self, at: usize, groups: &[u32], ignore_case: bool, back: bool) -> Option<usize> {
        let captured = groups.iter().find_map(|g| {
            let (from, to) = (self.registers[*g as usize * 2], self.registers[*g as usize * 2 + 1]);
            (from != NONE && to != NONE).then_some((from, to))
        });
        let Some((from, to)) = captured else { return Some(at) };
        let len = to - from;
        let start = if back { at.checked_sub(len)? } else { at };
        if start + len > self.input.len() {
            return None;
        }
        let mut offset = 0;
        while offset < len {
            let equal = if self.by_code_point {
                let (a, size) = self.char_at(from + offset)?;
                let (b, other) = self.char_at(start + offset)?;
                offset += size - 1;
                size == other && (a == b || (ignore_case && equal_ignoring_case(a, b, true)))
            } else {
                let (a, b) = (self.input.unit(from + offset), self.input.unit(start + offset));
                a == b || (ignore_case && equal_ignoring_case(a, b, false))
            };
            if !equal {
                return None;
            }
            offset += 1;
        }
        Some(if back { start } else { start + len })
    }

    /// The body of a lookaround matched. Returns where to go on, or `None` to fail.
    fn end_look(&mut self) -> Option<(u32, usize)> {
        let look = self.stack.iter().rposition(|e| matches!(e, Entry::Look { .. }))?;
        let Entry::Look { pc, at } = self.stack[look] else { return None };
        let Inst::Look { negate, end } = self.program.insts[pc as usize] else { return None };
        if negate {
            // Undo everything it did, then fail.
            for entry in self.stack.drain(look..).rev() {
                if let Entry::Register { index, old } = entry {
                    self.registers[index as usize] = old;
                }
            }
            return None;
        }
        // Its choices are final, but its captures can still be undone.
        let mut kept = look;
        for index in look + 1..self.stack.len() {
            if matches!(self.stack[index], Entry::Register { .. }) {
                self.stack[kept] = self.stack[index];
                kept += 1;
            }
        }
        self.stack.truncate(kept);
        Some((end, at))
    }

    /// Goes back to the last choice. Returns where to go on.
    fn backtrack(&mut self) -> Option<(u32, usize)> {
        while let Some(entry) = self.stack.pop() {
            match entry {
                Entry::Register { index, old } => self.registers[index as usize] = old,
                Entry::Branch { pc, at } => return Some((pc, at)),
                Entry::Round { pc, at } => {
                    if let Inst::Loop { counter, .. } = self.program.insts[pc as usize] {
                        self.start_round(counter, at);
                    }
                    return Some((pc + 1, at));
                }
                Entry::Shorter { pc, min, at } => {
                    let size = match self.char_before(at) {
                        Some((_, size)) if at - size >= min => size,
                        _ => 1,
                    };
                    let at = at - size;
                    if at > min {
                        self.stack.push(Entry::Shorter { pc, min, at });
                    }
                    return Some((pc, at));
                }
                Entry::ShorterBack { pc, min, at } => {
                    let size = match self.char_at(at) {
                        Some((_, size)) if at + size <= min => size,
                        _ => 1,
                    };
                    let at = at + size;
                    if at < min {
                        self.stack.push(Entry::ShorterBack { pc, min, at });
                    }
                    return Some((pc, at));
                }
                Entry::Longer { pc, at, left } => {
                    let Inst::SetRun { set, back, max, .. } = self.program.insts[pc as usize] else {
                        continue;
                    };
                    let Some((c, next)) = self.step(at, back) else { continue };
                    if !self.program.sets[set as usize].contains(c) {
                        continue;
                    }
                    let left = if max == u32::MAX { left } else { left - 1 };
                    if left > 0 {
                        self.stack.push(Entry::Longer { pc, at: next, left });
                    }
                    return Some((pc + 1, next));
                }
                // The body of a lookaround failed, which is what a negative one wants.
                Entry::Look { pc, at } => {
                    if let Inst::Look { negate: true, end } = self.program.insts[pc as usize] {
                        return Some((end, at));
                    }
                }
            }
        }
        None
    }
}

fn is_line_terminator(unit: u32) -> bool {
    matches!(unit, 0x0A | 0x0D | 0x2028 | 0x2029)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simple_separators_need_no_scratch_allocations() {
        for (source, end) in [(r"\s", 2), (r"\s+", 4), (r"\s+?", 2)] {
            let program = Program::new(source, "").expect("valid");
            let mut interrupt = || false;
            let mut matcher = Matcher::new(&program, b"x \t y".as_slice(), &mut interrupt);
            assert_eq!(matcher.find(0, false), Ok(Some(vec![Some((1, end))])));
            assert_eq!(matcher.registers.capacity(), 0);
            assert_eq!(matcher.stack.capacity(), 0);
        }
    }

    #[test]
    fn standalone_run_charges_the_final_match_step() {
        let program = Program::new("a+", "").expect("valid");
        // Sticky skips the first-set scan. SetRun and Match cost one step each.
        let input = "a".repeat(CHECK_EVERY as usize - 2);
        let result = program.find(&input.as_str().into(), 0, true, &mut || true);
        assert_eq!(result, Err(MatchError::Interrupted));
    }
}
