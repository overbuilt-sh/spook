//! What there is to know about each thing, by the names that macOS has for it.
//!
//! References: <https://developer.apple.com/documentation/appkit/nsaccessibility>,
//! <https://w3c.github.io/core-aam/>

use super::flow::Flow;
use super::roles::{Kind, WEB_AREA, is_plain, is_pressable, is_whole, kind};
use super::search::{Search, search};
use crate::accessible::Act;
use crate::accessible::scene::{Key, Scene, SurfaceId, is_field};
use crate::accessible::text::{Unit, line, part, slice};
use spook_engine::accessibility::{Details, Mark, Naming, Node, Role, Spot, State};
use std::ops::Range;

/// A place in the text of a page.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Marker {
    pub surface: SurfaceId,
    pub spot: Spot,
}

/// Something that macOS asks with or that it gets. Places are in the window,
/// and ranges count in UTF-16, as all of macOS does.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Text(String),
    /// A text that could have fonts and colors.
    Rich(String),
    Number(f64),
    Count(i64),
    Flag(bool),
    Address(String),
    Item(Key),
    Items(Vec<Key>),
    Many(Vec<Value>),
    Map(Vec<(String, Value)>),
    Range(Range<usize>),
    Point([f32; 2]),
    Corner([f32; 4]),
    Size([f32; 4]),
    Area([f32; 4]),
    Marker(Marker),
    Markers([Marker; 2]),
    Window(u64),
}

/// How many UTF-16 units these many characters are.
fn units(text: &str, characters: usize) -> usize {
    text.chars().take(characters).map(char::len_utf16).sum()
}

/// How many characters these many units are.
fn characters(text: &str, units: usize) -> usize {
    let ends = text.chars().scan(0, |sum, c| {
        *sum += c.len_utf16();
        Some(*sum)
    });
    ends.take_while(|end| *end <= units).count()
}

fn details(node: &Node) -> Option<&Details> {
    node.details.as_deref()
}

/// How changes in something are told, if they are.
pub fn live(node: &Node) -> Option<&str> {
    details(node).map(|details| &*details.live).filter(|live| !live.is_empty())
}

/// All windows as macOS sees them. What only is there for its looks is left
/// out, and texts are things of their own.
#[derive(Clone, Copy)]
pub struct Outline<'a>(pub &'a Scene);

const ALWAYS: [&str; 17] = [
    "AXRole",
    "AXSubrole",
    "AXRoleDescription",
    "AXTitle",
    "AXDescription",
    "AXHelp",
    "AXValue",
    "AXParent",
    "AXChildren",
    "AXChildrenInNavigationOrder",
    "AXWindow",
    "AXTopLevelUIElement",
    "AXPosition",
    "AXSize",
    "AXEnabled",
    "AXFocused",
    "AXDOMIdentifier",
];

/// Those that are only there if there is something to say.
const SOMETIMES: [&str; 50] = [
    "AXARIAAtomic",
    "AXARIAColumnCount",
    "AXARIAColumnIndex",
    "AXARIACurrent",
    "AXARIALive",
    "AXARIAPosInSet",
    "AXARIARowCount",
    "AXARIARowIndex",
    "AXARIASetSize",
    "AXColumnCount",
    "AXColumnHeaderUIElements",
    "AXColumnIndexRange",
    "AXDisclosureLevel",
    "AXElementBusy",
    "AXEndTextMarker",
    "AXExpanded",
    "AXHasPopup",
    "AXHeader",
    "AXIndex",
    "AXInsertionPointLineNumber",
    "AXInvalid",
    "AXKeyShortcutsValue",
    "AXLanguage",
    "AXLinkedUIElements",
    "AXLoaded",
    "AXLoadingProgress",
    "AXMaxValue",
    "AXMinValue",
    "AXModal",
    "AXNumberOfCharacters",
    "AXOrientation",
    "AXPlaceholderValue",
    "AXRequired",
    "AXRowCount",
    "AXRowHeaderUIElements",
    "AXRowIndexRange",
    "AXRows",
    "AXSelected",
    "AXSelectedChildren",
    "AXSelectedRows",
    "AXSelectedText",
    "AXSelectedTextMarkerRange",
    "AXSelectedTextRange",
    "AXSortDirection",
    "AXStartTextMarker",
    "AXTabs",
    "AXURL",
    "AXValueDescription",
    "AXVisibleCharacterRange",
    "AXVisibleRows",
];

const SEARCHES: [&str; 2] = ["AXUIElementsForSearchPredicate", "AXUIElementCountForSearchPredicate"];

const FIELD_QUESTIONS: [&str; 8] = [
    "AXAttributedStringForRange",
    "AXBoundsForRange",
    "AXLineForIndex",
    "AXRangeForIndex",
    "AXRangeForLine",
    "AXRangeForPosition",
    "AXStringForRange",
    "AXStyleRangeForIndex",
];

const PAGE_QUESTIONS: [&str; 34] = [
    "AXAttributedStringForTextMarkerRange",
    "AXAttributedStringForTextMarkerRangeWithOptions",
    "AXBoundsForTextMarkerRange",
    "AXEndTextMarkerForBounds",
    "AXIndexForTextMarker",
    "AXLeftLineTextMarkerRangeForTextMarker",
    "AXLeftWordTextMarkerRangeForTextMarker",
    "AXLengthForTextMarkerRange",
    "AXLineForTextMarker",
    "AXLineTextMarkerRangeForTextMarker",
    "AXNextLineEndTextMarkerForTextMarker",
    "AXNextParagraphEndTextMarkerForTextMarker",
    "AXNextSentenceEndTextMarkerForTextMarker",
    "AXNextTextMarkerForTextMarker",
    "AXNextWordEndTextMarkerForTextMarker",
    "AXParagraphTextMarkerRangeForTextMarker",
    "AXPreviousLineStartTextMarkerForTextMarker",
    "AXPreviousParagraphStartTextMarkerForTextMarker",
    "AXPreviousSentenceStartTextMarkerForTextMarker",
    "AXPreviousTextMarkerForTextMarker",
    "AXPreviousWordStartTextMarkerForTextMarker",
    "AXRightLineTextMarkerRangeForTextMarker",
    "AXRightWordTextMarkerRangeForTextMarker",
    "AXSentenceTextMarkerRangeForTextMarker",
    "AXStartTextMarkerForBounds",
    "AXStringForTextMarkerRange",
    "AXStyleTextMarkerRangeForTextMarker",
    "AXTextMarkerForIndex",
    "AXTextMarkerForPosition",
    "AXTextMarkerIsValid",
    "AXTextMarkerRangeForLine",
    "AXTextMarkerRangeForUIElement",
    "AXTextMarkerRangeForUnorderedTextMarkers",
    "AXUIElementForTextMarker",
];

impl Outline<'_> {
    // Which things there are.

    fn is_ignored(self, key: Key) -> bool {
        // The parts of the interface are no documents that someone reads.
        let is_panel = || self.0.parent(key) == self.0.window_of(key).map(|window| Key::Window(window.id));
        self.0.node(key).is_none_or(is_plain) || !self.0.is_in_page(key) && is_panel()
    }

    pub fn children(self, key: Key) -> Vec<Key> {
        if self.0.node(key).is_some_and(|node| node.role.is_leaf() || is_field(node) && !self.is_editor(key))
        {
            return Vec::new();
        }
        let mut found = Vec::new();
        let mut next = self.0.parts(key);
        next.reverse();
        while let Some(key) = next.pop() {
            if self.is_ignored(key) {
                next.extend(self.0.parts(key).into_iter().rev());
            } else {
                found.push(key);
            }
        }
        found
    }

    /// Whether it is a field that can have more than text in it.
    fn is_editor(self, key: Key) -> bool {
        !self.0.children(key).is_empty()
    }

    /// `None` if that is the window.
    pub fn parent(self, key: Key) -> Option<Key> {
        let mut around = std::iter::successors(self.0.parent(key), |key| self.0.parent(*key));
        around
            .find(|key| !matches!(key, Key::Node(..)) || !self.is_ignored(*key))
            .filter(|key| matches!(key, Key::Node(..)))
    }

    pub fn is_in(self, key: Key, around: Key) -> bool {
        std::iter::successors(Some(key), |key| self.0.parent(*key)).any(|key| key == around)
    }

    /// The nearest thing that is not left out.
    fn nearest(self, key: Key) -> Option<Key> {
        if self.is_ignored(key) { self.parent(key) } else { Some(key) }
    }

    /// What has the focus in the window that has it.
    pub fn focus(self) -> Option<Key> {
        self.nearest(self.0.focus()?)
    }

    pub fn at(self, window: u64, [x, y]: [f32; 2]) -> Option<Key> {
        let mut found = self.nearest(self.0.at(Key::Window(window), x, y)?)?;
        // What is in a button is the button.
        let around: Vec<Key> = std::iter::successors(Some(found), |key| self.parent(*key)).collect();
        if let Some(whole) = around.into_iter().rev().find(|key| self.0.node(*key).is_some_and(is_whole)) {
            found = whole;
        }
        // Texts are not in the scene as children, but they are here.
        let holds = |key: &Key| {
            let area = self.0.area(*key);
            area.is_some_and(|[left, top, width, height]| {
                x >= left && y >= top && x < left + width && y < top + height
            })
        };
        let text = || self.children(found).into_iter().find(holds);
        if self.0.node(found).is_some_and(is_whole) { Some(found) } else { text().or(Some(found)) }
    }

    pub fn kind(self, key: Key) -> Kind {
        let is_page = || self.0.is_in_page(key) && self.0.document_of(key) == Some(key);
        self.0.node(key).map_or(("AXUnknown", "", ""), |node| kind(node, is_page()))
    }

    // Texts.

    /// The text of a field.
    pub fn text(self, key: Key) -> String {
        let text = self.0.content(key).text;
        let is_secret = self
            .0
            .node(key)
            .is_some_and(|node| node.role == Role::HtmlInputPassword || node.states.has(State::Protected));
        if is_secret { "•".repeat(text.chars().count()) } else { text }
    }

    fn flow(self, key: Key) -> Flow {
        let Key::Node(surface, _) = key else { return Flow::default() };
        Flow::of(self, surface)
    }

    /// The selection in a page from its start to its end, or the caret.
    fn selection(self, key: Key, flow: &Flow) -> Option<[Marker; 2]> {
        let Key::Node(surface, _) = key else { return None };
        let selected = self.0.selection_in(surface).and_then(|spots| {
            let [a, b] = spots.map(|spot| flow.index(self, Marker { surface, spot }));
            Some([a?.min(b?), a?.max(b?)])
        });
        let [from, to] = selected.unwrap_or([0, 0]);
        Some([flow.marker(from)?, flow.marker(to)?])
    }

    // Answers.

    pub fn names(self, key: Key) -> Vec<&'static str> {
        let mut names = ALWAYS.to_vec();
        names.extend(SOMETIMES.into_iter().filter(|name| self.attribute(key, name).is_some()));
        names
    }

    pub fn questions(self, key: Key) -> Vec<&'static str> {
        let mut names = SEARCHES.to_vec();
        if self.kind(key).0 == WEB_AREA {
            names.extend(PAGE_QUESTIONS);
        }
        if self.0.node(key).is_some_and(is_field) {
            names.extend(FIELD_QUESTIONS);
        }
        names
    }

    pub fn attribute(self, key: Key, name: &str) -> Option<Value> {
        let node = self.0.node(key)?;
        let has = |state| node.states.has(state);
        let known =
            |text: &str| Some(text).filter(|text| !text.is_empty()).map(|t| Value::Text(t.to_owned()));
        let more = details(node);
        let kind = self.kind(key);
        let is_page = kind.0 == WEB_AREA;
        // What people see is a title, and what only authors say is a description.
        let is_title = node.role.naming() == Naming::Content;
        match name {
            "AXRole" => known(kind.0),
            "AXSubrole" => known(kind.1),
            "AXRoleDescription" => {
                more.and_then(|more| known(&more.role_description)).or_else(|| known(kind.2))
            }
            "AXTitle" if is_title && kind.0 != "AXStaticText" => known(&node.name),
            "AXDescription" if !is_title && node.role != Role::Text => known(&node.name),
            "AXHelp" => known(&node.description),
            "AXValue" => self.value(key, node, kind),
            "AXParent" | "AXTopLevelUIElement" | "AXWindow" => {
                let parent = if name == "AXParent" { self.parent(key) } else { None };
                parent.map(Value::Item).or_else(|| Some(Value::Window(self.0.window_of(key)?.id)))
            }
            "AXChildren" | "AXChildrenInNavigationOrder" => Some(Value::Items(self.children(key))),
            "AXPosition" => self.0.area(key).map(Value::Corner),
            "AXSize" => self.0.area(key).map(Value::Size),
            "AXEnabled" => Some(Value::Flag(!has(State::Disabled))),
            "AXFocused" => Some(Value::Flag(self.focus() == Some(key))),
            "AXDOMIdentifier" => more.and_then(|more| known(&more.name_in_page)),
            "AXExpanded" if has(State::Expandable) => Some(Value::Flag(has(State::Expanded))),
            "AXSelected" if has(State::Selectable) || has(State::Selected) => {
                Some(Value::Flag(has(State::Selected)))
            }
            "AXRequired" if has(State::Required) => Some(Value::Flag(true)),
            "AXInvalid" if has(State::Invalid) => known("true"),
            "AXModal" if has(State::Modal) => Some(Value::Flag(true)),
            "AXHasPopup" if has(State::HasPopup) => Some(Value::Flag(true)),
            "AXElementBusy" if has(State::Busy) => Some(Value::Flag(true)),
            "AXARIACurrent" if has(State::Current) => known("true"),
            "AXOrientation" if has(State::Horizontal) => known("AXHorizontalOrientation"),
            "AXOrientation" if has(State::Vertical) => known("AXVerticalOrientation"),
            "AXMinValue" => node.range?.min.map(Value::Number),
            "AXMaxValue" => node.range?.max.map(Value::Number),
            "AXValueDescription" if node.range.is_some() => known(&node.value),
            "AXDisclosureLevel" if node.role == Role::TreeItem => {
                Some(Value::Count(i64::from(node.level?) - 1))
            }
            "AXARIAPosInSet" => Some(Value::Count(node.place?[0].into())),
            "AXARIASetSize" => Some(Value::Count(node.place?[1].into())),
            "AXLanguage" => known(&more?.language),
            "AXPlaceholderValue" => known(&more?.placeholder),
            "AXKeyShortcutsValue" => known(&more?.shortcuts),
            "AXARIALive" => known(live(node)?),
            "AXARIAAtomic" if live(node).is_some() => Some(Value::Flag(more?.is_atomic)),
            "AXSortDirection" => match &*more?.sort {
                "ascending" => known("AXAscendingSortDirection"),
                "descending" => known("AXDescendingSortDirection"),
                _ => None,
            },
            "AXURL" => Some(&more?.address).filter(|to| !to.is_empty()).cloned().map(Value::Address),
            "AXLinkedUIElements" => {
                let Key::Node(surface, _) = key else { return None };
                let more = more?;
                let ids = more.controls.iter().chain(&more.flows_to);
                let found: Vec<Key> = ids.filter_map(|id| self.nearest(Key::Node(surface, *id))).collect();
                let has_some = !more.controls.is_empty() || !more.flows_to.is_empty();
                has_some.then_some(Value::Items(found))
            }
            "AXTabs" if node.role == Role::TabList => Some(Value::Items(self.children(key))),
            "AXSelectedChildren"
                if matches!(node.role, Role::TabList | Role::ListBox | Role::Tree | Role::RadioGroup) =>
            {
                let mut chosen = self.children(key);
                chosen.retain(|key| {
                    let node = self.0.node(*key);
                    node.is_some_and(|node| {
                        node.states.has(State::Selected) || node.checked == Some(Mark::On)
                    })
                });
                Some(Value::Items(chosen))
            }
            "AXLoaded" if is_page => Some(Value::Flag(true)),
            "AXLoadingProgress" if is_page => Some(Value::Number(1.0)),
            "AXStartTextMarker" if is_page => self.flow(key).marker(0).map(Value::Marker),
            "AXEndTextMarker" if is_page => {
                let flow = self.flow(key);
                flow.marker(flow.len()).map(Value::Marker)
            }
            "AXSelectedTextMarkerRange" if is_page => {
                self.selection(key, &self.flow(key)).map(Value::Markers)
            }
            // VoiceOver passes over pages that seem to have no text.
            "AXVisibleCharacterRange" if is_page => {
                let flow = self.flow(key);
                Some(Value::Range(0..units(&flow.text, flow.len()).max(1)))
            }
            _ if is_field(node) => self.field(key, name),
            _ => self.grid(key, node, name),
        }
    }

    fn value(self, key: Key, node: &Node, kind: Kind) -> Option<Value> {
        let mark = |mark: Mark| match mark {
            Mark::Off => 0,
            Mark::On => 1,
            Mark::Mixed => 2,
        };
        if let Some(own) = node.checked.or(node.pressed) {
            return Some(Value::Count(mark(own)));
        }
        match node.role {
            Role::Text | Role::Option => Some(Value::Text(node.name.clone())),
            Role::Tab => Some(Value::Count(node.states.has(State::Selected).into())),
            Role::Heading => Some(Value::Count(node.level?.into())),
            _ if node.range.is_some() => node.range?.now.map(Value::Number),
            _ if is_field(node) => Some(Value::Text(self.text(key))),
            _ if kind.0 == WEB_AREA || node.value.is_empty() => None,
            _ => Some(Value::Text(node.value.clone())),
        }
    }

    /// What there is to know about the text in a field.
    fn field(self, key: Key, name: &str) -> Option<Value> {
        let text = self.text(key);
        let caret = || self.0.caret_in(key).map(|at| (at, at));
        let selected = || self.0.selected_in(key).or_else(caret);
        match name {
            "AXNumberOfCharacters" => Some(Value::Count(units(&text, usize::MAX) as i64)),
            "AXVisibleCharacterRange" => Some(Value::Range(0..units(&text, usize::MAX))),
            "AXSelectedText" => {
                Some(Value::Text(selected().map(|(from, to)| slice(&text, from..to)).unwrap_or_default()))
            }
            "AXSelectedTextRange" => {
                let (from, to) = selected().unwrap_or((0, 0));
                Some(Value::Range(units(&text, from)..units(&text, to)))
            }
            "AXInsertionPointLineNumber" => {
                let (at, _) = caret()?;
                let starts = self.0.line_starts(key);
                Some(Value::Count(starts.iter().filter(|start| **start <= at).count().max(1) as i64 - 1))
            }
            _ => None,
        }
    }

    /// What there is to know about tables and what is in them.
    fn grid(self, key: Key, node: &Node, name: &str) -> Option<Value> {
        let count = |number: usize| Some(Value::Count(number as i64));
        let more = details(node);
        match node.role {
            Role::Table | Role::Grid | Role::TreeGrid => {
                let rows = || self.0.rows(key);
                let keys = || rows().into_iter().map(|(row, _)| row);
                let is_chosen =
                    |key: &Key| self.0.node(*key).is_some_and(|node| node.states.has(State::Selected));
                match name {
                    "AXRowCount" => count(rows().len()),
                    "AXColumnCount" => count(rows().iter().map(|row| self.0.width(row)).max().unwrap_or(0)),
                    "AXRows" | "AXVisibleRows" => Some(Value::Items(keys().collect())),
                    "AXSelectedRows" => Some(Value::Items(keys().filter(is_chosen).collect())),
                    "AXHeader" => {
                        let (row, cells) = rows().into_iter().next()?;
                        let is_header =
                            |key: Key| self.0.node(key).is_some_and(|node| node.role == Role::ColumnHeader);
                        let is_all = !cells.is_empty() && cells.iter().all(|(_, cell)| is_header(*cell));
                        is_all.then_some(Value::Item(row))
                    }
                    "AXARIAColumnCount" => Some(Value::Count(more?.cells[0]?.into())),
                    "AXARIARowCount" => Some(Value::Count(more?.cells[1]?.into())),
                    _ => None,
                }
            }
            Role::Row if name == "AXIndex" => {
                let is_table = |key: &Key| {
                    let node = self.0.node(*key);
                    node.is_some_and(|n| matches!(n.role, Role::Table | Role::Grid | Role::TreeGrid))
                };
                let mut around = std::iter::successors(self.0.parent(key), |key| self.0.parent(*key));
                let rows = self.0.rows(around.find(is_table)?);
                count(rows.iter().position(|(row, _)| *row == key)?)
            }
            Role::Cell | Role::GridCell | Role::ColumnHeader | Role::RowHeader => {
                if name == "AXARIAColumnIndex" {
                    return Some(Value::Count(more?.cells[0]?.into()));
                }
                if name == "AXARIARowIndex" {
                    return Some(Value::Count(more?.cells[1]?.into()));
                }
                let place = || self.0.position(key);
                let span = |axis: usize| {
                    let start = place()?.1[axis];
                    Some(Value::Range(start..start + self.0.spans(key)[axis].max(1) as usize))
                };
                let headers = |role| {
                    let (table, at) = place()?;
                    Some(Value::Items(self.0.headers(table, at, role)))
                        .filter(|own| *own != Value::Items(vec![]))
                };
                match name {
                    "AXColumnIndexRange" => span(0),
                    "AXRowIndexRange" => span(1),
                    "AXColumnHeaderUIElements" => headers(Role::ColumnHeader),
                    "AXRowHeaderUIElements" => headers(Role::RowHeader),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// Answers a question that comes with something.
    pub fn answer(self, key: Key, name: &str, given: Value) -> Option<Value> {
        match name {
            "AXUIElementsForSearchPredicate" => Some(Value::Items(search(self, key, &Search::read(given)?))),
            "AXUIElementCountForSearchPredicate" => {
                Some(Value::Count(search(self, key, &Search::read(given)?).len() as i64))
            }
            _ if name.contains("TextMarker") => self.answer_page(key, name, given),
            _ => self.answer_field(key, name, given),
        }
    }

    fn answer_field(self, key: Key, name: &str, given: Value) -> Option<Value> {
        let text = self.text(key);
        let own = |range: &Range<usize>| characters(&text, range.start)..characters(&text, range.end);
        let range = |own: Range<usize>| Value::Range(units(&text, own.start)..units(&text, own.end));
        let starts = || self.0.line_starts(key);
        Some(match (name, given) {
            ("AXStringForRange", Value::Range(at)) => Value::Text(slice(&text, own(&at))),
            ("AXAttributedStringForRange", Value::Range(at)) => Value::Rich(slice(&text, own(&at))),
            ("AXBoundsForRange", Value::Range(at)) => {
                let at = own(&at);
                Value::Area(self.0.area_of(key, at.start, at.end)?)
            }
            ("AXLineForIndex", Value::Count(at)) => {
                let at = characters(&text, usize::try_from(at).ok()?);
                Value::Count(starts().iter().filter(|start| **start <= at).count().max(1) as i64 - 1)
            }
            ("AXRangeForLine", Value::Count(number)) => {
                range(line(&text, *starts().get(usize::try_from(number).ok()?)?, &starts()))
            }
            ("AXRangeForPosition", Value::Point([x, y])) => {
                let at = self.0.character_at(key, x, y)?;
                range(at..at + 1)
            }
            ("AXRangeForIndex", Value::Count(at)) => {
                range(part(&text, characters(&text, usize::try_from(at).ok()?), Unit::Character))
            }
            ("AXStyleRangeForIndex", Value::Count(_)) => range(0..text.chars().count()),
            _ => return None,
        })
    }

    fn answer_page(self, key: Key, name: &str, given: Value) -> Option<Value> {
        let flow = self.flow(key);
        let index = |marker: Marker| flow.index(self, marker);
        let marker = |index: usize| flow.marker(index).map(Value::Marker);
        let markers =
            |range: Range<usize>| Some(Value::Markers([flow.marker(range.start)?, flow.marker(range.end)?]));
        match given {
            Value::Item(item) if name == "AXTextMarkerRangeForUIElement" => markers(flow.range(self, item)?),
            Value::Many(all) if name == "AXTextMarkerRangeForUnorderedTextMarkers" => {
                let [Value::Marker(a), Value::Marker(b)] = all[..] else { return None };
                let (a, b) = (index(a)?, index(b)?);
                markers(a.min(b)..a.max(b))
            }
            Value::Map(entries) if name == "AXAttributedStringForTextMarkerRangeWithOptions" => {
                let range = entries.into_iter().find(|(name, _)| name == "AXTextMarkerRange")?.1;
                self.answer_page(key, "AXAttributedStringForTextMarkerRange", range)
            }
            Value::Count(at) => match name {
                "AXTextMarkerForIndex" => marker(characters(&flow.text, usize::try_from(at).ok()?)),
                "AXTextMarkerRangeForLine" => {
                    let mut line = flow.line(0);
                    for _ in 0..at {
                        if line.end >= flow.len() {
                            return None;
                        }
                        line = flow.line(line.end);
                    }
                    markers(line)
                }
                _ => None,
            },
            Value::Point(at) if name == "AXTextMarkerForPosition" => marker(flow.at(self, at)?),
            Value::Area([x, y, width, height]) => match name {
                "AXStartTextMarkerForBounds" => marker(flow.at(self, [x, y])?),
                "AXEndTextMarkerForBounds" => marker(flow.at(self, [x + width, y + height])?),
                _ => None,
            },
            Value::Markers([from, to]) => {
                let (from, to) = (index(from)?, index(to)?);
                let range = from.min(to)..from.max(to);
                match name {
                    "AXStringForTextMarkerRange" => Some(Value::Text(slice(&flow.text, range))),
                    "AXAttributedStringForTextMarkerRange" => Some(Value::Rich(slice(&flow.text, range))),
                    "AXLengthForTextMarkerRange" => {
                        Some(Value::Count(units(&slice(&flow.text, range), usize::MAX) as i64))
                    }
                    "AXBoundsForTextMarkerRange" => flow.area(self, range).map(Value::Area),
                    _ => None,
                }
            }
            Value::Marker(at) => {
                let own = index(at);
                if name == "AXTextMarkerIsValid" {
                    return Some(Value::Flag(own.is_some()));
                }
                self.answer_marker(&flow, name, own?)
            }
            _ => None,
        }
    }

    fn answer_marker(self, flow: &Flow, name: &str, at: usize) -> Option<Value> {
        let marker = |index: usize| flow.marker(index).map(Value::Marker);
        let markers =
            |range: Range<usize>| Some(Value::Markers([flow.marker(range.start)?, flow.marker(range.end)?]));
        let before = at.saturating_sub(1);
        let whole = |index: usize, unit: Unit| match unit {
            // Paragraphs end where there is a line break.
            Unit::Line => flow.line(index),
            Unit::All => flow.part(index, Unit::Line),
            unit => flow.part(index, unit),
        };
        // The end of a word is before the spaces after it.
        let end = |range: Range<usize>| {
            let text = slice(&flow.text, range.clone());
            range.start + text.trim_end().chars().count()
        };
        let next_end = |unit: Unit| {
            let own = end(whole(at, unit));
            if own > at { own } else { end(whole(whole(at, unit).end.min(flow.len()), unit)).max(at) }
        };
        let (rest, unit) = [
            ("Word", Unit::Word),
            ("Line", Unit::Line),
            ("Sentence", Unit::Sentence),
            ("Paragraph", Unit::All),
        ]
        .into_iter()
        .find(|(word, _)| name.contains(word))
        .map_or((name.to_owned(), Unit::Character), |(word, unit)| (name.replacen(word, "*", 1), unit));
        match rest.as_str() {
            "AXIndexForTextMarker" => Some(Value::Count(units(&flow.text, at) as i64)),
            "AXUIElementForTextMarker" => Some(Value::Item(self.nearest(flow.key_at(at)?)?)),
            "AXNextTextMarkerForTextMarker" => (at < flow.len()).then(|| marker(at + 1))?,
            "AXPreviousTextMarkerForTextMarker" => (at > 0).then(|| marker(before))?,
            "AXStyleTextMarkerRangeForTextMarker" => markers(flow.range(self, flow.key_at(at)?)?),
            "AX*ForTextMarker" => {
                let (mut number, mut line) = (0, flow.line(0));
                while line.end <= at && line.end < flow.len() {
                    (number, line) = (number + 1, flow.line(line.end));
                }
                Some(Value::Count(number))
            }
            "AX*TextMarkerRangeForTextMarker" | "AXRight*TextMarkerRangeForTextMarker" => {
                markers(whole(at, unit))
            }
            "AXLeft*TextMarkerRangeForTextMarker" => markers(whole(before, unit)),
            "AXNext*EndTextMarkerForTextMarker" => marker(next_end(unit)),
            "AXPrevious*StartTextMarkerForTextMarker" => marker(whole(before, unit).start),
            _ => None,
        }
    }

    // What can be done.

    pub fn actions(self, key: Key) -> Vec<&'static str> {
        let Some(node) = self.0.node(key) else { return Vec::new() };
        let mut actions = Vec::new();
        if is_pressable(node) && !node.states.has(State::Disabled) {
            actions.push("AXPress");
        }
        if matches!(node.role, Role::Slider | Role::SpinButton)
            && !node.states.has(State::Disabled)
            && !node.states.has(State::ReadOnly)
        {
            actions.extend(["AXIncrement", "AXDecrement"]);
        }
        actions.push("AXScrollToVisible");
        actions
    }

    pub fn action(self, key: Key, name: &str) -> Option<Act> {
        let step = |sign: f64| {
            let node = self.0.node(key)?;
            if node.states.has(State::Disabled) || node.states.has(State::ReadOnly) {
                return None;
            }
            let range = node.range?;
            if range.increment.is_some() {
                return Some(Act::StepRange { increase: sign > 0.0 });
            }
            let (low, high) = (range.min.unwrap_or(f64::MIN), range.max.unwrap_or(f64::MAX));
            // Nobody says how large the steps are.
            let is_wide = range.min.is_some() && range.max.is_some();
            let by = if is_wide { ((high - low) / 20.0).max(f64::MIN_POSITIVE) } else { 1.0 };
            let by = if range.now?.fract() == 0.0 && by < 1.0 && high - low >= 10.0 { 1.0 } else { by };
            Some(Act::SetValue((range.now? + sign * by).clamp(low, high)))
        };
        match name {
            "AXPress" => Some(Act::Press),
            "AXIncrement" => step(1.0),
            "AXDecrement" => step(-1.0),
            "AXScrollToVisible" => Some(Act::Reveal),
            _ => None,
        }
    }

    pub fn can_set(self, key: Key, name: &str) -> bool {
        let Some(node) = self.0.node(key) else { return false };
        let can_write = is_field(node)
            && node.states.has(State::Editable)
            && !node.states.has(State::ReadOnly)
            && !node.states.has(State::Disabled);
        match name {
            "AXFocused" => node.states.has(State::Focusable) || self.kind(key).0 == WEB_AREA,
            "AXValue" => {
                can_write
                    || node.role == Role::Slider
                        && !node.states.has(State::Disabled)
                        && !node.states.has(State::ReadOnly)
            }
            "AXSelectedTextRange" => is_field(node),
            "AXSelectedTextMarkerRange" => self.kind(key).0 == WEB_AREA,
            _ => false,
        }
    }

    /// What has to be done for something to be so.
    pub fn set(self, key: Key, name: &str, value: Value) -> Option<Act> {
        if !self.can_set(key, name) {
            return None;
        }
        match (name, value) {
            ("AXFocused", Value::Flag(true) | Value::Count(1)) => Some(Act::Focus),
            ("AXValue", Value::Text(text)) => Some(Act::Write(text)),
            ("AXValue", Value::Number(number)) => Some(Act::SetValue(number)),
            ("AXValue", Value::Count(number)) => Some(Act::SetValue(number as f64)),
            ("AXSelectedTextRange", Value::Range(range)) => {
                let text = self.text(key);
                let spot = |at: usize| self.0.spot(key, characters(&text, at));
                Some(Act::Select([spot(range.start)?, spot(range.end)?]))
            }
            ("AXSelectedTextMarkerRange", Value::Markers(markers)) => {
                Some(Act::Select(markers.map(|m| m.spot)))
            }
            _ => None,
        }
    }
}
