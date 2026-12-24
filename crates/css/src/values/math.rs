//! How formulas are written: <https://w3c.github.io/mathml-core/#css-extensions-for-math-layout>

use super::property::{Value, integer, keyword};
use crate::syntax::{Cursor, Token};

/// Properties that only matter in formulas.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MathStyle {
    /// Whether to save height.
    pub compact: bool,
    /// Whether superscripts are raised less.
    pub cramped: bool,
    /// How many scripts and the like this is in.
    pub depth: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MathDepth {
    /// One more if the formula around saves height.
    Auto,
    Add(i32),
    Level(i32),
}

impl MathDepth {
    pub fn within(self, parent: MathStyle) -> i32 {
        match self {
            Self::Auto => parent.depth.saturating_add(i32::from(parent.compact)),
            Self::Add(levels) => parent.depth.saturating_add(levels),
            Self::Level(level) => level,
        }
    }
}

pub(super) fn depth(cursor: &mut Cursor) -> Option<Value> {
    if let Some(auto) = keyword(cursor, &[("auto-add", Value::MathDepth(MathDepth::Auto))]) {
        return Some(auto);
    }
    let whole = |cursor: &mut Cursor| match integer(cursor)? {
        Value::Number(n) => Some(n as i32),
        _ => None,
    };
    if let Some(Token::Function(name)) = cursor.peek()
        && name.eq_ignore_ascii_case("add")
    {
        cursor.next();
        let mut inside = cursor.block(&Token::CloseParen);
        inside.skip_whitespace();
        let levels = whole(&mut inside)?;
        inside.skip_whitespace();
        return inside.is_empty().then_some(Value::MathDepth(MathDepth::Add(levels)));
    }
    whole(cursor).map(|level| Value::MathDepth(MathDepth::Level(level)))
}

/// How much larger letters get from one depth to another:
/// <https://w3c.github.io/mathml-core/#the-math-script-level-property>
///
/// `scales` are what the font says about letters in scripts, and in scripts in
/// those.
pub fn scale(from: i32, to: i32, scales: impl FnOnce() -> [f32; 2]) -> f32 {
    if from == to {
        return 1.0;
    }
    let (low, high) = (from.min(to), from.max(to));
    let mut steps = high.saturating_sub(low);
    let [script, inner] = scales();
    let mut scale = 1.0;
    if low <= 0 && high >= 2 {
        scale *= inner;
        steps -= 2;
    } else if low == 1 {
        scale *= inner / script;
        steps -= 1;
    } else if high == 1 {
        scale *= script;
        steps -= 1;
    }
    scale *= 0.71f32.powi(steps);
    if from < to { scale } else { 1.0 / scale }
}

/// The letter that a single one becomes where `text-transform` is `math-auto`:
/// <https://w3c.github.io/mathml-core/#italic-mappings>
pub fn italic(c: char) -> char {
    let code = u32::from(c);
    let mapped = match c {
        'h' => 0x210e,
        'A'..='Z' => code + 0x1d3f3,
        'a'..='z' => code + 0x1d3ed,
        'ı' => 0x1d6a4,
        'ȷ' => 0x1d6a5,
        'ϴ' => 0x1d6f3,
        '∇' => 0x1d6fb,
        'Α'..='Ω' => code + 0x1d351,
        'α'..='ω' => code + 0x1d34b,
        '∂' => 0x1d715,
        'ϵ' => 0x1d716,
        'ϑ' => 0x1d717,
        'ϰ' => 0x1d718,
        'ϕ' => 0x1d719,
        'ϱ' => 0x1d71a,
        'ϖ' => 0x1d71b,
        _ => code,
    };
    char::from_u32(mapped).unwrap_or(c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scales_scripts() {
        let scales = || [0.8, 0.6];
        let near = |a: f32, b: f32| assert!((a - b).abs() < 1e-5, "{a} is not {b}");
        near(scale(0, 1, scales), 0.8);
        near(scale(0, 2, scales), 0.6);
        near(scale(1, 2, scales), 0.75);
        near(scale(0, 3, scales), 0.6 * 0.71);
        near(scale(2, 0, scales), 1.0 / 0.6);
        near(scale(-2, -1, scales), 0.71);
    }

    #[test]
    fn slants_letters() {
        assert_eq!("AZahzΑΩαως1".chars().map(italic).collect::<String>(), "𝐴𝑍𝑎ℎ𝑧𝛢𝛺𝛼𝜔𝜍1");
    }
}
