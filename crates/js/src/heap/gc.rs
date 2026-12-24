//! Mark-and-sweep collection.

use super::arena::Marks;
use std::rc::Rc;

use super::*;
use crate::compiler::Code;
use crate::host::Tracer;

/// Something that holds values and must show them to the collector.
pub trait Trace {
    fn trace(&self, marker: &mut Marker<'_>);
}

pub struct Marker<'h> {
    heap: &'h Heap,
    objects: Marks,
    shapes: Marks,
    strings: Marks,
    atoms: Marks,
    environments: Marks,
    bigints: Marks,
    object_work: Vec<ObjectId>,
    environment_work: Vec<EnvironmentId>,
    string_work: Vec<StringId>,
    code_work: Vec<Rc<Code>>,
    /// Values in marked weak maps whose keys are not marked yet.
    waiting: FastMap<WeakKey, Vec<Value>>,
    live: usize,
    /// Realms that functions in use belong to.
    realms: Vec<bool>,
    /// Identifies this collection to code that can be reached many times.
    pub cycle: u32,
    /// Whether what can be made again goes, too.
    pub is_at_rest: bool,
}

impl<'h> Marker<'h> {
    fn new(heap: &'h Heap, cycle: u32) -> Self {
        Self {
            heap,
            objects: heap.objects.marks(),
            shapes: heap.shapes.marks(),
            strings: heap.strings.marks(),
            atoms: heap.atoms.marks(),
            environments: heap.environments.marks(),
            bigints: heap.bigints.marks(),
            object_work: Vec::new(),
            environment_work: Vec::new(),
            string_work: Vec::new(),
            code_work: Vec::new(),
            waiting: FastMap::default(),
            live: 0,
            realms: Vec::new(),
            cycle,
            is_at_rest: false,
        }
    }

    pub fn value(&mut self, value: Value) {
        match value {
            Value::Object(id) => self.object(id),
            Value::String(id) => self.string(id),
            Value::Symbol(atom) => self.atom(atom),
            Value::BigInt(id) => {
                self.bigints.insert(id);
            }
            Value::Undefined | Value::Null | Value::Bool(_) | Value::Number(_) | Value::Empty => {}
        }
    }

    pub fn add_bytes(&mut self, bytes: usize) {
        self.live += bytes;
    }

    pub fn values(&mut self, values: &[Value]) {
        values.iter().for_each(|v| self.value(*v));
    }

    pub fn packed(&mut self, values: &[Packed]) {
        values.iter().for_each(|v| self.value(v.get()));
    }

    pub fn object(&mut self, id: ObjectId) {
        if self.objects.insert(id) {
            self.object_work.push(id);
            self.key_is_live(WeakKey::Object(id));
        }
    }

    pub fn environment(&mut self, id: EnvironmentId) {
        if self.environments.insert(id) {
            self.environment_work.push(id);
        }
    }

    pub fn string(&mut self, id: StringId) {
        if self.strings.insert(id) {
            self.string_work.push(id);
        }
    }

    pub fn atom(&mut self, atom: Atom) {
        if self.atoms.insert(atom) {
            self.key_is_live(WeakKey::Symbol(atom));
            self.live += 96;
            if let Some(string) = self.heap.atoms[atom].string {
                self.string(string);
            }
        }
    }

    pub fn code(&mut self, code: &Rc<Code>) {
        if code.marked.replace(self.cycle) != self.cycle {
            self.code_work.push(Rc::clone(code));
        }
    }

    /// Whether this is the first visit to what `marked` belongs to.
    pub fn is_new(&self, marked: &std::cell::Cell<u32>) -> bool {
        marked.replace(self.cycle) != self.cycle
    }

    fn realm(&mut self, realm: u32) {
        let realm = realm as usize;
        if self.realms.len() <= realm {
            self.realms.resize(realm + 1, false);
        }
        self.realms[realm] = true;
    }

    /// Whether any function found so far belongs to a realm.
    pub fn uses_realm(&self, realm: u32) -> bool {
        self.realms.get(realm as usize).copied().unwrap_or(false)
    }

    pub fn key(&mut self, key: PropertyKey) {
        if let PropertyKey::Atom(atom) = key {
            self.atom(atom);
        }
    }

    fn key_is_live(&mut self, key: WeakKey) {
        if !self.waiting.is_empty()
            && let Some(values) = self.waiting.remove(&key)
        {
            self.values(&values);
        }
    }

    fn weak_key_is_live(&self, key: WeakKey) -> bool {
        match key {
            WeakKey::Object(id) => self.objects.contains(id),
            WeakKey::Symbol(atom) => self.atoms.contains(atom),
        }
    }

    fn shape(&mut self, id: ShapeId) {
        if !self.shapes.insert(id) {
            return;
        }
        let shape = &self.heap.shapes[id];
        self.live += 128 + shape.entries.len() * 16;
        if let Some(prototype) = shape.prototype {
            self.object(prototype);
        }
        for (key, _) in &shape.entries {
            if let Some(key) = key {
                self.atom(*key);
            }
        }
    }

    /// Follows everything that was marked.
    pub fn drain(&mut self) {
        let heap = self.heap;
        loop {
            if let Some(id) = self.object_work.pop() {
                let object = &heap.objects[id];
                self.live += size_of::<Object>() + object.slots.len() * size_of::<Packed>();
                self.shape(object.shape);
                self.packed(&object.slots);
                match &object.elements {
                    Elements::Dense(values, _) => {
                        self.live += values.len() * size_of::<Packed>();
                        self.packed(values);
                    }
                    Elements::Sparse(map) => {
                        self.live += map.len() * 48;
                        map.values().for_each(|(v, _)| self.value(*v));
                    }
                }
                if let Kind::WeakMap(map) = &object.kind {
                    for (key, value) in map.iter() {
                        if self.weak_key_is_live(*key) {
                            self.value(*value);
                        } else {
                            self.waiting.entry(*key).or_default().push(*value);
                        }
                    }
                }
                object.kind.trace(self);
            } else if let Some(id) = self.environment_work.pop() {
                let environment = &heap.environments[id];
                self.live += 48 + environment.slots.len() * size_of::<Packed>();
                self.packed(&environment.slots);
                if let Some(parent) = environment.parent {
                    self.environment(parent);
                }
            } else if let Some(id) = self.string_work.pop() {
                let cell = &heap.strings[id];
                self.live += 48;
                if let Some(key) = cell.key {
                    self.key(key);
                }
                match &cell.data {
                    StringData::Flat(s) => self.live += s.len(),
                    StringData::Rope(left, right, _) => {
                        self.string(*left);
                        self.string(*right);
                    }
                }
            } else if let Some(code) = self.code_work.pop() {
                self.live += code.ops.len() * size_of::<crate::compiler::Op>();
                code.trace(self);
            } else {
                return;
            }
        }
    }
}

impl Heap {
    /// Frees everything that cannot be reached from what `roots` marks.
    /// Returns finalization registries that have callbacks to run.
    pub fn collect(&mut self, cycle: u32, roots: impl FnOnce(&mut Marker<'_>)) -> Vec<ObjectId> {
        self.collections += 1;
        let mut marker = Marker::new(self, cycle);
        for string in &self.units {
            marker.string(*string);
        }
        marker.packed(&self.recent);
        for atom in self.registry.values() {
            marker.atom(*atom);
        }
        roots(&mut marker);
        marker.drain();

        let Marker { objects, shapes, strings, atoms, environments, bigints, live, .. } = marker;
        let is_live = |key: WeakKey| match key {
            WeakKey::Object(id) => objects.contains(id),
            WeakKey::Symbol(atom) => atoms.contains(atom),
        };
        let mut finalize = false;
        for object in self.objects.values_mut() {
            match &mut object.kind {
                Kind::WeakMap(map) | Kind::WeakSet(map) => map.retain(|key, _| is_live(*key)),
                Kind::WeakRef(target) => *target = target.filter(|key| is_live(*key)),
                Kind::Map(map) | Kind::Set(map) => map.iterators.retain(|i| objects.contains(*i)),
                Kind::FinalizationRegistry(registry) => {
                    let ready = &mut registry.ready;
                    registry.cells.retain_mut(|cell| {
                        cell.token = cell.token.filter(|t| is_live(*t));
                        let live = is_live(cell.target);
                        if !live {
                            ready.push(cell.held);
                        }
                        live
                    });
                    finalize |= !ready.is_empty();
                }
                _ => {}
            }
        }
        self.undetectable.retain(|id| objects.contains(*id));
        self.root_shapes.retain(|_, shape| shapes.contains(*shape));
        self.recent_roots = Default::default();
        self.layouts = Default::default();
        self.atom_table.retain(|_, atom| atoms.contains(*atom));
        for shape in self.shapes.values_mut() {
            shape.transitions.retain(|(key, _), next| atoms.contains(*key) && shapes.contains(*next));
        }
        self.objects.sweep(&objects);
        self.shapes.sweep(&shapes);
        self.strings.sweep(&strings);
        self.atoms.sweep(&atoms);
        self.environments.sweep(&environments);
        self.bigints.sweep(&bigints);
        self.live = live;
        self.allocated = 0;
        if finalize { self.registries_to_run() } else { Vec::new() }
    }

    fn registries_to_run(&self) -> Vec<ObjectId> {
        let is_ready = |id: &ObjectId| matches!(&self.objects[*id].kind, Kind::FinalizationRegistry(r) if !r.ready.is_empty());
        self.objects.handles().filter(is_ready).collect()
    }
}

impl Trace for Kind {
    fn trace(&self, m: &mut Marker<'_>) {
        match self {
            Kind::Ordinary
            | Kind::Array { .. }
            | Kind::Error(_)
            | Kind::Boolean(_)
            | Kind::Number(_)
            | Kind::Date(_)
            | Kind::RegExp(_)
            | Kind::WeakMap(_)
            | Kind::WeakSet(_)
            | Kind::WeakRef(_)
            | Kind::RawJson
            | Kind::Temporal(_) => {}
            Kind::Host(host) => {
                if let Some(data) = &host.data {
                    data.trace(&mut Tracer(m));
                }
            }
            Kind::Closure { realm, code, environment } => {
                m.realm(*realm);
                code.trace(m);
                environment.iter().for_each(|e| m.environment(*e));
            }
            Kind::Method { realm, code, rest } => {
                m.realm(*realm);
                code.trace(m);
                rest.0.iter().for_each(|e| m.environment(*e));
                rest.1.home.iter().chain(&rest.1.instance_init).for_each(|o| m.object(*o));
            }
            Kind::Native(n) => {
                m.realm(n.realm);
                m.values(&n.captures);
            }
            Kind::Bound(b) => {
                m.object(b.target);
                m.value(b.this);
                m.values(&b.arguments);
            }
            Kind::String(s) => m.string(*s),
            Kind::Intl(object) => object.bound.iter().for_each(|f| m.value(*f)),
            Kind::Symbol(s) => m.atom(*s),
            Kind::BigInt(b) => m.value(Value::BigInt(*b)),
            Kind::Map(map) | Kind::Set(map) => {
                m.live += map.entries.len() * 64;
                for (key, value) in map.entries.iter().flatten() {
                    m.value(*key);
                    m.value(*value);
                }
            }
            Kind::FinalizationRegistry(r) => {
                m.value(r.cleanup);
                m.values(&r.ready);
                r.cells.iter().for_each(|c| m.value(c.held));
            }
            Kind::Promise(p) => {
                m.value(p.result);
                p.reactions.iter().for_each(|r| r.trace(m));
            }
            Kind::Proxy(p) => {
                if let Some((target, handler)) = p.parts {
                    m.object(target);
                    m.object(handler);
                }
            }
            Kind::Generator(c) => {
                if let Some(frame) = &c.frame {
                    frame.trace(m);
                }
                c.promise.iter().for_each(|p| m.object(*p));
                for (completion, capability) in &c.queue {
                    m.value(completion.value());
                    capability.trace(m);
                }
            }
            // What is the host's, the host counts.
            Kind::ArrayBuffer(b) if b.is_pinned => {}
            Kind::ArrayBuffer(b) => {
                m.live += b.bytes.as_ref().map_or(0, |b| b.borrow().len());
            }
            Kind::TypedArray(v) | Kind::DataView(v) => m.object(v.buffer),
            Kind::Arguments(mapped) => {
                if let Some(mapped) = mapped {
                    m.environment(mapped.environment);
                }
            }
            Kind::Accessor { get, set } => {
                m.packed(&[*get, *set]);
            }
            Kind::Reference { environment, .. } => m.environment(*environment),
            Kind::Namespace(n) => {
                for (name, environment, _) in &n.exports {
                    m.atom(*name);
                    m.environment(*environment);
                }
            }
            Kind::ArrayIterator(i) => i.target.iter().for_each(|t| m.object(*t)),
            Kind::StringIterator { string, .. } => m.string(*string),
            Kind::MapIterator(i) => i.map.iter().for_each(|t| m.object(*t)),
            Kind::RegExpStringIterator(i) => {
                m.object(i.regexp);
                m.string(i.string);
            }
            Kind::ForIn(f) => {
                f.object.iter().for_each(|o| m.object(*o));
                f.keys.iter().chain(&f.visited).for_each(|k| m.key(*k));
            }
            Kind::IteratorHelper(h) => {
                m.values(&[h.iterator, h.next, h.function]);
                m.values(&h.rest);
                if let Some((iterator, next)) = h.inner {
                    m.values(&[iterator, next]);
                }
            }
            Kind::WrappedIterator { iterator, next } | Kind::AsyncFromSyncIterator { iterator, next } => {
                m.packed(&[*iterator, *next]);
            }
            Kind::Decorations(d) => {
                let pairs = d.class.iter().chain(d.elements.iter().flat_map(|e| &e.decorators));
                pairs.for_each(|(decorator, this)| m.values(&[*decorator, *this]));
                m.value(d.class_name);
                [&d.for_instances, &d.for_statics, &d.for_class].into_iter().for_each(|v| m.values(v));
                for element in &d.elements {
                    m.values(&[element.key, element.value, element.setter]);
                    m.values(&element.initializers);
                    m.values(&element.added);
                }
            }
            Kind::DisposableStack(s) => {
                s.resources.iter().for_each(|r| m.values(&[r.value, r.method]));
            }
        }
    }
}

impl Trace for Capability {
    fn trace(&self, m: &mut Marker<'_>) {
        m.values(&[self.promise, self.resolve, self.reject]);
    }
}

impl Trace for Reaction {
    fn trace(&self, m: &mut Marker<'_>) {
        match self {
            Self::Then { capability, on_fulfilled, on_rejected } => {
                capability.iter().for_each(|c| c.trace(m));
                m.values(&[*on_fulfilled, *on_rejected]);
            }
            Self::Await(coroutine) => m.object(*coroutine),
            Self::Host { function, derived } => {
                m.object(*function);
                m.object(*derived);
            }
            Self::From(inner) => {
                m.value(inner.0);
                inner.1.trace(m);
            }
        }
    }
}
