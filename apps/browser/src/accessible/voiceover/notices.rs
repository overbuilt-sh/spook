//! What VoiceOver gets to hear when something happens.

use super::answers::{Outline, live};
use super::roles::WEB_AREA;
use crate::accessible::scene::{Event, Key, is_field};
use spook_engine::accessibility::{Node, State};

#[derive(Debug, PartialEq)]
pub enum Notice {
    /// Something happened to this.
    About(Key, &'static str),
    /// These words are read, after or in place of others.
    Say { words: String, is_urgent: bool },
}

/// Longer ones are of no use to anybody.
const MOST: usize = 2000;

pub fn notices(outline: Outline, events: &[Event]) -> Vec<Notice> {
    let mut found = Vec::new();
    let mut told: Vec<Key> = Vec::new();
    let mut say = |key: Key, words: &str, found: &mut Vec<Notice>| {
        let Some((region, node)) = region(outline, key) else { return };
        let is_whole = node.details.as_ref().is_some_and(|details| details.is_atomic);
        let words = if is_whole {
            if told.contains(&region) {
                return;
            }
            told.push(region);
            text_in(outline, region)
        } else {
            words.to_owned()
        };
        let words: String = words.trim().chars().take(MOST).collect();
        if !words.is_empty() {
            found.push(Notice::Say { words, is_urgent: live(node) == Some("assertive") });
        }
    };
    let focus = outline.focus();
    for event in events {
        match event {
            Event::Focused(_) => {
                found.extend(focus.map(|key| Notice::About(key, "AXFocusedUIElementChanged")));
            }
            Event::Renamed(key @ Key::Node(..)) => {
                found.push(Notice::About(*key, "AXTitleChanged"));
            }
            Event::Changed(key) | Event::Marked(key) => found.push(Notice::About(*key, "AXValueChanged")),
            Event::Rewritten { key, new, .. } => {
                if outline.0.node(*key).is_some_and(is_field) {
                    found.push(Notice::About(*key, "AXValueChanged"));
                } else {
                    say(*key, new, &mut found);
                }
            }
            Event::Switched(key, State::Expanded, _) => {
                found.push(Notice::About(*key, "AXExpandedChanged"));
            }
            Event::Switched(key, State::Selected, true) => {
                let around = outline.parent(*key);
                found.extend(around.map(|key| Notice::About(key, "AXSelectedChildrenChanged")));
            }
            Event::Caret(key, _) | Event::Selected(key) => {
                let field = std::iter::successors(Some(*key), |key| outline.0.parent(*key))
                    .find(|key| outline.0.node(*key).is_some_and(is_field));
                let place = field.or_else(|| outline.0.document_of(*key));
                let notice = place.map(|key| Notice::About(key, "AXSelectedTextChanged"));
                found.extend(notice.filter(|notice| !found.contains(notice)));
            }
            Event::Added(_, _, key) => say(*key, &text_in(outline, *key), &mut found),
            // VoiceOver goes to the page then, so only if the user is there.
            Event::Loaded(key) => {
                let has_focus = focus.is_some_and(|focus| outline.is_in(focus, *key));
                if has_focus && outline.kind(*key).0 == WEB_AREA {
                    found.push(Notice::About(*key, "AXLoadComplete"));
                }
            }
            _ => {}
        }
    }
    found
}

/// The part of the page around something whose changes are read.
fn region<'a>(outline: Outline<'a>, key: Key) -> Option<(Key, &'a Node)> {
    let mut around = std::iter::successors(Some(key), |key| outline.0.parent(*key));
    let (key, node) = around.find_map(|key| {
        let node = outline.0.node(key)?;
        live(node).map(|_| (key, node))
    })?;
    (live(node) != Some("off")).then_some((key, node))
}

fn text_in(outline: Outline, key: Key) -> String {
    let Some(node) = outline.0.node(key) else { return String::new() };
    if !node.name.is_empty() {
        return node.name.clone();
    }
    let parts = outline.0.parts(key).into_iter().map(|key| text_in(outline, key));
    parts.filter(|text| !text.is_empty()).collect::<Vec<_>>().join(" ")
}
