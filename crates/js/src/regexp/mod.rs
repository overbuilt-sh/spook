//! Regular expressions with the exact semantics of the specification: a
//! parser, a compiler to a small instruction set and a backtracking matcher.

mod compiler;
mod emoji;
mod matcher;
mod parser;
mod property;
mod set;

pub use compiler::Program;
pub use matcher::{Captures, MatchError};
pub(crate) use parser::Flags;

use crate::stack::StackLimit;
use crate::string::JsString;

fn parse(source: &JsString, flags: &JsString, stack: StackLimit) -> Result<(parser::Pattern, Flags), String> {
    let flags = Flags::parse(flags).ok_or_else(|| format!("Invalid flags '{flags}'"))?;
    Ok((parser::parse(source, flags, &stack)?, flags))
}

/// Checks a regular expression without compiling it.
pub(crate) fn validate(source: &JsString, flags: &JsString, stack: StackLimit) -> Result<(), String> {
    parse(source, flags, stack).map(|_| ())
}

pub(crate) fn compile(source: &JsString, flags: &JsString, stack: StackLimit) -> Result<Program, String> {
    let (pattern, flags) = parse(source, flags, stack)?;
    compiler::compile(&pattern, flags)
}

/// For hosts that match something themselves, on any thread.
impl Program {
    pub fn new(source: &str, flags: &str) -> Result<Self, String> {
        compile(&source.into(), &flags.into(), StackLimit::new(1 << 17))
    }

    /// Looks for the first match. Returns where it and each group of it start and
    /// end, in UTF-16.
    pub fn find_in(
        &self,
        input: &str,
        interrupt: &mut dyn FnMut() -> bool,
    ) -> Result<Option<Captures>, MatchError> {
        self.find(&input.into(), 0, false, interrupt)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find(source: &str, flags: &str, input: &str) -> Option<Vec<Option<(usize, usize)>>> {
        let stack = StackLimit::new(1 << 18);
        let program = compile(&source.into(), &flags.into(), stack).expect("valid");
        program.find(&input.into(), 0, false, &mut || false).expect("finishes")
    }

    #[test]
    fn matches_start_where_trying_each_place_finds_one() {
        let patterns = [
            r"<script|<style|<link",
            r"<(?!li)l",
            r"ab|abc|b",
            r"(?:ab){2}c",
            r"(a|bb)c",
            r"a?b",
            r"a{0}b",
            r"a{2,3}b",
            r"(?:a|)b",
            r"^b|c$",
            r"\bli",
            r"(?<=<)l[a-z]",
            r"(a)\1",
            r"[^a]b",
            r"[]",
            r"[^]",
            r"",
            r"\u{61}b",
            r"(?:a|bc)(?:d|ef)",
            r"(?:(?:ab|cd)e)+f",
        ];
        let texts = [
            "",
            "a",
            "b",
            "<li><link><l",
            "<LINK <Style",
            "aab abab ababc",
            "bbc ac",
            "xaaab",
            "\nb\nc",
            "cb",
            "aa a",
            "bcef ad",
            "abecdef",
            "é ab ÿb",
            "K ſ k s",
            "<<<script",
        ];
        for (pattern, flags) in patterns.iter().flat_map(|p| ["", "i", "m", "u", "iu"].map(|f| (*p, f))) {
            let Ok(program) = Program::new(pattern, flags) else { continue };
            for text in texts {
                let text = JsString::from(text);
                for start in 0..=text.len() {
                    let find = |at, sticky| program.find(&text, at, sticky, &mut || false).expect("finishes");
                    let expected = (start..=text.len()).find_map(|at| find(at, true));
                    assert_eq!(find(start, false), expected, "/{pattern}/{flags} in {text:?} from {start}");
                }
            }
        }
    }

    #[test]
    fn only_likely_places_are_tried() {
        let count = |pattern: &str, flags: &str, text: &str| {
            let program = Program::new(pattern, flags).expect("valid");
            let before = matcher::RUNS.get();
            let found = program.find(&text.into(), 0, false, &mut || false).expect("finishes");
            (found.is_some(), matcher::RUNS.get() - before)
        };
        let list = "<ul><li class=\"done\"><label>links</label></li></ul>".repeat(50);
        assert_eq!(count("<script|<style|<link", "i", &list), (false, 0));
        assert_eq!(count("<script|<style|<link", "i", &(list.clone() + "<LINK>")), (true, 1));
        assert_eq!(count("<\\w+;", "", "<li <li; <"), (true, 2));
    }

    #[test]
    fn noncapturing_loops_keep_their_counters() {
        assert_eq!(find("(?:ab)+ab", "", "xxababab"), Some(vec![Some((2, 8))]));
    }

    #[test]
    fn greedy_and_lazy_runs_backtrack_for_a_backreference() {
        for source in [r"(a+)a\1$", r"(a+?)a\1$"] {
            assert_eq!(find(source, "", "aaaaa"), Some(vec![Some((0, 5)), Some((0, 2))]));
        }
    }

    #[test]
    fn sticky_unicode_run_starts_at_the_surrogate_pair() {
        let program = Program::new("😀+", "u").expect("valid");
        let result = program.find(&"😀😀!".into(), 1, true, &mut || false);
        assert_eq!(result, Ok(Some(vec![Some((0, 4))])));
    }

    #[test]
    fn groups_reset_in_each_round_of_a_loop() {
        let found = find("(z)((a+)?(b+)?(c))*", "", "zaacbbbcac").expect("matches");
        assert_eq!(found[0], Some((0, 10)));
        assert_eq!(found[3], Some((8, 9)));
        assert_eq!(found[4], None);
    }

    #[test]
    fn lookbehind_reads_backwards() {
        let found = find(r"(?<=(\d+)(\d+))$", "", "1053").expect("matches");
        assert_eq!(found[1], Some((0, 1)));
        assert_eq!(found[2], Some((1, 4)));
    }

    #[test]
    fn exponential_patterns_can_be_stopped() {
        let stack = StackLimit::new(1 << 18);
        let program = compile(&"(a*)*b".into(), &"".into(), stack).expect("valid");
        let result = program.find(&"a".repeat(40).as_str().into(), 0, false, &mut || true);
        assert_eq!(result, Err(MatchError::Interrupted));
    }
}
