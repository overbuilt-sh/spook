//! WebVTT files, cue text and its DOM representation:
//! <https://w3c.github.io/webvtt/#webvtt-cue-text-parsing-rules>

mod file;

use crate::character_references::decode;
use crate::tree_builder::MAX_DEPTH;
pub use file::{Cue, File, FileError, MAX_FILE_BYTES, Region, Settings, parse_file};
use spook_dom::{Attribute, Document, NodeData, NodeId};

/// One active cue for presentation. Keep its box separate from adjacent cues.
#[derive(Debug, PartialEq)]
pub struct Caption {
    /// Opaque cue and insertion identifiers. Equal text may occupy different lines.
    pub identity: Option<(u64, u64)>,
    pub text: String,
    pub settings: Settings,
    /// Sorted, non-overlapping byte ranges in the decoded text. Gaps are plain.
    pub spans: Vec<CaptionSpan>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CaptionStyle {
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
}

#[derive(Debug, PartialEq)]
pub struct CaptionSpan {
    pub range: std::ops::Range<usize>,
    pub style: CaptionStyle,
    /// Tags from outermost to innermost. Classes on one tag cascade together.
    pub classes: Vec<Vec<String>>,
}

/// Shared budget across all showing tracks in a single video.
pub const MAX_CAPTION_ROWS: usize = 16;

/// After this many styled spans per cue, keep displaying the remaining text plain.
pub const MAX_CAPTION_SPANS: usize = 32;
const MAX_CLASSES_PER_SPAN: usize = 8;

fn mapped_tag<'a>(name: &'a str, top: Option<&str>) -> Option<&'a str> {
    match name {
        "c" | "v" | "lang" => Some("span"),
        "i" | "b" | "u" | "ruby" => Some(name),
        "rt" if top == Some("ruby") => Some("rt"),
        _ => None,
    }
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

impl Caption {
    /// Keep the cue parser's nesting rules without allocating nodes in the
    /// playing document. Decode only data, so escaped tags stay literal.
    pub fn parse(mut input: &str, settings: Settings) -> Self {
        let mut cue = Self { identity: None, text: String::new(), settings, spans: Vec::new() };
        let mut open: Vec<(&str, (CaptionStyle, &str))> = Vec::new();
        let mut after_cr = false;
        loop {
            let (data, tag) = input.split_once('<').unwrap_or((input, ""));
            let style = open.last().map(|&(_, (style, _))| style).unwrap_or_default();
            let start = cue.text.len();
            // WebVTT uses white-space: pre-line. Normalize before recording
            // style ranges, including whitespace split by tags or references.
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
                    ' ' | '\t' if !cue.text.ends_with(' ') => cue.text.push(' '),
                    ' ' | '\t' => {}
                    _ => cue.text.push(c),
                }
                after_cr = c == '\r';
            }
            if start < cue.text.len() && !open.is_empty() && cue.spans.len() < MAX_CAPTION_SPANS {
                let mut classes = Vec::new();
                let mut left = MAX_CLASSES_PER_SPAN;
                for &(_, (_, names)) in open.iter().rev() {
                    if names.is_empty() {
                        continue;
                    }
                    let group: Vec<_> =
                        names.split('.').filter(|s| !s.is_empty()).take(left).map(str::to_owned).collect();
                    if !group.is_empty() {
                        left -= group.len();
                        classes.push(group);
                    }
                    if left == 0 {
                        break;
                    }
                }
                classes.reverse();
                if let Some(last) = cue.spans.last_mut()
                    && last.range.end == start
                    && last.style == style
                    && last.classes == classes
                {
                    last.range.end = cue.text.len();
                } else if style != CaptionStyle::default() || !classes.is_empty() {
                    cue.spans.push(CaptionSpan { range: start..cue.text.len(), style, classes });
                }
            }
            let Some((tag, rest)) = tag.split_once('>') else { return cue };
            input = rest;
            if let Some(end) = tag.strip_prefix('/') {
                close(&mut open, end);
            } else if open.len() < MAX_DEPTH {
                let head = tag.split(|c: char| c.is_ascii_whitespace()).next().unwrap_or_default();
                let (name, classes) = head.split_once('.').unwrap_or((head, ""));
                if mapped_tag(name, open.last().map(|&(name, _)| name)).is_some() {
                    let mut nested = style;
                    match name {
                        "b" => nested.bold = true,
                        "i" => nested.italic = true,
                        "u" => nested.underline = true,
                        _ => {}
                    }
                    open.push((name, (nested, classes)));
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
            let (head, annotation) = tag.split_once(|c: char| c.is_ascii_whitespace()).unwrap_or((tag, ""));
            let mut parts = head.split('.');
            let name = parts.next().unwrap_or_default();
            let Some(html) = mapped_tag(name, top) else { continue };
            let mut attributes = Vec::new();
            let classes = spaced(parts);
            if !classes.is_empty() {
                attributes.push(Attribute::new("class", classes));
            }
            if matches!(name, "v" | "lang") {
                let attr = if name == "v" { "title" } else { "lang" };
                let value = spaced(decode(annotation, false).split_ascii_whitespace());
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
