//! From inline items to one string, and where that may be cut into lines:
//! <https://drafts.csswg.org/css-text/#white-space-processing>

use super::{Event, OBJECT_REPLACEMENT, end_edge, start_edge, transform};
use crate::boxes::{BoxContent, BoxNode, InlineItem};
use crate::counts::{Work, count};
use icu_properties::CodePointMapData;
use icu_properties::props::{EastAsianWidth, Script};
use spook_css::text::{
    Hyphens, LineBreak, OverflowWrap, Spaces, TextAutospace, TextStyle, TextTransform, WhiteSpaceTrim,
    WordBreak,
};
use spook_css::writing::Orientation;
use spook_css::{Clear, ComputedStyle, Language, WhiteSpace};
use spook_text::words;
use std::ops::Range;
use unicode_linebreak::{BreakClass, BreakOpportunity, break_property, linebreaks};
use unicode_properties::{GeneralCategory, GeneralCategoryGroup, UnicodeGeneralCategory};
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

    /// A byte was removed from the joined text, which was not a new source.
    fn removed(&mut self, at: usize, len: usize) {
        for (from, _) in &mut self.0 {
            if *from > at {
                *from -= len;
            }
        }
    }
}

/// The units that white-space trimming looks at, before collapsing.
enum Unit {
    Char {
        item: usize,
        index: usize,
        c: char,
        whitespace: bool,
        collapsible: bool,
    },
    /// Inline box boundaries and boxes out of flow do not separate white space.
    Transparent,
    /// A line break or a box in the line separates white space.
    Opaque,
}

/// White space after trimming, for each item that changed: the new text and how
/// many bytes came before the part that is kept.
type Trimmed = Vec<Option<(String, u32)>>;

/// Applies `white-space-trim` before collapsing:
/// <https://drafts.csswg.org/css-text-4/#white-space-trim>
fn trimmed_texts(items: &[InlineItem], block: &ComputedStyle) -> Option<Trimmed> {
    let has_trim = !block.white_space_trim.is_none()
        || items.iter().any(|item| match item {
            InlineItem::Open { style, .. } => !style.white_space_trim.is_none(),
            _ => false,
        });
    if !has_trim {
        return None;
    }
    let mut units: Vec<Unit> = Vec::new();
    let mut removed: Vec<Vec<bool>> = items.iter().map(|_| Vec::new()).collect();
    let mut frames: Vec<(usize, WhiteSpaceTrim, bool)> = Vec::new();
    let mut actions: Vec<(usize, usize, WhiteSpaceTrim, bool, bool)> = Vec::new();
    for (item_index, item) in items.iter().enumerate() {
        match item {
            InlineItem::Text { text, style, .. } => {
                let space = style.white_space;
                let flags = &mut removed[item_index];
                flags.resize(text.chars().count(), false);
                for (index, c) in text.chars().enumerate() {
                    let whitespace = matches!(c, ' ' | '\t' | '\n' | '\r');
                    let collapsible = whitespace
                        && match space.spaces {
                            Spaces::Collapse | Spaces::Discard => true,
                            Spaces::PreserveBreaks => c != '\n',
                            Spaces::Preserve | Spaces::PreserveSpaces | Spaces::BreakSpaces => false,
                        };
                    units.push(Unit::Char { item: item_index, index, c, whitespace, collapsible });
                }
            }
            InlineItem::Open { style, start, .. } => {
                let at = units.len();
                units.push(Unit::Transparent);
                frames.push((at, style.white_space_trim, *start));
            }
            InlineItem::Close { end } => {
                let close = units.len();
                units.push(Unit::Transparent);
                if let Some((open, trim, start)) = frames.pop() {
                    actions.push((open + 1, close, trim, start, *end));
                }
            }
            InlineItem::OutOfFlow(_) | InlineItem::Float(_) => units.push(Unit::Transparent),
            InlineItem::LineBreak { .. } | InlineItem::Atomic(_) => units.push(Unit::Opaque),
        }
    }

    let mark = |at: usize, removed: &mut [Vec<bool>]| {
        if let Unit::Char { item, index, .. } = &units[at] {
            removed[*item][*index] = true;
        }
    };
    // Under a block container, discard-inner keeps the indentation after the
    // last segment break at the start, and the spaces before the first segment
    // break at the end.
    if block.white_space_trim.contains(WhiteSpaceTrim::INNER) {
        let first_solid = units.iter().position(|unit| match unit {
            Unit::Transparent => false,
            Unit::Char { whitespace, .. } => !*whitespace,
            Unit::Opaque => true,
        });
        match first_solid {
            None => {
                for (at, unit) in units.iter().enumerate() {
                    if matches!(unit, Unit::Char { whitespace: true, .. }) {
                        mark(at, &mut removed);
                    }
                }
            }
            Some(first) => {
                let last_break = (0..first).rev().find(|at| matches!(units[*at], Unit::Char { c: '\n', .. }));
                if let Some(last) = last_break {
                    for (at, unit) in units.iter().enumerate().take(last + 1) {
                        if matches!(unit, Unit::Char { whitespace: true, .. }) {
                            mark(at, &mut removed);
                        }
                    }
                }
                let last_solid = units.iter().rposition(|unit| match unit {
                    Unit::Transparent => false,
                    Unit::Char { whitespace, .. } => !*whitespace,
                    Unit::Opaque => true,
                });
                if let Some(last) = last_solid {
                    let first_break =
                        (last + 1..units.len()).find(|at| matches!(units[*at], Unit::Char { c: '\n', .. }));
                    if let Some(first) = first_break {
                        for (at, unit) in units.iter().enumerate().skip(first) {
                            if matches!(unit, Unit::Char { whitespace: true, .. }) {
                                mark(at, &mut removed);
                            }
                        }
                    }
                }
            }
        }
    }

    for (start, end, trim, is_start, is_end) in actions {
        if trim.is_none() {
            continue;
        }
        if is_start && trim.contains(WhiteSpaceTrim::BEFORE) {
            let mut at = start;
            while at > 0 {
                at -= 1;
                match &units[at] {
                    Unit::Transparent => {}
                    Unit::Char { collapsible: true, .. } => mark(at, &mut removed),
                    _ => break,
                }
            }
        }
        if is_end && trim.contains(WhiteSpaceTrim::AFTER) {
            let mut at = end;
            while at < units.len() {
                match &units[at] {
                    Unit::Transparent => {}
                    Unit::Char { collapsible: true, .. } => mark(at, &mut removed),
                    _ => break,
                }
                at += 1;
            }
        }
        if trim.contains(WhiteSpaceTrim::INNER) {
            if is_start {
                let mut at = start;
                while at < end {
                    match &units[at] {
                        Unit::Transparent => {}
                        Unit::Char { whitespace: true, .. } => mark(at, &mut removed),
                        _ => break,
                    }
                    at += 1;
                }
            }
            if is_end {
                let mut at = end;
                while at > start {
                    at -= 1;
                    match &units[at] {
                        Unit::Transparent => {}
                        Unit::Char { whitespace: true, .. } => mark(at, &mut removed),
                        _ => break,
                    }
                }
            }
        }
    }

    let mut out: Trimmed = vec![None; items.len()];
    for (item_index, item) in items.iter().enumerate() {
        let InlineItem::Text { text, .. } = item else { continue };
        if !removed[item_index].iter().any(|gone| *gone) {
            continue;
        }
        let mut kept = String::with_capacity(text.len());
        let mut prefix = 0u32;
        let mut skipped = 0u32;
        let mut started = false;
        for (c, gone) in text.chars().zip(&removed[item_index]) {
            if *gone {
                skipped += c.len_utf8() as u32;
            } else {
                if !started {
                    prefix = skipped;
                    started = true;
                }
                kept.push(c);
            }
        }
        out[item_index] = Some((kept, prefix));
    }
    Some(out)
}

/// Whether a character is a bidi formatting character, which white-space
/// processing ignores: <https://drafts.csswg.org/css-text-4/#white-space-phase-1>
fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// Collapses white space and joins the text of `items` into one string.
pub fn collect<'a>(items: &'a [InlineItem], block: &ComputedStyle) -> (String, Vec<Event<'a>>, Steps) {
    let trimmed = trimmed_texts(items, block);
    let mut text = String::new();
    let mut events = Vec::new();
    let mut steps = Steps::default();
    // Spaces at the start of a line are dropped, so begin as if after one.
    let mut after_space = true;
    let mut in_word = false;
    for (item_index, item) in items.iter().enumerate() {
        let mut start = text.len();
        match item {
            InlineItem::Text { text: original, node, style, origin } => {
                let mut control_style = None;
                let run =
                    |range, style| Event::Text { range, node: *node, style, origin: origin.map(|o| o.node) };
                let (source, prefix) = match trimmed.as_ref().and_then(|all| all[item_index].as_ref()) {
                    Some((text, prefix)) => (text.as_str(), *prefix),
                    None => (original.as_str(), 0),
                };
                let space = style.white_space;
                let transform = style.text.transform;
                // Where the last line break of the source became a space.
                let mut line_break = None;
                let mut last_space = None;
                let plain = transform == TextTransform::default();
                let language = transform::casing_language(&style.text.language);
                let first = origin.map_or(0, |origin| origin.at as usize + prefix as usize);
                let mut chars = source.char_indices();
                while let Some((at, c)) = chars.next() {
                    if origin.is_some() {
                        steps.note(text.len(), first + at);
                    }
                    match c {
                        ' ' | '\t' | '\n' | '\r' if space.spaces == Spaces::Discard => {
                            (after_space, in_word) = (true, false);
                        }
                        ' ' | '\t' | '\n' | '\r' if space.spaces == Spaces::PreserveSpaces => {
                            text.push(' ');
                            line_break = None;
                            last_space = None;
                            (after_space, in_word) = (false, false);
                        }
                        '\n' if space.preserves_newlines() => {
                            text.push('\n');
                            line_break = None;
                            last_space = None;
                            (after_space, in_word) = (true, false);
                        }
                        ' ' | '\t' | '\n' | '\r' if space.collapses_spaces() => {
                            if !after_space {
                                line_break = None;
                                let at = text.len();
                                text.push(if transform.full_width { '\u{3000}' } else { ' ' });
                                last_space = Some(at);
                            }
                            if c == '\n' {
                                line_break = last_space;
                            }
                            (after_space, in_word) = (true, false);
                        }
                        SOFT_HYPHEN if style.text.hyphens == Hyphens::None => {}
                        // Reserved for the boxes added below.
                        OBJECT_REPLACEMENT => text.push('\u{fffd}'),
                        '\r' => text.push(' '),
                        // CSS Text requires visible glyphs for controls other
                        // than tab and segment breaks. C1 has no picture block.
                        '\0'..'\t' | '\u{b}'..' ' | '\u{7f}'..='\u{9f}' => {
                            let before = text.len();
                            text.push(match c {
                                '\u{7f}' => '\u{2421}',
                                '\u{80}'..='\u{9f}' => '\u{fffd}',
                                _ => char::from_u32(0x2400 + u32::from(c)).unwrap_or('\u{fffd}'),
                            });
                            // The source character is still a control. Leave
                            // real control pictures and replacement characters
                            // in the surrounding, potentially emphasized run.
                            if style.text.emphasis_style.mark().is_some() {
                                let plain = control_style.get_or_insert_with(|| {
                                    let mut copy = (**style).clone();
                                    copy.text.emphasis_style = Default::default();
                                    std::rc::Rc::new(copy)
                                });
                                if start < before {
                                    events.push(run(start..before, style.clone()));
                                }
                                events.push(run(before..text.len(), plain.clone()));
                                start = text.len();
                            }
                            line_break = None;
                            last_space = None;
                            (after_space, in_word) = (false, false);
                        }
                        c if is_bidi_control(c) => text.push(c),
                        _ => {
                            if let Some(at) = line_break
                                && drops_break(&text[..=at], c)
                            {
                                if at + 1 == text.len() {
                                    text.pop();
                                } else {
                                    text.remove(at);
                                    steps.removed(at, 1);
                                }
                            }
                            line_break = None;
                            last_space = None;
                            if plain {
                                text.push(c);
                            } else if !language.is_empty()
                                && let Some((original, mapped)) =
                                    transform::tailored(&source[at..], c, transform.case, language, in_word)
                            {
                                // Keep source offsets at grapheme boundaries even when
                                // casing inserts or removes combining marks.
                                let width = TextTransform { case: None, ..transform };
                                let mut offsets = transform::offsets(original);
                                let mut offset = 0;
                                for cluster in mapped.graphemes(true) {
                                    offset = offsets.next().unwrap_or(offset);
                                    if origin.is_some() {
                                        steps.note(text.len(), first + at + offset);
                                    }
                                    for letter in cluster.chars() {
                                        transform::push(&mut text, letter, width, true);
                                    }
                                }
                                while chars.offset() < at + original.len() {
                                    chars.next();
                                }
                            } else {
                                transform::push(&mut text, c, transform, in_word);
                            }
                            after_space = false;
                            in_word = c.is_alphanumeric()
                                || (in_word
                                    && matches!(c, '\'' | '’' | '·' | SOFT_HYPHEN | '\u{300}'..='\u{36f}'));
                        }
                    }
                }
                if text.len() > start {
                    events.push(run(start..text.len(), style.clone()));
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

/// A text-overflow string is always a single line. Apply segment break
/// transformation without changing the specified value exposed to script.
pub(super) fn overflow_marker(source: &str) -> String {
    let mut result = String::with_capacity(source.len());
    let mut pending = false;
    for c in source.chars() {
        if matches!(c, '\n'..='\r' | '\u{85}' | '\u{2028}' | '\u{2029}') {
            if !pending {
                result.push(' ');
            }
            pending = true;
        } else {
            if pending && drops_break(&result, c) {
                result.pop();
            }
            pending = false;
            result.push(c);
        }
    }
    result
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

/// Whether words count as cut for the smallest width, though they are only cut
/// where they have to be.
pub fn cuts_smallest(style: &ComputedStyle) -> bool {
    style.text.overflow_wrap == OverflowWrap::Anywhere || style.text.word_break == WordBreak::BreakWord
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

/// Characters that `text-autospace` keeps apart:
/// <https://drafts.csswg.org/css-text-4/#inter-script-spacing>
#[derive(Clone, Copy)]
enum Class {
    Ideograph,
    Letter,
    Digit,
}

impl Class {
    fn of(c: char, is_upright: bool) -> Option<Self> {
        let group = c.general_category_group();
        let is_ideograph = match c {
            '\u{3041}'..='\u{30ff}' => group != GeneralCategoryGroup::Punctuation,
            '\u{31c0}'..='\u{31ff}' => true,
            c => !c.is_ascii() && CodePointMapData::<Script>::new().get(c) == Script::Han,
        };
        if is_ideograph {
            return Some(Self::Ideograph);
        }
        let width = CodePointMapData::<EastAsianWidth>::new().get(c);
        if is_upright || matches!(width, EastAsianWidth::Fullwidth | EastAsianWidth::Wide) {
            return None;
        }
        match c.general_category() {
            GeneralCategory::DecimalNumber => Some(Self::Digit),
            _ => (group == GeneralCategoryGroup::Letter).then_some(Self::Letter),
        }
    }
}

/// Where `text-autospace` adds space in a text, and how much. `basis` is for the
/// margins and padding of boxes, which keep letters apart already.
pub fn spaces(text: &str, events: &[Event], block: &ComputedStyle, basis: f32) -> Vec<(usize, f32)> {
    let is_on = |style: &ComputedStyle| style.text.autospace != TextAutospace::NONE;
    let is_on_in = |event: &Event| matches!(event, Event::Text { style, .. } if is_on(style));
    if !is_on(block) && !events.iter().any(is_on_in) || text.is_ascii() {
        return Vec::new();
    }
    let mut found = Vec::new();
    let mut around = vec![block];
    // What the last letter is, and how many elements are around both that and
    // this place. The innermost of them decides.
    let mut last: Option<(Class, usize)> = None;
    for event in events {
        match event {
            Event::Open { style, start, .. } => {
                let edge = start_edge(style, basis, *start);
                last = last.filter(|_| edge.margin == 0.0 && edge.inset == 0.0);
                around.push(style);
            }
            Event::Close { end } if around.len() > 1 => {
                let edge = around.pop().map(|style| end_edge(style, basis, *end));
                last = last
                    .filter(|_| edge.is_none_or(|edge| edge.margin == 0.0 && edge.inset == 0.0))
                    .map(|(class, both)| (class, both.min(around.len())));
            }
            Event::Atomic { .. } => last = None,
            Event::Text { range, style, .. } => {
                let is_upright =
                    style.writing.stacks_letters() && style.text.orientation == Orientation::Upright;
                for (at, c) in text[range.clone()].char_indices() {
                    // Marks belong to the letter before them.
                    if c.general_category_group() == GeneralCategoryGroup::Mark {
                        continue;
                    }
                    let class = Class::of(c, is_upright);
                    if let (Some((before, both)), Some(class)) = (last, class) {
                        let holder = around[both - 1];
                        let space = holder.text.autospace;
                        let is_apart = match (before, class) {
                            (Class::Ideograph, Class::Letter) | (Class::Letter, Class::Ideograph) => {
                                space.spaces_letters()
                            }
                            (Class::Ideograph, Class::Digit) | (Class::Digit, Class::Ideograph) => {
                                space.spaces_digits()
                            }
                            _ => false,
                        };
                        if is_apart {
                            found.push((range.start + at, holder.font_size / 8.0));
                        }
                    }
                    last = class.map(|class| (class, around.len()));
                }
            }
            Event::Close { .. } | Event::Clear(_) | Event::OutOfFlow(_) | Event::Float(_) => {}
        }
    }
    found
}

/// What the line breaking rules of Unicode do not know about a text.
#[derive(Clone, Copy)]
struct Rules {
    /// Letters count as this one.
    letter: Option<char>,
    every_letter: bool,
    every_space: bool,
    line_break: LineBreak,
    language: Language,
}

impl Rules {
    /// `smallest` asks for the smallest width, for which some words count as
    /// cut that otherwise would only be if they had to.
    fn of(style: &ComputedStyle, smallest: bool) -> Self {
        let TextStyle { word_break, line_break, .. } = &style.text;
        let WhiteSpace { spaces, wraps } = style.white_space;
        Self {
            letter: match word_break {
                WordBreak::BreakAll => Some('中'),
                // Digits keep rules of their own.
                WordBreak::KeepAll => Some('a'),
                WordBreak::Normal | WordBreak::Manual | WordBreak::BreakWord => None,
            },
            every_letter: wraps && (*line_break == LineBreak::Anywhere || (smallest && cuts_smallest(style))),
            every_space: wraps && spaces == Spaces::BreakSpaces,
            line_break: *line_break,
            language: style.text.language,
        }
    }

    fn is_plain(&self) -> bool {
        self.letter.is_none() && !self.every_letter && !self.every_space && self.line_break == LineBreak::Auto
    }
}

/// Whether a character is one of the centred punctuation marks that
/// `line-break: loose` lets start a line in Chinese and Japanese.
fn is_centered_punctuation(c: char) -> bool {
    matches!(
        c,
        '\u{30fb}'
            | '\u{ff1a}'
            | '\u{ff1b}'
            | '\u{ff65}'
            | '\u{203c}'
            | '\u{2047}'
            | '\u{2048}'
            | '\u{2049}'
            | '\u{ff01}'
            | '\u{ff1f}'
    )
}

fn is_iteration_mark(c: char) -> bool {
    matches!(c, '\u{3005}' | '\u{303b}' | '\u{309d}' | '\u{309e}' | '\u{30fd}' | '\u{30fe}')
}

fn is_wide(c: char) -> bool {
    matches!(
        CodePointMapData::<EastAsianWidth>::new().get(c),
        EastAsianWidth::Ambiguous | EastAsianWidth::Fullwidth | EastAsianWidth::Wide
    )
}

/// The classes of the letters around a place where a line may break.
fn around(text: &str, at: usize) -> Option<(char, char)> {
    let before = text[..at].chars().next_back()?;
    let after = text[at..].chars().next()?;
    Some((before, after))
}

fn is_class_id(prev: char, rules: &Rules) -> bool {
    break_property(prev as u32) == BreakClass::Ideographic
        || (rules.letter == Some('中') && prev.is_alphanumeric())
}

/// Whether marks that belong to words of these languages can start lines.
fn is_cjk(language: Language) -> bool {
    matches!(language.name(), "ja" | "zh")
}

/// Whether the `line-break` property forbids a break that Unicode allows.
/// <https://drafts.csswg.org/css-text-3/#line-break-property>
fn line_break_forbids(text: &str, at: usize, rules: &Rules) -> bool {
    let mode = rules.line_break;
    if matches!(mode, LineBreak::Auto | LineBreak::Anywhere) {
        return false;
    }
    let Some((prev, next)) = around(text, at) else { return false };
    let loose = mode == LineBreak::Loose;
    let cjk = is_cjk(rules.language);
    let prev_class = break_property(prev as u32);
    let next_class = break_property(next as u32);
    if matches!(next, '\u{301c}' | '\u{30a0}') {
        return !(cjk && matches!(mode, LineBreak::Loose | LineBreak::Normal));
    }
    if matches!(next, '\u{2010}' | '\u{2013}') {
        return !(loose && is_class_id(prev, rules));
    }
    if is_centered_punctuation(next) {
        return !(loose && cjk);
    }
    if next_class == BreakClass::Postfix && is_wide(next) {
        return !(loose && cjk);
    }
    if prev_class == BreakClass::Prefix && is_wide(prev) {
        return !(loose && cjk);
    }
    if is_iteration_mark(next) || next_class == BreakClass::Inseparable {
        return !loose;
    }
    if next_class == BreakClass::ConditionalJapaneseStarter {
        return mode == LineBreak::Strict;
    }
    false
}

/// Whether the `line-break` property adds a break that Unicode does not allow.
fn line_break_adds(text: &str, at: usize, rules: &Rules) -> bool {
    let mode = rules.line_break;
    if matches!(mode, LineBreak::Auto | LineBreak::Anywhere) {
        return false;
    }
    let Some((prev, next)) = around(text, at) else { return false };
    let loose = mode == LineBreak::Loose;
    let cjk = is_cjk(rules.language);
    if matches!(next, '\u{301c}' | '\u{30a0}') {
        return cjk && matches!(mode, LineBreak::Loose | LineBreak::Normal);
    }
    if matches!(next, '\u{2010}' | '\u{2013}') {
        return loose && is_class_id(prev, rules);
    }
    let prev_class = break_property(prev as u32);
    let next_class = break_property(next as u32);
    if next_class == BreakClass::ConditionalJapaneseStarter {
        return mode != LineBreak::Strict;
    }
    if is_iteration_mark(next) || next_class == BreakClass::Inseparable {
        return loose;
    }
    if loose && cjk {
        if is_centered_punctuation(next) {
            return true;
        }
        if next_class == BreakClass::Postfix && is_wide(next) {
            return true;
        }
        if prev_class == BreakClass::Prefix && is_wide(prev) {
            return true;
        }
    }
    false
}

/// Where lines may end, and whether they must. `glued` is where the boxes end that
/// lines cannot end beside.
pub fn breaks(text: &str, events: &[Event], smallest: bool, glued: &[usize]) -> Vec<(usize, bool)> {
    let mut found = line_breaks(text, events, (smallest, glued), true);
    // Even `keep-all` leaves these.
    let words = words::breaks(text);
    if !words.is_empty() {
        let manual: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                Event::Text { range, style, .. } if style.text.word_break == WordBreak::Manual => Some(range),
                _ => None,
            })
            .collect();
        let is_manual = |at: &usize| {
            let next = manual.partition_point(|range| range.end < *at);
            manual.get(next).is_some_and(|range| range.start <= *at)
        };
        let words = words.into_iter().filter(|at| !is_manual(at));
        found.extend(words.map(|at| (at, false)));
        tidy(&mut found);
    }
    found
}

fn tidy(found: &mut Vec<(usize, bool)>) {
    found.sort_unstable();
    found.dedup_by(|next, kept| {
        let same = next.0 == kept.0;
        kept.1 |= same && next.1;
        same
    });
}

/// Finds the box that ends at a place, among those in the order of the text. There
/// can be thousands in one paragraph, so not all of them are looked at.
fn box_at<T>(boxes: &[T], at: usize, end: impl Fn(&T) -> usize) -> Option<&T> {
    let found = boxes.binary_search_by_key(&at, |own| {
        count(Work::Box);
        end(own)
    });
    boxes.get(found.ok()?)
}

/// The letters that lines break like around a box, at its start and end, if it
/// is not like other boxes.
fn letters_of(node: &BoxNode) -> Option<[char; 2]> {
    match &node.content {
        _ if node.is_combined => Some(['a'; 2]),
        BoxContent::Ruby(column) => column.ends,
        _ => None,
    }
}

fn line_breaks(
    text: &str,
    events: &[Event],
    (smallest, glued): (bool, &[usize]),
    direct: bool,
) -> Vec<(usize, bool)> {
    let ranges: Vec<(Range<usize>, Rules)> = events
        .iter()
        .filter_map(|event| match event {
            Event::Text { range, style, .. } => Some((range.clone(), Rules::of(style, smallest))),
            _ => None,
        })
        .collect();
    let is_forced = |at: usize, kind| {
        // The end of the text also counts as mandatory.
        kind == BreakOpportunity::Mandatory && text[..at].ends_with(['\n', '\u{85}', '\u{2028}', '\u{2029}'])
    };
    // Lines can end on both sides of boxes, even next to a no-break space.
    let atomics = events.iter().filter_map(|event| match event {
        Event::Atomic { end, node } => Some((*end, letters_of(node))),
        _ => None,
    });
    let has_atomics = atomics.clone().next().is_some();
    // Text in the place of one letter breaks like one.
    let letters: Vec<(usize, [char; 2])> =
        atomics.clone().filter_map(|(end, letters)| Some((end, letters?))).collect();
    // A row of spaces of any kind stays together, unless asked not to.
    let wide_space = |c| c == '\t' || (c != ' ' && hangs(c));
    let has_wide = text.contains(wide_space);
    let allowed = |at: usize, kind| is_forced(at, kind) || !(has_wide && text[at..].starts_with(wide_space));
    let special: Vec<_> = ranges
        .iter()
        .filter(|(_, rules)| !rules.is_plain())
        .map(|(range, rules)| (range.clone(), *rules))
        .collect();
    if special.is_empty() && !has_atomics {
        return linebreaks(text)
            .filter(|(at, kind)| allowed(*at, *kind))
            .map(|(at, kind)| (at, is_forced(at, kind)))
            .collect();
    }

    // With break-spaces alone CSS only adds opportunities. Merge them in
    // source order without copying and remapping the paragraph.
    if direct
        && !has_atomics
        && special.iter().all(|(_, rules)| {
            rules.every_space
                && !rules.every_letter
                && rules.letter.is_none()
                && rules.line_break == LineBreak::Auto
        })
    {
        let mut extra = special
            .iter()
            .flat_map(|(range, _)| {
                let part = &text[range.clone()];
                part.match_indices(|c| c == '\t' || hangs(c)).filter_map(move |(at, space)| {
                    // A preceding Prepend can absorb the space; following
                    // combining marks can extend it. Only ASCII neighbours
                    // guarantee both boundaries without segmentation.
                    let after = at + space.len();
                    let bytes = part.as_bytes();
                    let end = if (at == 0 || bytes[at - 1].is_ascii())
                        && (after == bytes.len() || bytes[after].is_ascii())
                    {
                        after
                    } else {
                        let mut cursor = unicode_segmentation::GraphemeCursor::new(at, part.len(), true);
                        if !cursor.is_boundary(part, 0).unwrap() {
                            return None;
                        }
                        cursor.next_boundary(part, 0).unwrap()?
                    };
                    let end = range.start + end;
                    (end < text.len() && !text[end..].starts_with('\n')).then_some(end)
                })
            })
            .peekable();
        let mut found = Vec::with_capacity(text.len() / 5 + 1);
        for (at, kind) in linebreaks(text) {
            while let Some(end) = extra.next_if(|end| *end < at) {
                found.push((end, false));
            }
            if extra.next_if_eq(&at).is_some() || allowed(at, kind) {
                found.push((at, is_forced(at, kind)));
            }
        }
        return found;
    }

    // The same text with other letters, and where those are in the real one.
    let mut stand_in = String::with_capacity(text.len());
    let mut places: Vec<(usize, usize)> = Vec::new();
    let mut found = Vec::new();
    let length = OBJECT_REPLACEMENT.len_utf8();
    let is_glued = |end: usize| box_at(glued, end, |own| *own).is_some();
    for (end, _) in atomics.filter(|(end, letters)| letters.is_none() && !is_glued(*end)) {
        let start = end - length;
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
        if start > 0 && !is_glued(start) && !text[..start].ends_with(glues) {
            found.push((start, false));
        }
        if end < text.len() && !is_glued(end + length) && !text[end..].starts_with(|c| c == ' ' || glues(c)) {
            found.push((end, false));
        }
    }
    let mut done = 0;
    let copy = |from: usize, to: usize, stand_in: &mut String, places: &mut Vec<(usize, usize)>| {
        for (at, c) in text[from..to].char_indices() {
            let end = from + at + c.len_utf8();
            if c != OBJECT_REPLACEMENT {
                stand_in.push(c);
                places.push((stand_in.len(), end));
                continue;
            }
            match box_at(&letters, end, |(own, _)| *own) {
                Some((_, [first, last])) if first != last => {
                    // Nothing ends between the two.
                    stand_in.extend([*first, '\u{2060}', *last]);
                }
                Some((_, [letter, _])) => stand_in.push(*letter),
                // Lines can still end after a space next to it.
                None if is_glued(end) => stand_in.push('\u{a0}'),
                None => stand_in.push(c),
            }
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

    // Nearly always none, so that this costs nothing.
    let strict: Vec<_> = ranges
        .iter()
        .filter(|(_, rules)| !matches!(rules.line_break, LineBreak::Auto | LineBreak::Anywhere))
        .collect();
    let rules_at = |at: usize| {
        let next = strict.partition_point(|(range, _)| range.end < at);
        strict.get(next).filter(|(range, _)| range.start < at).map(|(_, rules)| *rules)
    };
    for (range, rules) in &strict {
        for (offset, _) in text[range.clone()].char_indices() {
            let at = range.start + offset;
            if at > 0 && line_break_adds(text, at, rules) {
                found.push((at, false));
            }
        }
    }
    let mut places = places.into_iter();
    for (at, kind) in linebreaks(&stand_in) {
        if let Some((_, real)) = places.find(|(place, _)| *place == at)
            && allowed(real, kind)
            && !rules_at(real).is_some_and(|rules| line_break_forbids(text, real, &rules))
        {
            found.push((real, is_forced(real, kind)));
        }
    }
    tidy(&mut found);
    found
}

#[test]
fn localized_case_keeps_source_positions() {
    use crate::fragment::Origin;
    use spook_css::text::Case;
    use spook_dom::NodeId;

    for (lang, case, source, expected) in [
        ("tr-TR", Case::Lower, "I\u{307}Iİ", "iıi"),
        ("tr-Cyrl", Case::Lower, "IСТАНБУЛ", "iстанбул"),
        ("tr-Latn", Case::Lower, "ISTANBUL", "ıstanbul"),
        ("az", Case::Upper, "iki", "İKİ"),
        ("tr", Case::Capitalize, "istanbul izmir", "İstanbul İzmir"),
        ("lt", Case::Lower, "I\u{301}J\u{300}", "i\u{307}\u{301}j\u{307}\u{300}"),
        ("lt", Case::Upper, "i\u{307}\u{301}", "I\u{301}"),
        ("en", Case::Upper, "iki", "IKI"),
        ("fr", Case::Capitalize, "un·e député·e", "Un·e Député·e"),
    ] {
        let mut style = ComputedStyle::default();
        style.text.language = Language::new(lang);
        style.text.transform.case = Some(case);
        let origin = Some(Origin { node: NodeId::from_bits(1), at: 0 });
        let item = InlineItem::Text { text: format!("{source}!"), node: None, style: style.into(), origin };
        let (text, _, steps) = collect(&[item], &ComputedStyle::default());
        assert_eq!(text, format!("{expected}!"));
        assert_eq!(steps.source(expected.len()) as usize, source.len());
    }
}

#[test]
fn greek_iota_subscript_expands_at_its_source() {
    let mut style = ComputedStyle::default();
    style.text.language = Language::new("el");
    style.text.transform.case = Some(spook_css::text::Case::Upper);
    let origin = Some(crate::fragment::Origin { node: spook_dom::NodeId::from_bits(1), at: 0 });
    let item = InlineItem::Text { text: "ᾳβα\u{345}γ".into(), node: None, style: style.into(), origin };
    let (text, _, steps) = collect(&[item], &ComputedStyle::default());
    assert_eq!(text, "ΑΙΒΑΙΓ");
    assert_eq!([0, 2, 4, 6, 8, 10].map(|at| steps.source(at)), [0, 0, 3, 5, 5, 9]);
}

#[test]
fn case_uses_word_context() {
    use spook_css::text::Case;
    for (lang, case, source, expected) in [
        ("NL", Case::Capitalize, "ijsLand mijn ij", "IJsLand Mijn IJ"),
        ("en", Case::Capitalize, "ijsLand", "IjsLand"),
        ("el", Case::Upper, "ήσουν ή εγώ Νεράιδα", "ΗΣΟΥΝ Ή ΕΓΩ ΝΕΡΑΪΔΑ"),
    ] {
        let mut style = ComputedStyle::default();
        style.text.language = Language::new(lang);
        style.text.transform.case = Some(case);
        let item = InlineItem::Text { text: source.into(), node: None, style: style.into(), origin: None };
        assert_eq!(collect(&[item], &ComputedStyle::default()).0, expected);
    }
}

#[test]
fn space_breaks_match_mapped_breaks() {
    for text in ["ab-  c\t\tde\n  f\n\nhi! z ", "é \u{301}a\u{600}  語\u{3000}文\t\u{2028}b"] {
        let mut style = ComputedStyle::default();
        style.white_space = WhiteSpace { spaces: Spaces::BreakSpaces, wraps: true };
        for (at, _) in text.char_indices() {
            let event = |range, style| Event::Text { range, style, node: None, origin: None };
            let events =
                [event(0..at, ComputedStyle::default().into()), event(at..text.len(), style.clone().into())];
            assert_eq!(breaks(text, &events, false, &[]), line_breaks(text, &events, (false, &[]), false));
        }
    }
}
