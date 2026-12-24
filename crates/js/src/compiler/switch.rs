//! Tables that lead from a value to a `case` in one step.

use crate::hash::FastMap;
use crate::string::JsString;
use crate::syntax::ast::*;

/// With fewer cases, comparing them one by one is as good.
const MIN_CASES: usize = 4;
/// How many places in a list there may be for each number in it.
const MAX_SPREAD: usize = 4;

#[derive(Debug, Default)]
pub struct Switch {
    /// Where the cases are, as instructions.
    pub targets: Vec<u32>,
    /// The number that `dense` starts with.
    first: i32,
    /// Indices of targets, or `NONE`.
    dense: Vec<u32>,
    /// By the bits of numbers.
    sparse: FastMap<u64, u32>,
    strings: FastMap<JsString, u32>,
    longest: usize,
}

const NONE: u32 = u32::MAX;

enum Key {
    Number(f64),
    String(JsString),
}

fn key(ast: &Ast, test: ExprId) -> Option<Key> {
    Some(match &ast[ast.unparenthesized(test)] {
        Expr::Number(value) => Key::Number(*value),
        Expr::String(name) => Key::String(ast.names.get(*name).clone()),
        Expr::Unary(UnaryOp::Minus, operand) => match &ast[ast.unparenthesized(*operand)] {
            Expr::Number(value) => Key::Number(-value),
            _ => return None,
        },
        _ => return None,
    })
}

fn integer(value: f64) -> Option<i32> {
    let integer = value as i32;
    (f64::from(integer) == value).then_some(integer)
}

impl Switch {
    /// A table for the constant cases at the start of `cases`, and how many
    /// these are. What follows may have effects or be equal to anything.
    pub fn new(ast: &Ast, cases: &[Case]) -> Option<(Self, usize)> {
        let mut keys = Vec::new();
        let mut count = 0;
        for (index, case) in cases.iter().enumerate() {
            if let Some(test) = case.test {
                let Some(key) = key(ast, test) else { break };
                keys.push((key, index as u32));
            }
            count = index + 1;
        }
        if keys.len() < MIN_CASES {
            return None;
        }
        let mut switch = Self { targets: vec![0; count], ..Self::default() };
        let integers = || {
            keys.iter().filter_map(|(key, _)| match key {
                Key::Number(value) => integer(*value),
                Key::String(_) => None,
            })
        };
        if let (Some(first), Some(last)) = (integers().min(), integers().max()) {
            let size = i64::from(last) - i64::from(first) + 1;
            if size <= (integers().count() * MAX_SPREAD) as i64 {
                switch.first = first;
                switch.dense = vec![NONE; size as usize];
            }
        }
        // The first of several equal cases counts.
        for (key, target) in keys {
            match key {
                Key::Number(value) => match switch.place(value) {
                    Some(place) => {
                        if switch.dense[place] == NONE {
                            switch.dense[place] = target;
                        }
                    }
                    None => {
                        switch.sparse.entry(bits(value)).or_insert(target);
                    }
                },
                Key::String(text) => {
                    switch.longest = switch.longest.max(text.len());
                    switch.strings.entry(text).or_insert(target);
                }
            }
        }
        Some((switch, count))
    }

    #[inline]
    fn place(&self, value: f64) -> Option<usize> {
        let place = i64::from(integer(value)?) - i64::from(self.first);
        usize::try_from(place).ok().filter(|place| *place < self.dense.len())
    }

    #[inline]
    pub fn find_number(&self, value: f64) -> Option<u32> {
        let index = match self.place(value) {
            Some(place) => self.dense[place],
            None if self.sparse.is_empty() => return None,
            None => *self.sparse.get(&bits(value))?,
        };
        self.targets.get(index as usize).copied()
    }

    pub fn has_strings(&self) -> bool {
        !self.strings.is_empty()
    }

    pub fn find_string(&self, text: &JsString) -> Option<u32> {
        if text.len() > self.longest {
            return None;
        }
        self.targets.get(*self.strings.get(text)? as usize).copied()
    }
}

/// Zeros are equal.
fn bits(value: f64) -> u64 {
    if value == 0.0 { 0 } else { value.to_bits() }
}
