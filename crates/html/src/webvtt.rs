//! WebVTT files, cue text and its DOM representation:
//! <https://w3c.github.io/webvtt/#webvtt-cue-text-parsing-rules>

mod file;

use crate::character_references::decode;
use crate::tree_builder::MAX_DEPTH;
pub use file::{Cue, File, FileError, MAX_FILE_BYTES, Region, Settings, parse_file};
use spook_dom::{Attribute, Document, NodeData, NodeId};

/// Geometry shared by cues referencing the same live VTTRegion. The author
/// supplied string id can change and is not unique across tracks.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CaptionRegion {
    pub identity: u64,
    pub width: f64,
    pub lines: u32,
    pub region_anchor: [f64; 2],
    pub viewport_anchor: [f64; 2],
}

/// One active cue for presentation. Keep its box separate from adjacent cues.
#[derive(Clone, Debug, PartialEq)]
pub struct Caption {
    /// Opaque cue and insertion identifiers. Equal text may occupy different lines.
    pub identity: Option<(u64, u64)>,
    pub region: Option<CaptionRegion>,
    /// The text track's fallback language, independent of the document.
    pub language: String,
    pub text: String,
    pub settings: Settings,
    /// Sorted, non-overlapping byte ranges in the decoded text. Gaps are plain.
    pub spans: Vec<CaptionSpan>,
    /// Disjoint pairs in the same decoded byte coordinates as the spans.
    pub ruby: Vec<CaptionRuby>,
    /// CSS plaintext direction for each renderable hard line. The first
    /// paragraph also determines the automatic position alignment.
    pub rtl: [bool; MAX_CAPTION_ROWS],
    /// Direction when CSS folds all segment breaks into a single paragraph.
    pub joined_rtl: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CaptionRuby {
    pub start: usize,
    pub annotation: usize,
    pub end: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CaptionStyle {
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CaptionSpan {
    /// None for the current phrase, Some(true) for past, Some(false) for future.
    pub past: Option<bool>,
    pub range: std::ops::Range<usize>,
    pub style: CaptionStyle,
    /// Tags from outermost to innermost, with one cascade per tag.
    pub scopes: Vec<CaptionScope>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CaptionScope {
    /// WebVTT node name, before conversion to an HTML element.
    pub tag: &'static str,
    pub classes: Vec<String>,
    pub language: Option<String>,
    pub voice: Option<String>,
}

/// Do not truncate a language into a different, potentially matching tag.
pub fn caption_language(language: &str) -> String {
    if language.len() > 255 {
        return String::new();
    }
    language.trim_ascii().to_ascii_lowercase()
}

/// Shared budget across all showing tracks in a single video.
pub const MAX_CAPTION_ROWS: usize = 16;

/// After this many styled spans per cue, keep displaying the remaining text plain.
pub const MAX_CAPTION_SPANS: usize = 32;
const MAX_CLASSES_PER_SPAN: usize = 8;
const MAX_SCOPES_PER_SPAN: usize = 8;

struct OpenCaption<'a> {
    start: usize,
    annotation: bool,
    style: CaptionStyle,
    classes: &'a str,
    language: Option<String>,
    voice: Option<String>,
}

/// UAX #9 P2/P3. Isolate contents cannot supply the paragraph's first
/// strong character. Keep the nesting count across markup boundaries.
#[derive(Default)]
struct Direction {
    first: Option<bool>,
    line: usize,
    isolates: usize,
    resolved: bool,
}

impl Direction {
    fn push(&mut self, rtl: &mut [bool], text: &str, annotation: bool) {
        for part in text.split_inclusive('\n') {
            if self.line >= rtl.len() && self.first.is_some() {
                break;
            }
            if !annotation && !self.resolved {
                let outside = part.chars().filter(|&c| {
                    match c {
                        '\u{2066}'..='\u{2068}' => self.isolates += 1,
                        '\u{2069}' => self.isolates = self.isolates.saturating_sub(1),
                        _ => return self.isolates == 0,
                    }
                    false
                });
                if let Some(strong) = spook_dom::first_strong(outside) {
                    self.first.get_or_insert(strong);
                    if let Some(direction) = rtl.get_mut(self.line) {
                        *direction = strong;
                    }
                    self.resolved = true;
                }
            }
            if part.ends_with('\n') {
                self.line += 1;
                self.isolates = 0;
                self.resolved = false;
            }
        }
    }
}

// Script-created cues can contain raw CR. Unlike whitespace inside an
// annotation, CR doesn't end a tag name or class (WebVTT §6.4).
fn tag_parts(tag: &str) -> (&str, &str) {
    tag.split_once(['\t', '\n', '\x0c', ' ']).unwrap_or((tag, ""))
}

fn annotation_text(annotation: &str) -> String {
    spaced(decode(annotation, false).split_ascii_whitespace())
}

fn mapped_tag(name: &str, top: Option<&str>) -> Option<(&'static str, &'static str)> {
    Some(match name {
        "c" => ("c", "span"),
        "v" => ("v", "span"),
        "lang" => ("lang", "span"),
        "i" => ("i", "i"),
        "b" => ("b", "b"),
        "u" => ("u", "u"),
        "ruby" => ("ruby", "ruby"),
        "rt" if top == Some("ruby") => ("rt", "rt"),
        _ => return None,
    })
}

fn close<T>(open: &mut Vec<(&str, T)>, end: &str) {
    let top = open.last().map(|&(name, _)| name);
    if top == Some("rt") && end == "ruby" {
        open.pop();
        open.pop();
    } else if top == Some(end) {
        open.pop();
    }
}

/// Keep the offsets as remaining source lengths, just like the data pass.
/// Entity decoding and whitespace folding cannot shift a boundary.
fn timestamps(input: &str, interval: std::ops::Range<f64>) -> Vec<(usize, f64)> {
    let mut markers = Vec::new();
    let mut rest = input;
    let mut last = interval.start;
    while last < interval.end && markers.len() < MAX_CAPTION_SPANS - 1 {
        let Some((_, tail)) = rest.split_once('<') else { break };
        let Some((tag, tail)) = tail.split_once('>') else { break };
        rest = tail;
        if let Some(at) = file::seconds(tag)
            && at > last
            && at < interval.end
        {
            markers.push((rest.len(), at));
            last = at;
        }
    }
    markers
}

impl Caption {
    fn finish_rt(&mut self, open: &mut [(&str, OpenCaption<'_>)]) {
        let [.., ("ruby", base), ("rt", rt)] = open else { return };
        let start = base.start;
        let annotation = rt.start;
        let end = self.text.len();
        // Another rt in the same ruby annotates only the intervening base.
        base.start = end;
        if start < annotation
            && annotation < end
            && self.ruby.len() < MAX_CAPTION_SPANS / 2
            && self.ruby.last().is_none_or(|previous| previous.end <= start)
            && self.spans.last().is_some_and(|span| span.range.end == end)
            && !self.text[start..end].contains('\n')
        {
            self.ruby.push(CaptionRuby { start, annotation, end });
        }
    }

    /// Keep the cue parser's nesting rules without allocating nodes in the
    /// playing document. Decode only data, so escaped tags stay literal.
    pub fn parse(input: &str, settings: Settings) -> Self {
        Self::sample(input, settings, 0.0..0.0, 0.0).0
    }

    /// Absolute media times. Return the next visual transition separately
    /// from cue membership so it never generates enter/exit events.
    pub fn sample(
        input: &str,
        settings: Settings,
        interval: std::ops::Range<f64>,
        time: f64,
    ) -> (Self, Option<f64>) {
        Self::decode_sample(input, settings, interval, time, false)
    }

    /// The display cascade can change after sampling, without a new
    /// timeline event. Keep decoded spaces and tabs for that later choice.
    pub fn for_display(
        input: &str,
        settings: Settings,
        interval: std::ops::Range<f64>,
        time: f64,
    ) -> (Self, Option<f64>) {
        Self::decode_sample(input, settings, interval, time, true)
    }

    fn decode_sample(
        mut input: &str,
        settings: Settings,
        interval: std::ops::Range<f64>,
        time: f64,
        preserve: bool,
    ) -> (Self, Option<f64>) {
        let markers = timestamps(input, interval);
        let mut phrase = 0usize;
        let mut phrase_start = 0;
        let mut direction = Direction::default();
        let mut next: Option<f64> = None;
        let mut cue = Self {
            identity: None,
            region: None,
            language: String::new(),
            text: String::new(),
            settings,
            spans: Vec::new(),
            ruby: Vec::new(),
            rtl: [false; MAX_CAPTION_ROWS],
            joined_rtl: false,
        };
        let mut open: Vec<(&'static str, OpenCaption<'_>)> = Vec::new();
        let mut after_cr = false;
        loop {
            let (data, tag) = input.split_once('<').unwrap_or((input, ""));
            let style = open.last().map(|(_, tag)| tag.style).unwrap_or_default();
            let annotation = open.last().is_some_and(|(_, tag)| tag.annotation);
            let start = cue.text.len();
            // Always normalize CRLF, including across tags and references.
            let decoded;
            let data = if data.contains('&') {
                decoded = decode(data, false);
                &decoded
            } else {
                data
            };
            for c in data.chars() {
                match c {
                    '\n' if after_cr => {}
                    '\r' | '\n' => cue.text.push('\n'),
                    ' ' | '\t' if preserve => cue.text.push(c),
                    ' ' | '\t' if !cue.text.ends_with(' ') => cue.text.push(' '),
                    ' ' | '\t' => {}
                    _ => cue.text.push(c),
                }
                after_cr = c == '\r';
            }
            // Read decoded text before applying the presentation budgets:
            // even an unpaired or unshaped rt is still annotation text.
            direction.push(&mut cue.rtl, &cue.text[start..], annotation);
            if start < cue.text.len()
                && (!open.is_empty() || !markers.is_empty())
                && cue.spans.len() < MAX_CAPTION_SPANS
            {
                // WebVTT §8.2.2: a later timestamp must be strictly behind
                // playback, or an earlier one strictly ahead. Neither matches
                // the current phrase (including both sides at equality).
                let before = phrase.checked_sub(1).map(|i| markers[i].1);
                let after = markers.get(phrase).map(|m| m.1);
                let (past, wake) = if before.is_some_and(|at| at > time) {
                    (Some(false), before)
                } else if after.is_some_and(|at| at < time) {
                    (Some(true), None)
                } else {
                    (None, after.map(f64::next_up))
                };
                if let Some(at) = wake {
                    next = Some(next.map_or(at, |old| old.min(at)));
                }
                let mut scopes = Vec::new();
                let mut left = MAX_CLASSES_PER_SPAN;
                for &(name, ref tag) in open.iter().rev().take(MAX_SCOPES_PER_SPAN) {
                    let classes: Vec<_> = tag
                        .classes
                        .split('.')
                        .filter(|s| !s.is_empty())
                        .take(left)
                        .map(str::to_owned)
                        .collect();
                    left -= classes.len();
                    scopes.push(CaptionScope {
                        tag: name,
                        classes,
                        language: tag.language.clone(),
                        voice: tag.voice.clone(),
                    });
                }
                scopes.reverse();
                if let Some(last) = cue.spans.last_mut()
                    && last.range.end == start
                    && last.past == past
                    && last.range.start >= phrase_start
                    && last.style == style
                    && last.scopes == scopes
                {
                    last.range.end = cue.text.len();
                } else if !markers.is_empty() || style != CaptionStyle::default() || !scopes.is_empty() {
                    cue.spans.push(CaptionSpan { range: start..cue.text.len(), past, style, scopes });
                }
            }
            let Some((tag, rest)) = tag.split_once('>') else {
                cue.finish_rt(&mut open);
                cue.joined_rtl = direction.first.unwrap_or(false);
                return (cue, next);
            };
            input = rest;
            if markers.get(phrase).is_some_and(|m| m.0 == rest.len()) {
                phrase += 1;
                phrase_start = cue.text.len();
                continue;
            }
            if let Some(end) = tag.strip_prefix('/') {
                if matches!(end, "rt" | "ruby") {
                    cue.finish_rt(&mut open);
                }
                close(&mut open, end);
            } else if open.len() < MAX_DEPTH {
                let (head, annotation) = tag_parts(tag);
                let (name, classes) = head.split_once('.').unwrap_or((head, ""));
                if let Some((name, _)) = mapped_tag(name, open.last().map(|&(name, _)| name)) {
                    let mut nested = style;
                    match name {
                        "b" => nested.bold = true,
                        "i" => nested.italic = true,
                        "u" => nested.underline = true,
                        _ => {}
                    }
                    let language = (name == "lang").then(|| caption_language(&decode(annotation, false)));
                    // Reject oversized annotations whole: truncation could
                    // accidentally select a different speaker.
                    let voice = (name == "v").then(|| annotation_text(annotation)).filter(|s| s.len() <= 255);
                    let start = cue.text.len();
                    let annotation = name == "rt" || open.last().is_some_and(|(_, tag)| tag.annotation);
                    let tag = OpenCaption { start, annotation, style: nested, classes, language, voice };
                    open.push((name, tag));
                }
            }
        }
    }
}

pub fn caption_text(input: &str) -> String {
    Caption::parse(input, Settings::default()).text
}

/// Makes a fresh fragment in `owner`. Only the elements and attributes in the
/// WebVTT mapping can be made here. In particular, decoded text is never markup.
pub fn parse_cue_text(document: &mut Document, owner: NodeId, mut input: &str) -> NodeId {
    let outer = document.set_current(owner);
    let fragment = document.create(NodeData::Fragment);
    // Keep the cue tag names: three different ones become spans.
    let mut open = Vec::new();
    let current = |open: &[(&str, NodeId)]| open.last().map_or(fragment, |&(_, node)| node);
    while !input.is_empty() {
        let Some(rest) = input.strip_prefix('<') else {
            let end = input.find('<').unwrap_or(input.len());
            let node = document.create(NodeData::Text(decode(&input[..end], false)));
            document.append(current(&open), node);
            input = &input[end..];
            continue;
        };
        // In every tag state, both '>' and end of input finish the token.
        let (tag, rest) = rest.split_once('>').unwrap_or((rest, ""));
        input = rest;
        let top = open.last().map(|&(name, _)| name);
        if let Some(end) = tag.strip_prefix('/') {
            close(&mut open, end);
        } else if tag.as_bytes().first().is_some_and(u8::is_ascii_digit) {
            if let Some(data) = timestamp(tag) {
                let target = "timestamp".to_owned();
                let node = document.create(NodeData::ProcessingInstruction { target, data });
                document.append(current(&open), node);
            }
        } else {
            if open.len() >= MAX_DEPTH {
                continue;
            }
            let (head, annotation) = tag_parts(tag);
            let mut parts = head.split('.');
            let name = parts.next().unwrap_or_default();
            let Some((name, html)) = mapped_tag(name, top) else { continue };
            let mut attributes = Vec::new();
            let classes = spaced(parts);
            if !classes.is_empty() {
                attributes.push(Attribute::new("class", classes));
            }
            if matches!(name, "v" | "lang") {
                let attr = if name == "v" { "title" } else { "lang" };
                let value = annotation_text(annotation);
                attributes.push(Attribute::new(attr, value));
            }
            let node = document.create_element(html, attributes);
            document.append(current(&open), node);
            open.push((name, node));
        }
    }
    document.set_current(outer);
    fragment
}

fn spaced<'a>(words: impl Iterator<Item = &'a str>) -> String {
    let mut result = String::new();
    for word in words.filter(|word| !word.is_empty()) {
        if !result.is_empty() {
            result.push(' ');
        }
        result.push_str(word);
    }
    result
}

/// Collect a complete WebVTT timestamp and serialize it with hours. Keep the
/// digits as text so that long hours cannot overflow or lose milliseconds.
fn timestamp(tag: &str) -> Option<String> {
    let (hours, minutes, seconds, millis) = clock_parts(tag)?;
    Some(format!("{hours:0>2}:{minutes}:{seconds}.{millis}"))
}

fn clock_parts(tag: &str) -> Option<(&str, &str, &str, &str)> {
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    let pair = |part: &str| part.len() == 2 && digits(part) && part < "60";
    let (clock, millis) = tag.split_once('.')?;
    let (before, seconds) = clock.rsplit_once(':')?;
    let (hours, minutes) = before.split_once(':').unwrap_or(("00", before));
    if !digits(hours) || !pair(minutes) || !pair(seconds) || millis.len() != 3 || !digits(millis) {
        return None;
    }
    Some((hours.trim_start_matches('0'), minutes, seconds, millis))
}
