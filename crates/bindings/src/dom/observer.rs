//! <https://dom.spec.whatwg.org/#mutation-observers>

use crate::webidl::Member::{Get, Method};
use crate::webidl::{Cx, Interface, State, interface};
use spook_dom::{Document, NodeId};
use spook_html::Mutation;
use spook_js::{JsResult, ObjectId, Tracer, Value};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;

pub const MUTATION_OBSERVER: Interface = interface("MutationObserver").constructor(1, construct).members(&[
    Method("observe", 1, observe),
    Method("disconnect", 0, |cx| {
        let state = cx.state::<Observer>()?;
        state.records.borrow_mut().clear();
        if let Value::Object(object) = cx.this {
            cx.world.observers.forget(object);
        }
        Ok(Value::Undefined)
    }),
    Method("takeRecords", 0, |cx| {
        let records = cx.state::<Observer>()?.records.take();
        Ok(cx.vm.new_array(records).into())
    }),
]);

pub const MUTATION_RECORD: Interface = interface("MutationRecord").members(&[
    Get("type", |cx| record(cx, |r| r.kind)),
    Get("target", |cx| record(cx, |r| r.target)),
    Get("addedNodes", |cx| record(cx, |r| r.added)),
    Get("removedNodes", |cx| record(cx, |r| r.removed)),
    Get("previousSibling", |cx| record(cx, |r| r.previous)),
    Get("nextSibling", |cx| record(cx, |r| r.next)),
    Get("attributeName", |cx| record(cx, |r| r.attribute)),
    Get("attributeNamespace", |cx| record(cx, |r| r.namespace)),
    Get("oldValue", |cx| record(cx, |r| r.old_value)),
]);

fn record(cx: &mut Cx, part: impl Fn(&Record) -> Value) -> JsResult {
    Ok(part(&*cx.state::<Record>()?))
}

struct Observer {
    callback: Value,
    /// How many were made before this one.
    order: u64,
    records: RefCell<Vec<Value>>,
}

impl State for Observer {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.callback);
        self.records.borrow().iter().for_each(|r| tracer.value(*r));
    }
}

#[derive(Clone, Default)]
struct Record {
    kind: Value,
    target: Value,
    added: Value,
    removed: Value,
    previous: Value,
    next: Value,
    attribute: Value,
    namespace: Value,
    old_value: Value,
}

impl State for Record {
    fn trace(&self, tracer: &mut Tracer) {
        [
            self.kind,
            self.target,
            self.added,
            self.removed,
            self.previous,
            self.next,
            self.attribute,
            self.namespace,
            self.old_value,
        ]
        .into_iter()
        .for_each(|v| tracer.value(v));
    }
}

#[derive(Clone, Debug, Default)]
struct Options {
    children: bool,
    attributes: bool,
    data: bool,
    subtree: bool,
    old_attributes: bool,
    old_data: bool,
    filter: Option<Vec<String>>,
}

#[derive(Clone)]
struct Registered {
    observer: ObjectId,
    options: Options,
    /// For a removed node: the node whose registration this follows.
    transient: Option<NodeId>,
}

#[derive(Default)]
pub struct Observers {
    registered: RefCell<HashMap<NodeId, Vec<Registered>>>,
    /// Observers awaiting records or cleanup of transient registrations.
    pending: RefCell<Vec<ObjectId>>,
    is_queued: Cell<bool>,
    made: Cell<u64>,
}

impl Observers {
    pub fn is_empty(&self) -> bool {
        self.registered.borrow().is_empty()
    }

    pub fn trace(&self, tracer: &mut Tracer) {
        self.pending.borrow().iter().for_each(|o| tracer.object(*o));
    }

    /// Nodes hold their observers, as only what can be reached still changes.
    pub fn trace_node(&self, node: NodeId, tracer: &mut Tracer) {
        let registered = self.registered.borrow();
        registered.get(&node).into_iter().flatten().for_each(|r| tracer.object(r.observer));
    }

    /// Marks all that look at anything.
    pub fn trace_all(&self, tracer: &mut Tracer) {
        self.registered.borrow().values().flatten().for_each(|r| tracer.object(r.observer));
    }

    pub fn collected(&self, is_live: &dyn Fn(ObjectId) -> bool) {
        self.registered.borrow_mut().retain(|_, list| {
            list.retain(|r| is_live(r.observer));
            !list.is_empty()
        });
    }

    fn forget(&self, observer: ObjectId) {
        let mut registered = self.registered.borrow_mut();
        registered.values_mut().for_each(|list| list.retain(|r| r.observer != observer));
        registered.retain(|_, list| !list.is_empty());
    }
}

fn construct(cx: &mut Cx) -> JsResult {
    let callback = cx.function(0)?;
    let observers = &cx.world.observers;
    let order = observers.made.get();
    observers.made.set(order + 1);
    cx.construct(Observer { callback, order, records: RefCell::default() })
}

fn observe(cx: &mut Cx) -> JsResult {
    let (target, dict) = (cx.node(0)?, cx.dict(1)?);
    let filter = match cx.member(dict, "attributeFilter")? {
        Some(list) => {
            let values = cx.vm.values_of(list)?;
            Some(values.into_iter().map(|v| cx.text(v)).collect::<JsResult<Vec<_>>>()?)
        }
        None => None,
    };
    let attributes = cx.member(dict, "attributes")?.map(|v| cx.vm.to_boolean(v));
    let old_attributes = cx.member(dict, "attributeOldValue")?.map(|v| cx.vm.to_boolean(v));
    let data = cx.member(dict, "characterData")?.map(|v| cx.vm.to_boolean(v));
    let old_data = cx.member(dict, "characterDataOldValue")?.map(|v| cx.vm.to_boolean(v));
    let options = Options {
        children: cx.member_bool(dict, "childList")?,
        attributes: attributes.unwrap_or(old_attributes.is_some() || filter.is_some()),
        data: data.unwrap_or(old_data.is_some()),
        subtree: cx.member_bool(dict, "subtree")?,
        old_attributes: old_attributes.unwrap_or(false),
        old_data: old_data.unwrap_or(false),
        filter,
    };
    if !(options.children || options.attributes || options.data)
        || (!options.attributes && (options.old_attributes || options.filter.is_some()))
        || (!options.data && options.old_data)
    {
        return cx.type_error("The options do not say what to observe");
    }
    let Value::Object(observer) = cx.this else { return Ok(Value::Undefined) };
    // The target has to keep its identity while it is observed.
    cx.wrap(target)?;
    let mut all = cx.world.observers.registered.borrow_mut();
    all.retain(|_, list| {
        list.retain(|r| r.observer != observer || r.transient != Some(target));
        !list.is_empty()
    });
    let list = all.entry(target).or_default();
    match list.iter_mut().find(|r| r.observer == observer && r.transient.is_none()) {
        Some(known) => known.options = options,
        None => list.push(Registered { observer, options, transient: None }),
    }
    Ok(Value::Undefined)
}

/// A removed node is still observed until the observers are told:
/// <https://dom.spec.whatwg.org/#transient-registered-observer>
pub fn add_transient(cx: &mut Cx, node: NodeId, parent: NodeId) {
    transient(cx, node, parent, None);
}

type Parents = HashMap<NodeId, Option<NodeId>>;

fn around<'a>(
    tree: &'a Document,
    target: NodeId,
    parents: Option<&'a Parents>,
) -> impl Iterator<Item = NodeId> + 'a {
    std::iter::successors(Some(target), move |n| {
        parents.and_then(|map| map.get(n)).copied().unwrap_or_else(|| tree.parent(*n))
    })
}

fn transient(cx: &mut Cx, node: NodeId, parent: NodeId, parents: Option<&Parents>) {
    if cx.world.observers.is_empty() {
        return;
    }
    let document = cx.world.document.borrow();
    let mut all = cx.world.observers.registered.borrow_mut();
    let mut found = Vec::new();
    for around in around(&document, parent, parents) {
        let list = all.get(&around).map(Vec::as_slice).unwrap_or_default();
        found.extend(
            list.iter()
                .filter(|r| r.options.subtree)
                .map(|r| Registered { transient: Some(r.transient.unwrap_or(around)), ..r.clone() }),
        );
    }
    if !found.is_empty() {
        // Even an observer that filters out the removal must stop following
        // the detached subtree when observers are next notified.
        let mut pending = cx.world.observers.pending.borrow_mut();
        let list = all.entry(node).or_default();
        for r in found {
            if !pending.contains(&r.observer) {
                pending.push(r.observer);
            }
            if !list.iter().any(|other| other.observer == r.observer && other.transient == r.transient) {
                list.push(r);
            }
        }
        drop(pending);
        drop(all);
        drop(document);
        queue_microtask(cx);
    }
}

/// Replay the changes before any script can modify the tree or register
/// another observer. Usually everything is newly inserted, so its ancestry
/// is final. Repairs of misnested markup can move the same subtree repeatedly.
pub fn parsed(cx: &mut Cx, records: Vec<Mutation>) {
    let moved = records.iter().any(|r| matches!(r, Mutation::Child { added: false, .. }));
    let mut parents = moved.then(Parents::new);
    if let Some(map) = &mut parents {
        for record in &records {
            if let Mutation::Child { node, parent, added, .. } = *record {
                map.entry(node).or_insert((!added).then_some(parent));
            }
        }
    }
    for record in records {
        match record {
            Mutation::Child { parent, node, added, previous, next } => {
                if !added {
                    transient(cx, node, parent, parents.as_ref());
                }
                if let Some(map) = &mut parents {
                    map.insert(node, added.then_some(parent));
                }
                let one = std::slice::from_ref(&node);
                let (added, removed) = if added { (one, &[][..]) } else { (&[][..], one) };
                let change = Change::Tree { added, removed, previous, next };
                queue(cx, parent, &change, parents.as_ref());
            }
            Mutation::Text { node, old_bytes } => {
                queue(cx, node, &Change::Append { old_bytes }, parents.as_ref());
            }
            Mutation::Attribute { node, name } => {
                let change = Change::Attribute { name: &name, namespace: None, old: None };
                queue(cx, node, &change, parents.as_ref());
            }
        }
    }
}

enum Change<'a> {
    Tree { added: &'a [NodeId], removed: &'a [NodeId], previous: Option<NodeId>, next: Option<NodeId> },
    Attribute { name: &'a str, namespace: Option<&'a str>, old: Option<&'a str> },
    Data { old: &'a str },
    Append { old_bytes: usize },
}

/// <https://dom.spec.whatwg.org/#queue-a-mutation-record>
fn queue(cx: &mut Cx, target: NodeId, change: &Change, parents: Option<&Parents>) {
    if cx.world.observers.is_empty() {
        return;
    }
    // Each observer that is interested, and whether in the old value.
    let mut interested: Vec<(ObjectId, bool)> = Vec::new();
    {
        let document = cx.world.document.borrow();
        let all = cx.world.observers.registered.borrow();
        for node in around(&document, target, parents) {
            for Registered { observer, options, .. } in all.get(&node).into_iter().flatten() {
                let (wants, wants_old) = match change {
                    Change::Tree { .. } => (options.children, false),
                    Change::Attribute { name, namespace, .. } => {
                        let in_filter = |filter: &Vec<String>| {
                            namespace.is_none() && filter.iter().any(|known| known == name)
                        };
                        (
                            options.attributes && options.filter.as_ref().is_none_or(in_filter),
                            options.old_attributes,
                        )
                    }
                    Change::Data { .. } | Change::Append { .. } => (options.data, options.old_data),
                };
                if !wants || (node != target && !options.subtree) {
                    continue;
                }
                match interested.iter_mut().find(|(known, _)| known == observer) {
                    Some((_, old)) => *old |= wants_old,
                    None => interested.push((*observer, wants_old)),
                }
            }
        }
    }
    if interested.is_empty() {
        return;
    }
    let Ok(object) = cx.wrap(target) else { return };
    let mut record = Record {
        target: object,
        previous: Value::Null,
        next: Value::Null,
        attribute: Value::Null,
        namespace: Value::Null,
        old_value: Value::Null,
        ..Record::default()
    };
    let (mut added, mut removed): (&[NodeId], &[NodeId]) = (&[], &[]);
    let wants_old = interested.iter().any(|(_, old)| *old);
    let old = match change {
        Change::Tree { added: a, removed: r, previous, next } => {
            record.kind = cx.vm.new_string("childList");
            (added, removed) = (a, r);
            record.previous = cx.wrap_opt(*previous).unwrap_or_default();
            record.next = cx.wrap_opt(*next).unwrap_or_default();
            None
        }
        Change::Attribute { name, namespace, old } => {
            record.kind = cx.vm.new_string("attributes");
            record.attribute = cx.vm.new_string(name);
            record.namespace = cx.nullable(*namespace).unwrap_or_default();
            old.filter(|_| wants_old).map(|text| cx.vm.new_string(text))
        }
        Change::Data { old } => {
            record.kind = cx.vm.new_string("characterData");
            wants_old.then(|| cx.vm.new_string(old))
        }
        Change::Append { old_bytes } => {
            record.kind = cx.vm.new_string("characterData");
            let document = cx.world.document.borrow();
            document
                .text(target)
                .filter(|_| wants_old)
                .and_then(|text| text.get(..*old_bytes))
                .map(|text| cx.vm.new_string(text))
        }
    };
    record.added = super::collection::list(cx, added.to_vec()).unwrap_or_default();
    record.removed = super::collection::list(cx, removed.to_vec()).unwrap_or_default();
    for (observer, wants_old) in interested {
        let old_value = old.filter(|_| wants_old).unwrap_or(Value::Null);
        let Ok(object) = cx.create("MutationRecord", Record { old_value, ..record.clone() }) else {
            continue;
        };
        if let Some(state) = cx.state_of::<Observer>(observer.into()) {
            state.records.borrow_mut().push(object);
            let mut pending = cx.world.observers.pending.borrow_mut();
            if !pending.contains(&observer) {
                pending.push(observer);
            }
        }
    }
    queue_microtask(cx);
}

fn queue_microtask(cx: &mut Cx) {
    if !cx.world.observers.is_queued.replace(true) {
        let notify = cx.vm.new_function_from("", 0, |vm, _| {
            if let Some(world) = crate::webidl::world_of(vm) {
                notify(&mut Cx::new(vm, &world));
            }
            Ok(Value::Undefined)
        });
        cx.vm.queue_job(notify.into(), Vec::new());
    }
}

/// <https://dom.spec.whatwg.org/#notify-mutation-observers>
fn notify(cx: &mut Cx) {
    cx.world.observers.is_queued.set(false);
    let mut pending = cx.world.observers.pending.take();
    pending.sort_by_key(|observer| cx.state_of::<Observer>((*observer).into()).map(|o| o.order));
    pending.iter().for_each(|o| _ = cx.vm.keep((*o).into()));
    let slots = super::shadow::take_signals(cx);
    for observer in pending {
        let Some(state) = cx.state_of::<Observer>(observer.into()) else { continue };
        cx.world.observers.registered.borrow_mut().retain(|_, list| {
            list.retain(|r| r.observer != observer || r.transient.is_none());
            !list.is_empty()
        });
        let records = state.records.take();
        if !records.is_empty() {
            let records = cx.vm.new_array(records);
            cx.call_back(state.callback, observer.into(), &[records.into(), observer.into()]);
        }
    }
    super::shadow::signal_slots(cx, slots);
}

/// Runs `signal_slots` at the next microtask, together with the observers.
pub fn schedule(cx: &mut Cx) {
    queue_microtask(cx);
}

pub fn queue_tree_record(
    cx: &mut Cx,
    target: NodeId,
    added: &[NodeId],
    removed: &[NodeId],
    previous: Option<NodeId>,
    next: Option<NodeId>,
) {
    cx.world.tree_changes.update(|count| count + 1);
    queue(cx, target, &Change::Tree { added, removed, previous, next }, None);
}

pub fn queue_attribute_record(
    cx: &mut Cx,
    target: NodeId,
    name: &str,
    namespace: Option<&str>,
    old: Option<&str>,
) {
    cx.world.tree_changes.update(|count| count + 1);
    queue(cx, target, &Change::Attribute { name, namespace, old }, None);
}

pub fn queue_data_record(cx: &mut Cx, target: NodeId, old: &str) {
    cx.world.tree_changes.update(|count| count + 1);
    queue(cx, target, &Change::Data { old }, None);
}
