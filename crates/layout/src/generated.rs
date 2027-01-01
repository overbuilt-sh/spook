//! Content that style sheets add: counters, quotes and list markers.
//!
//! <https://drafts.csswg.org/css-content/>,
//! <https://drafts.csswg.org/css-lists/#auto-numbering>

use crate::boxes::MAX_DEPTH;
use spook_css::content::{Content, ContentItem, CounterReset, GeneratedStyle, Quotes};
use spook_css::{ComputedStyle, CounterStyles, Display, Language, StyleMap};
use spook_dom::{Document, NodeId};
use std::collections::HashMap;
use std::rc::Rc;
use unicode_properties::{GeneralCategory, GeneralCategoryGroup, UnicodeGeneralCategory};
use unicode_segmentation::UnicodeSegmentation;

/// Numbers the items of lists by itself.
const LIST_ITEM: &str = "list-item";

/// Elements looked at per page to find where reversed counters start.
const MAX_VISITS: usize = 1_000_000;

#[derive(Clone, PartialEq)]
struct Counter {
    /// The depth of the elements that share it.
    depth: usize,
    value: i32,
    reversed: bool,
}

/// What an element does to counters, in this order.
#[derive(Default)]
struct Changes {
    reset: Vec<CounterReset>,
    /// Without a number it is one step in the direction of the counter.
    increment: Vec<(Rc<str>, Option<i32>)>,
    set: Vec<(Rc<str>, i32)>,
}

/// What an element and all in it do with counters and quotes from outside.
#[derive(Default)]
pub struct Reads {
    uses: Vec<Use>,
    /// How many quotes were open before and after, if that matters.
    quotes: Option<[usize; 2]>,
    /// [`Counters::scope`] around the element.
    scope: usize,
}

struct Use {
    name: Rc<str>,
    /// The depth of the outermost counter that matters.
    depth: usize,
    /// The counters that there were before the element, the outermost first.
    before: Vec<Counter>,
    /// Those after it, if they are others.
    after: Option<Vec<Counter>>,
}

/// Takes note of what an element does.
struct Watch {
    /// The depth of the element.
    depth: usize,
    uses: Vec<Use>,
    /// How many quotes were open before the element.
    quotes: usize,
    uses_quotes: bool,
    /// Whether what follows the element matters.
    looks_ahead: bool,
}

/// The state of all counters at one point in the document.
pub struct Counters<'a> {
    document: &'a Document,
    styles: &'a StyleMap,
    /// For each name the counters that are nested here.
    values: HashMap<Rc<str>, Vec<Counter>>,
    /// The depth and name of each counter, in the order they were made.
    made: Vec<(usize, Rc<str>)>,
    depth: usize,
    /// How many elements without a box are around, which `depth` leaves out.
    passed: usize,
    /// How many quotes are open.
    quotes: usize,
    /// The depth from which on counters may change. Those further out are
    /// outside of an element with style containment.
    scope: usize,
    visits: usize,
    watches: Vec<Watch>,
}

/// Works out where a reversed counter starts, so that it ends at its step.
struct Total<'a> {
    name: &'a str,
    sum: i32,
    /// The last change, unless that was zero.
    step: i32,
}

enum Walk {
    On,
    /// Another counter takes over for the siblings that follow.
    Leave,
    Stop,
}

impl<'a> Counters<'a> {
    pub fn new(document: &'a Document, styles: &'a StyleMap) -> Self {
        let (values, made) = (HashMap::new(), Vec::new());
        let watches = Vec::new();
        Self { document, styles, values, made, depth: 0, passed: 0, quotes: 0, scope: 0, visits: 0, watches }
    }

    /// Those of a box in the margin of a page.
    pub fn in_margin(document: &'a Document, styles: &'a StyleMap, values: HashMap<Rc<str>, i32>) -> Self {
        let mut counters = Self::new(document, styles);
        values.iter().for_each(|(name, value)| counters.reset(name, *value, false));
        counters
    }

    /// Starts to take note of what an element does with counters from outside.
    pub fn watch(&mut self) {
        let (depth, quotes) = (self.depth, self.quotes);
        self.watches.push(Watch { depth, uses: Vec::new(), quotes, uses_quotes: false, looks_ahead: false });
    }

    /// What the element did since then, if that only depends on what is before it.
    pub fn unwatch(&mut self) -> Option<Reads> {
        let watch = self.watches.pop().filter(|watch| !watch.looks_ahead)?;
        let mut uses = watch.uses;
        for known in &mut uses {
            let now = self.nested(&known.name);
            known.after = (now != known.before).then(|| now.to_vec());
        }
        let quotes = watch.uses_quotes.then_some([watch.quotes, self.quotes]);
        Some(Reads { uses, quotes, scope: self.scope })
    }

    /// Does what an element did, if it would do the same again.
    pub fn read_again(&mut self, reads: &Reads) -> bool {
        let is_same = reads.scope == self.scope
            && reads.quotes.is_none_or(|[before, _]| before == self.quotes)
            && reads.uses.iter().all(|known| self.nested(&known.name) == known.before);
        if !is_same {
            return false;
        }
        for Use { name, depth, before, after } in &reads.uses {
            self.note(name, *depth);
            let Some(after) = after else { continue };
            if after.len() > before.len() {
                self.made.push((self.depth, name.clone()));
            }
            self.values.insert(name.clone(), after.clone());
        }
        if let Some([_, after]) = reads.quotes {
            self.note_quotes();
            self.quotes = after;
        }
        true
    }

    fn nested(&self, name: &str) -> &[Counter] {
        self.values.get(name).map_or(&[], |nested| nested)
    }

    /// Tells the elements around that it matters here how many quotes are open.
    fn note_quotes(&mut self) {
        self.watches.iter_mut().for_each(|watch| watch.uses_quotes = true);
    }

    /// Tells the elements around about counters that are used or changed here,
    /// before that is done. `depth` is that of the outermost one.
    fn note(&mut self, name: &Rc<str>, depth: usize) {
        let nested = self.values.get(name).map_or(&[][..], |nested| nested);
        for watch in self.watches.iter_mut().filter(|watch| depth <= watch.depth) {
            if let Some(known) = watch.uses.iter_mut().find(|known| known.name == *name) {
                known.depth = known.depth.min(depth);
                continue;
            }
            let before = nested.iter().filter(|counter| counter.depth <= watch.depth).cloned().collect();
            watch.uses.push(Use { name: name.clone(), depth, before, after: None });
        }
    }

    /// The same for the innermost counter.
    fn note_innermost(&mut self, name: &Rc<str>) {
        self.note(name, self.nested(name).last().map_or(0, |counter| counter.depth));
    }

    /// Goes on to the children of an element. If that is `contained`, they
    /// change nothing outside. Returns what [`Self::ascend`] needs.
    pub fn descend(&mut self, contained: bool) -> Option<(usize, usize)> {
        self.depth += 1;
        contained.then(|| (std::mem::replace(&mut self.scope, self.depth), self.quotes))
    }

    /// Goes back to the parent, whose children's counters end here.
    pub fn ascend(&mut self, around: Option<(usize, usize)>) {
        if let Some((scope, quotes)) = around {
            (self.scope, self.quotes) = (scope, quotes);
        }
        while let Some((_, name)) = self.made.pop_if(|(depth, _)| *depth >= self.depth) {
            self.values.get_mut(&name).and_then(Vec::pop);
        }
        self.depth -= 1;
    }

    /// Goes on to the children of an element without a box. In all browsers,
    /// those share their counters with what is around it.
    pub fn pass(&mut self) {
        self.passed += 1;
    }

    /// Goes back from those.
    pub fn leave(&mut self) {
        self.passed -= 1;
    }

    fn reset(&mut self, name: &Rc<str>, value: i32, reversed: bool) {
        let counter = Counter { depth: self.depth, value, reversed };
        let nested = self.values.entry(name.clone()).or_default();
        match nested.last_mut() {
            // Takes the place of one made by a sibling.
            Some(current) if current.depth == self.depth => *current = counter,
            _ => {
                nested.push(counter);
                self.made.push((self.depth, name.clone()));
            }
        }
    }

    /// The innermost counter, which is made if there is none.
    fn current(&mut self, name: &Rc<str>) -> &mut Counter {
        if self.values.get(name).is_none_or(Vec::is_empty) {
            self.made.push((self.depth, name.clone()));
        }
        let nested = self.values.entry(name.clone()).or_default();
        if nested.is_empty() {
            nested.push(Counter { depth: self.depth, value: 0, reversed: false });
        }
        let last = nested.len() - 1;
        &mut nested[last]
    }

    /// The innermost counter that may change here.
    fn changing(&mut self, name: &Rc<str>) -> &mut Counter {
        self.note_innermost(name);
        let inside = |counter: &Counter| counter.depth >= self.scope;
        if self.scope > 0 && !self.values.get(name).and_then(|nested| nested.last()).is_some_and(inside) {
            self.reset(name, 0, false);
        }
        self.current(name)
    }

    /// What an element does to counters, or a pseudo-element if there is no
    /// `node`. Without a box that is nothing, but lists still number their items:
    /// <https://drafts.csswg.org/css-lists/#counters-without-boxes>
    fn changes(&self, node: Option<NodeId>, style: &ComputedStyle) -> Changes {
        let GeneratedStyle { reset, increment, set, .. } = &*style.generated;
        let has_box = style.display != Display::Contents;
        let reset = reset.as_ref().filter(|_| has_box);
        let [increment, set] = [increment, set].map(|list| list.as_ref().filter(|_| has_box));
        let element = node.and_then(|node| self.document.element(node));
        let name = element.map_or("", |element| element.name.as_str());
        let is_list = matches!(name, "ol" | "ul" | "menu");
        let is_item = style.display == Display::ListItem;
        let mut changes = Changes::default();
        if reset.is_none() && increment.is_none() && set.is_none() && !is_list && !is_item {
            return changes;
        }
        let number = |name: &str| element?.attr(name)?.trim().parse::<i32>().ok();
        let list_item: Rc<str> = LIST_ITEM.into();
        changes.reset.extend(reset.iter().flat_map(|list| list.iter()).cloned());
        let increments = increment.iter().flat_map(|list| list.iter());
        changes.increment.extend(increments.map(|(name, change)| (name.clone(), Some(*change))));
        if is_list && !changes.reset.iter().any(|reset| reset.name == list_item) {
            let reversed = name == "ol" && element.is_some_and(|e| e.attr("reversed").is_some());
            let start = number("start").filter(|_| name == "ol");
            let before =
                |start: i32| if reversed { start.saturating_add(1) } else { start.saturating_sub(1) };
            changes.reset.push(CounterReset { name: list_item.clone(), value: start.map(before), reversed });
        }
        if is_item && !changes.increment.iter().any(|(name, _)| *name == list_item) {
            changes.increment.push((list_item.clone(), None));
        }
        changes.set.extend(number("value").filter(|_| name == "li").map(|value| (list_item, value)));
        changes.set.extend(set.iter().flat_map(|list| list.iter()).cloned());
        changes
    }

    /// How many elements with a box and without one are around the next one.
    pub fn depth(&self) -> [usize; 2] {
        [self.depth, self.passed]
    }

    /// Whether so many elements are around the next one that it is left out.
    pub fn is_too_deep(&self) -> bool {
        self.depth + self.passed > MAX_DEPTH
    }

    /// Applies what an element or a pseudo-element does to counters.
    pub fn enter(&mut self, node: Option<NodeId>, style: &ComputedStyle) {
        let changes = self.changes(node, style);
        for CounterReset { name, value, reversed } in &changes.reset {
            let value = value.unwrap_or_else(|| match node {
                Some(node) if *reversed => self.start(name, node, style),
                _ => 0,
            });
            self.note(name, self.depth);
            self.reset(name, value, *reversed);
        }
        for (name, change) in &changes.increment {
            let counter = self.changing(name);
            let step = if counter.reversed { -1 } else { 1 };
            // It stays the same rather than at the end of the range:
            // https://drafts.csswg.org/css-lists/#propdef-counter-increment
            counter.value = counter.value.checked_add(change.unwrap_or(step)).unwrap_or(counter.value);
        }
        for (name, value) in &changes.set {
            self.changing(name).value = *value;
        }
    }

    /// The first value of a reversed counter made at `node`:
    /// <https://drafts.csswg.org/css-lists/#instantiating-counters>
    fn start(&mut self, name: &str, node: NodeId, style: &ComputedStyle) -> i32 {
        let depth = self.depth;
        let own = self.watches.iter_mut().filter(|watch| depth <= watch.depth);
        own.for_each(|watch| watch.looks_ahead = true);
        let mut total = Total { name, sum: 0, step: 0 };
        let mut walk = self.add(&mut total, Some(node), style);
        if matches!(walk, Walk::On) {
            walk = self.add_inside(&mut total, node, style);
        }
        let (document, styles) = (self.document, self.styles);
        let mut from = node;
        while let Some(parent) = document.flat_parent(from) {
            let mut after = document.flat_children(parent).skip_while(|sibling| *sibling != from).skip(1);
            while let (Walk::On, Some(sibling)) = (&walk, after.next()) {
                walk = self.add_all(&mut total, sibling);
            }
            // What follows a parent without a box is next to this as well.
            let is_passed = styles.get(&parent).is_some_and(|style| style.display == Display::Contents);
            if !is_passed || !matches!(walk, Walk::On) {
                break;
            }
            from = parent;
        }
        total.sum.saturating_add(total.step)
    }

    fn add(&mut self, total: &mut Total, node: Option<NodeId>, style: &ComputedStyle) -> Walk {
        self.visits += 1;
        if self.visits > MAX_VISITS {
            return Walk::Stop;
        }
        let changes = self.changes(node, style);
        let own = |name: &str| name == total.name;
        let increments = changes.increment.iter().filter(|(name, _)| own(name));
        let change = increments.fold(0i32, |sum, (_, change)| sum.saturating_sub(change.unwrap_or(-1)));
        let set = changes.set.iter().rev().find(|(name, _)| own(name));
        if change != 0 {
            total.step = change;
        }
        total.sum = total.sum.saturating_add(set.map_or(change, |(_, value)| *value));
        if set.is_some() { Walk::Stop } else { Walk::On }
    }

    /// Adds up an element that is not the one with the counter.
    fn add_all(&mut self, total: &mut Total, node: NodeId) -> Walk {
        let styles = self.styles;
        let Some(style) = styles.get(&node).filter(|style| style.display != Display::None) else {
            return Walk::On;
        };
        if self.changes(Some(node), style).reset.iter().any(|reset| *reset.name == *total.name) {
            return Walk::Leave;
        }
        match self.add(total, Some(node), style) {
            Walk::On => self.add_inside(total, node, style),
            walk => walk,
        }
    }

    fn add_inside(&mut self, total: &mut Total, node: NodeId, style: &ComputedStyle) -> Walk {
        if style.containment(false).style {
            return Walk::On;
        }
        let shown = |part: &Option<Rc<ComputedStyle>>| {
            part.clone().filter(|style| style.display != Display::None && style.generated.content.is_some())
        };
        let parts = style.parts.as_deref();
        if let Some(style) = parts.and_then(|parts| shown(&parts.before))
            && let Walk::Stop = self.add(total, None, &style)
        {
            return Walk::Stop;
        }
        let document = self.document;
        let content = style.content_part();
        let is_apart = content
            .is_some_and(|content| content.display == Display::None || content.containment(false).style);
        for child in document.flat_children(node) {
            if is_apart && !document.is_first_part(child) {
                continue;
            }
            match self.add_all(total, child) {
                Walk::On => {}
                Walk::Leave if style.display == Display::Contents => return Walk::Leave,
                Walk::Leave => return Walk::On,
                Walk::Stop => return Walk::Stop,
            }
        }
        match parts.and_then(|parts| shown(&parts.after)) {
            Some(style) => self.add(total, None, &style),
            None => Walk::On,
        }
    }

    /// The value of the innermost counter of that name.
    pub fn counter(&mut self, name: &Rc<str>) -> i32 {
        self.note_innermost(name);
        self.current(name).value
    }

    /// The values of all counters of that name, the outermost first.
    pub fn counters(&mut self, name: &Rc<str>) -> Vec<i32> {
        self.note(name, 0);
        self.current(name);
        self.values.get(name).into_iter().flatten().map(|counter| counter.value).collect()
    }

    /// The number of the current list item.
    pub fn list_item(&mut self) -> i32 {
        self.counter(&LIST_ITEM.into())
    }

    /// One part of the content of an element or its pseudo-element, unless that
    /// is a picture.
    pub fn text(
        &mut self,
        item: &ContentItem,
        node: NodeId,
        style: &ComputedStyle,
        names: &CounterStyles,
    ) -> String {
        match item {
            ContentItem::Text(text) => text.to_string(),
            ContentItem::Attribute(name) => {
                let element = self.document.element(node);
                element.and_then(|e| e.attr(&name.to_ascii_lowercase())).unwrap_or("").to_owned()
            }
            ContentItem::Counter(name, style) => names.write(style, self.counter(name)),
            ContentItem::Counters(name, between, style) => {
                let values = self.counters(name).into_iter();
                values.map(|value| names.write(style, value)).collect::<Vec<_>>().join(between)
            }
            ContentItem::Quote { open, visible } => {
                let mark = self.quote(*open, node, &style.quotes);
                if *visible { mark.to_string() } else { String::new() }
            }
            ContentItem::Image(_) | ContentItem::Set(_) => String::new(),
        }
    }

    /// Opens or closes a quote of an element, and returns the mark for it.
    fn quote(&mut self, open: bool, mut node: NodeId, quotes: &Quotes) -> Rc<str> {
        self.note_quotes();
        let level = if open {
            self.quotes += 1;
            self.quotes - 1
        } else {
            let Some(level) = self.quotes.checked_sub(1) else { return "".into() };
            self.quotes = level;
            level
        };
        let side = usize::from(!open);
        let around = |node: NodeId| {
            let parent = self.document.flat_parent(node)?;
            Some((parent, self.styles.get(&parent)?))
        };
        let mut quotes = quotes;
        while *quotes == Quotes::MatchParent
            && let Some((parent, style)) = around(node)
        {
            (node, quotes) = (parent, &style.quotes);
        }
        if let Quotes::Pairs(pairs) = quotes {
            let pair = pairs.get(level.min(pairs.len().saturating_sub(1)));
            return pair.map_or_else(|| "".into(), |pair| pair[side].clone());
        }
        // The language of the element is that of what it quotes.
        let language = around(node).map_or_else(Default::default, |(_, style)| style.text.language);
        crate::quotes::marks(language)[level.min(1)][side].into()
    }
}

/// Where a style sheet adds something to an element.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Part {
    Marker,
    Before,
    After,
}

/// What style sheets add to elements, as those hear it who do not see it.
pub type Spoken = HashMap<(NodeId, Part), String>;

/// Finds that for all elements in `root`.
pub fn spoken(document: &Document, root: NodeId, styles: &StyleMap, names: &CounterStyles) -> Spoken {
    let mut speaker = Speaker { counters: Counters::new(document, styles), names, found: Spoken::new() };
    for child in document.children(root) {
        speaker.element(child);
    }
    speaker.found
}

struct Speaker<'a> {
    counters: Counters<'a>,
    names: &'a CounterStyles,
    found: Spoken,
}

impl Speaker<'_> {
    fn element(&mut self, node: NodeId) {
        let styles = self.counters.styles;
        let Some(style) = styles.get(&node) else { return };
        if style.display == Display::None || self.counters.is_too_deep() {
            return;
        }
        self.counters.enter(Some(node), style);
        let parts = style.parts.as_deref();
        if style.display == Display::ListItem {
            self.marker(node, style);
        }
        let is_passed = style.display == Display::Contents;
        let around = if is_passed {
            self.counters.pass();
            None
        } else {
            self.counters.descend(style.containment(false).style)
        };
        if let Some(before) = parts.and_then(|parts| parts.before.as_deref()) {
            self.part(node, Part::Before, before);
        }
        let document = self.counters.document;
        if let Some(content) = style.content_part() {
            let first = document.flat_children(node).find(|child| document.is_first_part(*child));
            if let Some(first) = first {
                self.element(first);
            }
            if content.display != Display::None && !content.skips_content() {
                self.counters.enter(None, content);
                let around = self.counters.descend(content.containment(false).style);
                let rest = document.flat_children(node).filter(|child| !document.is_first_part(*child));
                rest.for_each(|child| self.element(child));
                self.counters.ascend(around);
            }
        } else {
            document.flat_children(node).for_each(|child| self.element(child));
        }
        if let Some(after) = parts.and_then(|parts| parts.after.as_deref()) {
            self.part(node, Part::After, after);
        }
        if is_passed {
            self.counters.leave();
        } else {
            self.counters.ascend(around);
        }
    }

    fn marker(&mut self, node: NodeId, item: &ComputedStyle) {
        // Whether a `<details>` is open is told in another way.
        if self.counters.document.is_main_summary(node) {
            return;
        }
        let own = item.parts.as_ref().and_then(|parts| parts.marker.as_deref());
        if let Some(own) = own.filter(|own| own.generated.content.is_some()) {
            self.content(node, Part::Marker, own);
        } else if item.list_image.is_none() {
            let text = self.names.marker(&item.list_style, self.counters.list_item());
            self.found.extend(text.map(|text| ((node, Part::Marker), text)));
        }
    }

    fn part(&mut self, node: NodeId, part: Part, style: &ComputedStyle) {
        if style.display == Display::None || style.generated.content.is_none() {
            return;
        }
        self.counters.enter(None, style);
        let around = self.counters.descend(style.containment(false).style);
        self.content(node, part, style);
        self.counters.ascend(around);
    }

    fn content(&mut self, node: NodeId, part: Part, style: &ComputedStyle) {
        let Some(Content { items, alternative }) = style.generated.content.as_deref() else { return };
        let mut write = |items: &[ContentItem]| -> String {
            items.iter().map(|item| self.counters.text(item, node, style, self.names)).collect()
        };
        // Quotes in what shows count for others.
        let shown = write(items);
        let text = alternative.as_deref().map_or(shown, write);
        if !text.is_empty() {
            self.found.insert((node, part), text);
        }
    }
}

/// Where the first letter is, together with the punctuation around it. Without a
/// letter in the text that is all of the punctuation, as nothing else is looked at:
/// <https://drafts.csswg.org/css-pseudo/#first-letter-pattern>
pub fn first_letter(text: &str, language: &Language) -> Option<(usize, usize)> {
    use GeneralCategory::{DashPunctuation, OpenPunctuation, SpaceSeparator};
    let is = |c: char, group| c.general_category_group() == group;
    let is_mark = |c: char| is(c, GeneralCategoryGroup::Mark);
    let is_punctuation = |c: char| is(c, GeneralCategoryGroup::Punctuation);
    let is_space =
        |c: char| c != '\u{3000}' && (c.is_ascii_whitespace() || c.general_category() == SpaceSeparator);
    let start = text.find(|c: char| !c.is_whitespace())?;
    // How far the punctuation goes, and where the letter could be.
    let (mut end, mut at) = (start, start);
    for c in text[start..].chars() {
        let is_part = is_punctuation(c) || at > start && at == end && is_mark(c);
        if !is_part && !(at > start && is_space(c)) {
            break;
        }
        at += c.len_utf8();
        if is_part {
            end = at;
        }
    }
    // A letter with all of its marks, or several that are written as one.
    let Some(letter) = text[at..].graphemes(true).next().filter(|letter| !letter.trim().is_empty()) else {
        return (end > start).then_some((start, end));
    };
    at += letter.len();
    // In Dutch these are one letter.
    let pair = match letter {
        "i" => 'j',
        "I" => 'J',
        _ => '\0',
    };
    if language.name() == "nl" && text[at..].starts_with(pair) {
        at += 1;
    }
    let mut end = at;
    for c in text[at..].chars() {
        let is_closing = is_punctuation(c)
            && !matches!(c.general_category(), OpenPunctuation | DashPunctuation)
            || at == end && is_mark(c);
        // Spaces between words end this.
        if !is_closing && !(is_space(c) && !c.is_ascii_whitespace() && c != '\u{a0}') {
            break;
        }
        at += c.len_utf8();
        if is_closing {
            end = at;
        }
    }
    Some((start, end))
}
