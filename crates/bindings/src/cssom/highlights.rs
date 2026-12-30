//! <https://drafts.csswg.org/css-highlight-api-1/>

use crate::dom::range::{self, LiveRange, Point, RangeState};
use crate::webidl::Member::{Attr, Get, Method, OrderedMap, OrderedSet};
use crate::webidl::{Cx, Interface, State, interface};
use indexmap::IndexMap;
use spook_dom::{Document, NodeId};
use spook_js::{JsResult, JsString, ObjectId, Tracer, Value};
use std::cell::{Cell, RefCell};
use std::cmp::Ordering;
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;

/// Insertion numbers survive deletions. Neither clear nor delete has to
/// keep dead objects alive for iterators.
struct Entries<K, V> {
    items: IndexMap<K, (usize, V)>,
    next: usize,
}

impl<K, V> Default for Entries<K, V> {
    fn default() -> Self {
        Self { items: IndexMap::new(), next: 0 }
    }
}

impl<K: Eq + Hash, V> Entries<K, V> {
    fn set(&mut self, key: K, value: V) {
        if let Some((_, old)) = self.items.get_mut(&key) {
            *old = value;
        } else {
            self.items.insert(key, (self.next, value));
            self.next += 1;
        }
    }

    fn next(&self, cursor: &mut usize) -> Option<(&K, &V)> {
        let index = self.items.partition_point(|_, (order, _)| *order < *cursor);
        let (key, (order, value)) = self.items.get_index(index)?;
        *cursor = *order + 1;
        Some((key, value))
    }
}

enum Bounds {
    Live(Rc<LiveRange>),
    Static(Point, Point),
}

impl Bounds {
    fn points(&self) -> (Point, Point) {
        match self {
            Self::Live(range) => (range.start.get(), range.end.get()),
            Self::Static(start, end) => (*start, *end),
        }
    }

    /// Static ranges can become valid or invalid again after a DOM edit.
    #[cfg(test)]
    fn in_document(&self, document: &Document, root: NodeId) -> Option<(Point, Point)> {
        self.checked(document, root, &mut |node| range::length(document, node))
    }

    fn checked(
        &self,
        document: &Document,
        root: NodeId,
        length: &mut impl FnMut(NodeId) -> u32,
    ) -> Option<(Point, Point)> {
        let (start, end) = self.points();
        if start == end || document.shadow_including_root(start.0) != root {
            return None;
        }
        if start.0 != end.0 && document.root_of(start.0) != document.root_of(end.0) {
            return None;
        }
        if matches!(self, Self::Static(..)) && (start.1 > length(start.0) || end.1 > length(end.0)) {
            return None;
        }
        (range::compare(document, start, end) == Ordering::Less).then_some((start, end))
    }
}

fn abstract_range(cx: &mut Cx, value: Value) -> JsResult<(ObjectId, Bounds)> {
    if let Some(object) = value.as_object() {
        if let Some(range) = cx.state_of::<RangeState>(value) {
            return Ok((object, Bounds::Live(range.live.clone())));
        }
        if let Some((start, end)) = range::static_points(cx, value) {
            return Ok((object, Bounds::Static(start, end)));
        }
    }
    cx.type_error("Expected a Range or StaticRange")
}

struct Highlight {
    ranges: RefCell<Entries<ObjectId, Bounds>>,
    priority: Cell<i32>,
    kind: Cell<&'static str>,
}

impl State for Highlight {
    fn trace(&self, tracer: &mut Tracer) {
        self.ranges.borrow().items.keys().for_each(|object| tracer.object(*object));
    }
}

pub const HIGHLIGHT: Interface = interface("Highlight")
    .constructor(0, |cx| {
        let mut ranges = Entries::default();
        for value in cx.args() {
            let (object, bounds) = abstract_range(cx, value)?;
            ranges.set(object, bounds);
        }
        cx.construct(Highlight {
            ranges: RefCell::new(ranges),
            priority: Cell::new(0),
            kind: Cell::new("highlight"),
        })
    })
    .members(&[
        Attr(
            "priority",
            |cx| Ok(cx.state::<Highlight>()?.priority.get().into()),
            |cx| {
                let priority = cx.long(0)?;
                cx.state::<Highlight>()?.priority.set(priority);
                Ok(Value::Undefined)
            },
        ),
        Attr(
            "type",
            |cx| {
                let kind = cx.state::<Highlight>()?.kind.get();
                cx.new_string(kind)
            },
            |cx| {
                let value = cx.string(0)?;
                // Web IDL enum attributes ignore unrecognized strings.
                let kinds = ["highlight", "spelling-error", "grammar-error"];
                if let Some(kind) = kinds.into_iter().find(|kind| *kind == value) {
                    cx.state::<Highlight>()?.kind.set(kind);
                }
                Ok(Value::Undefined)
            },
        ),
        Get("size", |cx| Ok(cx.state::<Highlight>()?.ranges.borrow().items.len().into())),
        Method("has", 1, |cx| {
            let (key, _) = abstract_range(cx, cx.arg(0))?;
            Ok(cx.state::<Highlight>()?.ranges.borrow().items.contains_key(&key).into())
        }),
        Method("add", 1, |cx| {
            let (key, bounds) = abstract_range(cx, cx.arg(0))?;
            cx.state::<Highlight>()?.ranges.borrow_mut().set(key, bounds);
            Ok(cx.this)
        }),
        Method("delete", 1, |cx| {
            let (key, _) = abstract_range(cx, cx.arg(0))?;
            let highlight = cx.state::<Highlight>()?;
            Ok(highlight.ranges.borrow_mut().items.shift_remove(&key).is_some().into())
        }),
        Method("clear", 0, |cx| {
            cx.state::<Highlight>()?.ranges.borrow_mut().items.clear();
            Ok(Value::Undefined)
        }),
        OrderedSet(|cx, at| {
            let highlight = cx.state::<Highlight>()?;
            Ok(highlight.ranges.borrow().next(at).map(|(&object, _)| (object.into(), object.into())))
        }),
    ]);

struct Registration {
    object: Value,
    highlight: Rc<Highlight>,
    /// Replacing a value keeps its map position but registers it anew for paint.
    order: u64,
}

#[derive(Default)]
pub struct HighlightRegistry {
    entries: RefCell<Entries<JsString, Registration>>,
    registered: Cell<u64>,
}

impl State for HighlightRegistry {
    fn trace(&self, tracer: &mut Tracer) {
        self.entries.borrow().items.values().for_each(|(_, entry)| tracer.value(entry.object));
    }
}

/// The window roots the wrapper, which in turn traces highlights and ranges.
pub fn registry(cx: &mut Cx) -> JsResult {
    let window = cx.window();
    if window.highlights.get().is_undefined() {
        let object = cx.create("HighlightRegistry", HighlightRegistry::default())?;
        window.highlights.set(object);
        if let Some(registry) = cx.state_of::<HighlightRegistry>(object) {
            window.view.set_highlight_registry(registry);
        }
    }
    Ok(window.highlights.get())
}

pub const REGISTRY: Interface = interface("HighlightRegistry").members(&[
    Get("size", |cx| Ok(cx.state::<HighlightRegistry>()?.entries.borrow().items.len().into())),
    Method("get", 1, |cx| {
        let name = cx.vm.to_js_string(cx.arg(0))?;
        let registry = cx.state::<HighlightRegistry>()?;
        let entries = registry.entries.borrow();
        Ok(entries.items.get(&name).map_or(Value::Undefined, |(_, entry)| entry.object))
    }),
    Method("has", 1, |cx| {
        let name = cx.vm.to_js_string(cx.arg(0))?;
        Ok(cx.state::<HighlightRegistry>()?.entries.borrow().items.contains_key(&name).into())
    }),
    Method("set", 2, |cx| {
        let name = cx.vm.to_js_string(cx.arg(0))?;
        let object = cx.arg(1);
        let Some(highlight) = cx.state_of::<Highlight>(object) else {
            return cx.type_error("Expected a Highlight");
        };
        let registry = cx.state::<HighlightRegistry>()?;
        let order = registry.registered.get() + 1;
        registry.registered.set(order);
        registry.entries.borrow_mut().set(name, Registration { object, highlight, order });
        Ok(cx.this)
    }),
    Method("delete", 1, |cx| {
        let name = cx.vm.to_js_string(cx.arg(0))?;
        let registry = cx.state::<HighlightRegistry>()?;
        Ok(registry.entries.borrow_mut().items.shift_remove(&name).is_some().into())
    }),
    Method("clear", 0, |cx| {
        cx.state::<HighlightRegistry>()?.entries.borrow_mut().items.clear();
        Ok(Value::Undefined)
    }),
    OrderedMap(|cx, at| {
        let registry = cx.state::<HighlightRegistry>()?;
        let entries = registry.entries.borrow();
        Ok(entries.next(at).map(|(name, entry)| (cx.vm.new_js_string(name.clone()), entry.object)))
    }),
]);

impl HighlightRegistry {
    /// Like the selection, a live range can move without a DOM mutation. Read
    /// its actual endpoints when deciding whether to keep a frame.
    pub fn stamp(&self) -> Option<u64> {
        let entries = self.entries.borrow();
        let mut stamp = DefaultHasher::new();
        let mut any = false;
        for (_, entry) in entries.items.values() {
            let highlight = &entry.highlight;
            let ranges = highlight.ranges.borrow();
            if ranges.items.is_empty() {
                continue;
            }
            any = true;
            (entry.order, highlight.priority.get(), ranges.items.len()).hash(&mut stamp);
            for (_, bounds) in ranges.items.values() {
                bounds.points().hash(&mut stamp);
            }
        }
        any.then(|| stamp.finish())
    }

    /// In painting order, lowest first. A highlight registered under two
    /// different names contributes a separate layer for each.
    pub fn for_each_layer(
        &self,
        document: &Document,
        root: NodeId,
        mut show: impl FnMut(&str, &[(Point, Point)]),
    ) {
        let entries = self.entries.borrow();
        let mut layers: Vec<_> = entries.items.iter().collect();
        layers.sort_unstable_by_key(|(_, (_, entry))| (entry.highlight.priority.get(), entry.order));
        let mut points = Vec::new();
        // Static ranges need revalidation after edits, but the document is
        // immutable throughout this traversal, including across layers.
        let mut lengths = HashMap::new();
        let mut length = |node| *lengths.entry(node).or_insert_with(|| range::length(document, node));
        for (name, (_, entry)) in layers {
            if !name.is_well_formed() {
                continue;
            }
            points.clear();
            let ranges = entry.highlight.ranges.borrow();
            points.extend(ranges.items.values().filter_map(|(_, bounds)| {
                bounds.checked(document, root, &mut length)
            }));
            if !points.is_empty() {
                show(&String::from(name), &points);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_ordered_ranges_in_the_displayed_tree_count() {
        let mut document = Document::new();
        let root = document.root();
        let editor = document.create_element("p", Vec::new());
        let text = document.create_text("a🦀");
        document.append(editor, text);
        let points = ((text, 1), (text, 3));
        let snapshot = Bounds::Static(points.0, points.1);
        assert_eq!(snapshot.in_document(&document, root), None);
        document.append(root, editor);
        assert_eq!(snapshot.in_document(&document, root), Some(points));
        let invalid = Bounds::Static((text, 0), (text, 4));
        assert_eq!(invalid.in_document(&document, root), None);
        let range = Rc::new(LiveRange::new(points.0, points.1));
        let live = Bounds::Live(range.clone());
        assert_eq!(live.in_document(&document, root), Some(points));
        range.end.set(points.0);
        assert_eq!(live.in_document(&document, root), None);
        assert_eq!(snapshot.in_document(&document, root), Some(points));
        document.detach(editor);
        assert_eq!(snapshot.in_document(&document, root), None);
    }
}
