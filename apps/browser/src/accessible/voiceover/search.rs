//! Finding the next or the last thing of some kind, which is how VoiceOver
//! moves through web pages.

use super::answers::{Outline, Value};
use super::roles::{WEB_AREA, is_whole};
use crate::accessible::scene::{Key, is_field, is_landmark};
use spook_engine::accessibility::{Node, Role, State};

#[derive(Debug)]
pub struct Search {
    from: Option<Key>,
    is_back: bool,
    kinds: Vec<String>,
    words: String,
    limit: usize,
    /// Only look at what is directly in it.
    is_shallow: bool,
}

impl Search {
    pub fn read(given: Value) -> Option<Self> {
        let Value::Map(entries) = given else { return None };
        let mut search = Self {
            from: None,
            is_back: false,
            kinds: Vec::new(),
            words: String::new(),
            limit: usize::MAX,
            is_shallow: false,
        };
        for (name, value) in entries {
            match (name.as_str(), value) {
                ("AXStartElement", Value::Item(key)) => search.from = Some(key),
                ("AXDirection", Value::Text(way)) => search.is_back = way == "AXDirectionPrevious",
                ("AXSearchKey", Value::Text(kind)) => search.kinds.push(kind),
                ("AXSearchKey", Value::Many(kinds)) => {
                    search.kinds.extend(kinds.into_iter().filter_map(|kind| match kind {
                        Value::Text(kind) => Some(kind),
                        _ => None,
                    }));
                }
                ("AXSearchText", Value::Text(words)) => search.words = words.to_lowercase(),
                ("AXResultsLimit", Value::Count(limit)) if limit >= 0 => search.limit = limit as usize,
                ("AXImmediateDescendantsOnly", Value::Flag(is_shallow)) => search.is_shallow = is_shallow,
                ("AXImmediateDescendantsOnly", Value::Count(is_shallow)) => {
                    search.is_shallow = is_shallow != 0;
                }
                _ => {}
            }
        }
        Some(search)
    }
}

struct Found {
    key: Key,
    /// The place after all that is in it.
    end: usize,
    /// It is read along with what it is in.
    is_inner: bool,
}

/// All that is in something, in the order that it is read.
fn walk(outline: Outline, key: Key, is_shallow: bool, is_inner: bool, found: &mut Vec<Found>) {
    for child in outline.children(key) {
        let place = found.len();
        found.push(Found { key: child, end: 0, is_inner });
        if !is_shallow {
            let is_whole = is_inner || outline.0.node(child).is_some_and(is_whole);
            walk(outline, child, false, is_whole, found);
        }
        found[place].end = found.len();
    }
}

pub fn search(outline: Outline, inside: Key, search: &Search) -> Vec<Key> {
    let mut all = Vec::new();
    walk(outline, inside, search.is_shallow, false, &mut all);
    let mut start = search.from.filter(|from| *from != inside);
    let place = loop {
        let Some(key) = start else { break None };
        if let Some(place) = all.iter().position(|found| found.key == key) {
            break Some(place);
        }
        start = outline.parent(key).filter(|key| *key != inside);
    };
    let from = search.from.and_then(|key| outline.0.node(key));
    let is_wanted = |found: &&Found| {
        let Some(node) = outline.0.node(found.key) else { return false };
        let is_kind = |kind: &String| match kind.as_str() {
            "AXAnyTypeSearchKey" => !found.is_inner,
            "AXSameTypeSearchKey" => from.is_some_and(|from| from.role == node.role),
            "AXDifferentTypeSearchKey" => from.is_some_and(|from| from.role != node.role),
            "AXHeadingSameLevelSearchKey" => {
                node.role == Role::Heading && from.is_some_and(|from| from.level == node.level)
            }
            kind => is_a(outline, found.key, node, kind),
        };
        (search.kinds.is_empty() && !found.is_inner || search.kinds.iter().any(is_kind))
            && (search.words.is_empty()
                || [&node.name, &node.value, &node.description]
                    .iter()
                    .any(|text| text.to_lowercase().contains(&search.words)))
    };
    let keys = |found: &Found| found.key;
    if search.is_back {
        let before = &all[..place.unwrap_or(all.len())];
        before.iter().rev().filter(is_wanted).take(search.limit).map(keys).collect()
    } else {
        // What is in the thing that it starts from was read with that.
        let after = &all[place.map_or(0, |place| all[place].end)..];
        after.iter().filter(is_wanted).take(search.limit).map(keys).collect()
    }
}

fn is_a(outline: Outline, key: Key, node: &Node, kind: &str) -> bool {
    let has = |state| node.states.has(state);
    let kind = kind.strip_prefix("AX").and_then(|kind| kind.strip_suffix("SearchKey")).unwrap_or(kind);
    if let Some(level) = kind.strip_prefix("HeadingLevel") {
        return node.role == Role::Heading
            && node.level.map(|level| level.to_string()).as_deref() == Some(level);
    }
    match kind {
        "Heading" => node.role == Role::Heading,
        "Link" | "UnvisitedLink" => outline.kind(key).0 == "AXLink",
        "Button" => outline.kind(key).0 == "AXButton",
        "CheckBox" => matches!(node.role, Role::Checkbox | Role::Switch),
        "RadioGroup" => node.role == Role::RadioGroup,
        "TextField" => is_field(node),
        "Control" => {
            is_field(node)
                || matches!(
                    node.role,
                    Role::Button
                        | Role::Checkbox
                        | Role::HtmlInputColor
                        | Role::HtmlInputFile
                        | Role::ListBox
                        | Role::Radio
                        | Role::Slider
                        | Role::Switch
                )
        }
        "Graphic" => outline.kind(key).0 == "AXImage",
        "List" => node.role == Role::List,
        "Table" => matches!(node.role, Role::Table | Role::Grid | Role::TreeGrid),
        "TableSameLevel" => node.role == Role::Table,
        "Outline" => node.role == Role::Tree,
        "Article" => node.role == Role::Article,
        "Blockquote" => node.role == Role::Blockquote,
        "Landmark" => is_landmark(node.role),
        "Frame" => outline.kind(key).0 == WEB_AREA,
        "StaticText" => node.role == Role::Text,
        "LiveRegion" => node.details.as_ref().is_some_and(|details| !matches!(&*details.live, "" | "off")),
        "KeyboardFocusable" => has(State::Focusable),
        _ => false,
    }
}
