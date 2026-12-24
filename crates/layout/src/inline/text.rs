//! From inline items to one string, and where that may be cut into lines:
//! <https://drafts.csswg.org/css-text/#white-space-processing>

use super::{Event, OBJECT_REPLACEMENT, transform};
use crate::boxes::InlineItem;
use spook_css::text::{OverflowWrap, Spaces, TextStyle, TextTransform, WordBreak};
use spook_css::{Clear, ComputedStyle, WhiteSpace};
use unicode_linebreak::{BreakOpportunity, linebreaks};
use unicode_segmentation::UnicodeSegmentation;

const SOFT_HYPHEN: char = '\u{ad}';

/// Where the text of a document is in the joined one: each place that does not
/// just follow the one before, in both.
#[derive(Default)]
pub struct Steps(Vec<(usize, u32)>);

impl Steps {
    /// The next character comes from `source`.
    fn note(&mut self, at: usize, source: usize) {
        match self.0.last_mut() {
            Some((from, start)) if *start as usize + at - *from == source => {}
            Some((from, start)) if *from == at => *start = source as u32,
            _ => self.0.push((at, source as u32)),
        }
    }

    /// Where a character of the joined text comes from.
    pub fn source(&self, at: usize) -> u32 {
        let next = self.0.partition_point(|(from, _)| *from <= at);
        next.checked_sub(1).map_or(0, |last| self.0[last].1 + (at - self.0[last].0) as u32)
    }
}

/// Collapses white space and joins the text of `items` into one string.
pub fn collect<'a>(items: &'a [InlineItem]) -> (String, Vec<Event<'a>>, Steps) {
    let mut text = String::new();
    let mut events = Vec::new();
    let mut steps = Steps::default();
    // Spaces at the start of a line are dropped, so begin as if after one.
    let mut after_space = true;
    let mut in_word = false;
    for item in items {
        let start = text.len();
        match item {
            InlineItem::Text { text: source, node, style, origin } => {
                let space = style.white_space;
                let transform = style.text.transform;
                // Where the last line break of the source became a space.
                let mut line_break = None;
                let plain = transform == TextTransform::default();
                let first = origin.map_or(0, |origin| origin.at as usize);
                for (at, c) in source.char_indices() {
                    if origin.is_some() {
                        steps.note(text.len(), first + at);
                    }
                    match c {
                        '\n' if space.preserves_newlines() => {
                            text.push('\n');
                            (after_space, in_word) = (true, false);
                        }
                        ' ' | '\t' | '\n' | '\r' if space.collapses_spaces() => {
                            if !after_space {
                                line_break = None;
                                text.push(if transform.full_width { '\u{3000}' } else { ' ' });
                            }
                            if c == '\n' && text.len() > start {
                                line_break = Some(text.len());
                            }
                            (after_space, in_word) = (true, false);
                        }
                        SOFT_HYPHEN if !style.text.hyphens => {}
                        // Reserved for the boxes added below.
                        OBJECT_REPLACEMENT => text.push('\u{fffd}'),
                        '\r' => text.push(' '),
                        '\0'..'\t' | '\u{b}'..' ' => {
                            text.push(char::from_u32(0x2400 + u32::from(c)).unwrap_or(c));
                            (after_space, in_word) = (false, false);
                        }
                        '\u{7f}' => text.push('\u{2421}'),
                        _ => {
                            if line_break == Some(text.len()) && drops_break(&text, c) {
                                text.pop();
                                steps.note(text.len(), first + at);
                            }
                            if plain {
                                text.push(c);
                            } else {
                                transform::push(&mut text, c, transform, in_word);
                            }
                            after_space = false;
                            in_word = c.is_alphanumeric()
                                || (in_word && matches!(c, '\'' | '’' | SOFT_HYPHEN | '\u{300}'..='\u{36f}'));
                        }
                    }
                }
                if text.len() > start {
                    let (range, style, origin) = (start..text.len(), style.clone(), origin.map(|o| o.node));
                    events.push(Event::Text { range, node: *node, style, origin });
                }
            }
            InlineItem::LineBreak { node, style } => {
                if style.clear != Clear::default() {
                    events.push(Event::Clear(style.clear));
                }
                text.push('\n');
                (after_space, in_word) = (true, false);
                let (range, style) = (start..text.len(), style.clone());
                events.push(Event::Text { range, node: Some(*node), style, origin: Some(*node) });
            }
            InlineItem::Open { node, style, start } => {
                events.push(Event::Open { node: *node, style: style.clone(), start: *start });
            }
            InlineItem::Close { end } => events.push(Event::Close { end: *end }),
            InlineItem::OutOfFlow(node) => events.push(Event::OutOfFlow(node)),
            InlineItem::Float(node) => events.push(Event::Float(node)),
            InlineItem::Atomic(node) => {
                text.push(OBJECT_REPLACEMENT);
                (after_space, in_word) = (false, false);
                events.push(Event::Atomic { node, end: text.len() });
            }
        }
    }
    (text, events, steps)
}

/// Whether a line break in the source between the end of `text`, which it left a
/// space on, and `next` is nothing at all:
/// <https://drafts.csswg.org/css-text/#line-break-transform>
fn drops_break(text: &str, next: char) -> bool {
    // Wide letters of scripts that do not put spaces between words.
    let is_wide = |c| {
        matches!(c, '\u{1100}'..='\u{115f}' | '\u{2e80}'..='\u{312f}' | '\u{3190}'..='\u{a4cf}'
            | '\u{f900}'..='\u{faff}' | '\u{fe10}'..='\u{fe1f}' | '\u{fe30}'..='\u{fe6f}'
            | '\u{ff01}'..='\u{ff9f}' | '\u{ffe0}'..='\u{ffee}' | '\u{1f200}'..='\u{1f2ff}'
            | '\u{20000}'..='\u{3fffd}')
    };
    let mut before = text.chars().rev();
    let ends_in_space = before.next() == Some(' ');
    let zero = '\u{200b}';
    ends_in_space
        && before.next().is_some_and(|last| (is_wide(last) && is_wide(next)) || last == zero || next == zero)
}

/// Whether a character is a space that may stick out at the end of a line.
pub fn hangs(c: char) -> bool {
    matches!(c, ' ' | '\u{1680}' | '\u{2000}'..='\u{2006}' | '\u{2008}'..='\u{200a}' | '\u{205f}' | '\u{3000}')
}

/// Whether a word that does not fit on a line of its own is cut.
pub fn cuts_words(style: &ComputedStyle) -> bool {
    let TextStyle { overflow_wrap, word_break, .. } = &style.text;
    style.white_space.wraps && (*overflow_wrap != OverflowWrap::Normal || *word_break == WordBreak::BreakWord)
}

/// For each text and each box in the line, whether the innermost element around
/// both that and what follows lets lines end between them. Only set if one of
/// the two is a box: <https://drafts.csswg.org/css-text/#line-break-details>
pub fn joints(events: &[Event], block: &ComputedStyle) -> Vec<Option<bool>> {
    let mut around = vec![block.white_space.wraps];
    let mut joints = Vec::new();
    // How many elements are around both, and whether the first is a box.
    let mut last: Option<(usize, bool)> = None;
    for event in events {
        let is_box = match event {
            Event::Open { style, .. } => {
                around.push(style.white_space.wraps);
                continue;
            }
            Event::Close { .. } => {
                if around.len() > 1 {
                    around.pop();
                }
                last = last.map(|(both, is_box)| (both.min(around.len()), is_box));
                continue;
            }
            Event::Text { .. } => false,
            Event::Atomic { .. } => true,
            _ => continue,
        };
        if let Some((both, was_box)) = last {
            joints.push((is_box || was_box).then(|| around[both - 1]));
        }
        last = Some((around.len(), is_box));
    }
    joints
}

/// What the line breaking rules of Unicode do not know about a text.
struct Rules {
    /// Letters count as this one.
    letter: Option<char>,
    every_letter: bool,
    every_space: bool,
}

impl Rules {
    /// `smallest` asks for the smallest width, for which some words count as
    /// cut that otherwise would only be if they had to.
    fn of(style: &ComputedStyle, smallest: bool) -> Self {
        let TextStyle { overflow_wrap, word_break, breaks_anywhere, .. } = &style.text;
        let cut = *overflow_wrap == OverflowWrap::Anywhere || *word_break == WordBreak::BreakWord;
        let WhiteSpace { spaces, wraps } = style.white_space;
        Self {
            letter: match word_break {
                WordBreak::BreakAll => Some('中'),
                // Digits keep rules of their own.
                WordBreak::KeepAll => Some('a'),
                WordBreak::Normal | WordBreak::BreakWord => None,
            },
            every_letter: wraps && (*breaks_anywhere || (smallest && cut)),
            every_space: wraps && spaces == Spaces::BreakSpaces,
        }
    }

    fn is_plain(&self) -> bool {
        self.letter.is_none() && !self.every_letter && !self.every_space
    }
}

/// Where lines may end, and whether they must.
pub fn breaks(text: &str, events: &[Event], smallest: bool) -> Vec<(usize, bool)> {
    let ranges = events.iter().filter_map(|event| match event {
        Event::Text { range, style, .. } => Some((range, Rules::of(style, smallest))),
        _ => None,
    });
    let is_forced = |at: usize, kind| {
        // The end of the text also counts as mandatory.
        kind == BreakOpportunity::Mandatory && text[..at].ends_with(['\n', '\u{85}', '\u{2028}', '\u{2029}'])
    };
    // Lines can end on both sides of boxes, even next to a no-break space.
    let atomics = events.iter().filter_map(|event| match event {
        Event::Atomic { end, node } => Some((*end, node.is_combined)),
        _ => None,
    });
    let has_atomics = atomics.clone().next().is_some();
    // Text in the place of one letter breaks like one.
    let letters: Vec<usize> =
        atomics.clone().filter(|(_, is_letter)| *is_letter).map(|(end, _)| end).collect();
    // A row of spaces of any kind stays together, unless asked not to.
    let wide_space = |c| c == '\t' || (c != ' ' && hangs(c));
    let has_wide = text.contains(wide_space);
    let allowed = |at: usize, kind| is_forced(at, kind) || !(has_wide && text[at..].starts_with(wide_space));
    let special: Vec<_> = ranges.filter(|(_, rules)| !rules.is_plain()).collect();
    if special.is_empty() && !has_atomics {
        return linebreaks(text)
            .filter(|(at, kind)| allowed(*at, *kind))
            .map(|(at, kind)| (at, is_forced(at, kind)))
            .collect();
    }

    // The same text with other letters, and where those are in the real one.
    let mut stand_in = String::with_capacity(text.len());
    let mut places: Vec<(usize, usize)> = Vec::new();
    let mut found = Vec::new();
    for (end, _) in atomics.filter(|(_, is_letter)| !is_letter) {
        let start = end - OBJECT_REPLACEMENT.len_utf8();
        // Except for what is there to prevent that.
        let glues = |c| {
            matches!(
                c,
                '\n' | '\u{34f}'
                    | '\u{f08}'
                    | '\u{f0c}'
                    | '\u{f12}'
                    | '\u{180e}'
                    | '\u{2007}'
                    | '\u{200d}'
                    | '\u{2011}'
                    | '\u{202f}'
                    | '\u{2060}'
                    | '\u{feff}'
            )
        };
        if start > 0 && !text[..start].ends_with(glues) {
            found.push((start, false));
        }
        if end < text.len() && !text[end..].starts_with(|c| c == ' ' || glues(c)) {
            found.push((end, false));
        }
    }
    let mut done = 0;
    let copy = |from: usize, to: usize, stand_in: &mut String, places: &mut Vec<(usize, usize)>| {
        for (at, c) in text[from..to].char_indices() {
            let end = from + at + c.len_utf8();
            let is_letter = c == OBJECT_REPLACEMENT && letters.contains(&end);
            stand_in.push(if is_letter { 'a' } else { c });
            places.push((stand_in.len(), end));
        }
    };
    for (range, rules) in special {
        copy(done, range.start, &mut stand_in, &mut places);
        done = range.end;
        for (at, cluster) in text[range.clone()].grapheme_indices(true) {
            let end = range.start + at + cluster.len();
            match rules.letter.filter(|letter| {
                cluster.starts_with(|c: char| c.is_alphabetic() || (c.is_numeric() && *letter != 'a'))
            }) {
                Some(letter) => {
                    stand_in.push(letter);
                    places.push((stand_in.len(), end));
                }
                None => copy(range.start + at, end, &mut stand_in, &mut places),
            }
            let is_space = |text: &str| text.starts_with(|c| c == '\t' || hangs(c));
            // Spaces that hang do so together.
            let breaks = match rules.every_space {
                true => rules.every_letter || is_space(cluster),
                false => rules.every_letter && !is_space(&text[end..]),
            };
            if breaks && end < text.len() && !text[end..].starts_with('\n') && cluster != "\n" {
                found.push((end, false));
            }
        }
    }
    copy(done, text.len(), &mut stand_in, &mut places);

    let mut places = places.into_iter();
    for (at, kind) in linebreaks(&stand_in) {
        if let Some((_, real)) = places.find(|(place, _)| *place == at)
            && allowed(real, kind)
        {
            found.push((real, is_forced(real, kind)));
        }
    }
    found.sort_unstable();
    found.dedup_by(|next, kept| {
        let same = next.0 == kept.0;
        kept.1 |= same && next.1;
        same
    });
    found
}
