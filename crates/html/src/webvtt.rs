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
    pub text: String,
    pub settings: Settings,
}

/// Shared budget across all showing tracks in a single video.
pub const MAX_CAPTION_ROWS: usize = 16;

/// Plain caption ink, without allocating DOM nodes in the playing document.
/// As in the cue tokenizer, a literal '<' starts a tag even at EOF; a '<'
/// produced by a character reference stays text.
pub fn caption_text(mut input: &str) -> String {
    let mut text = String::new();
    loop {
        let (data, tag) = input.split_once('<').unwrap_or((input, ""));
        text.push_str(&decode(data, false));
        let Some((_, rest)) = tag.split_once('>') else { return text };
        input = rest;
    }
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
            if top == Some("rt") && end == "ruby" {
                open.pop();
                open.pop();
            } else if top == Some(end) {
                open.pop();
            }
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
            // Script-created cues can contain raw CR. Unlike whitespace inside
            // an annotation, CR doesn't end a tag name or class (WebVTT §6.4).
            let (head, annotation) = tag.split_once(['\t', '\n', '\x0c', ' ']).unwrap_or((tag, ""));
            let mut parts = head.split('.');
            let name = parts.next().unwrap_or_default();
            let html = match name {
                "c" | "v" | "lang" => "span",
                "i" | "b" | "u" | "ruby" => name,
                "rt" if top == Some("ruby") => "rt",
                _ => continue,
            };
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
