//! ECMAScript modules: loading, linking and evaluation.

use super::*;
use crate::compiler::{Place, Source, compile};
use crate::hash::{FastMap, FastSet};
use crate::heap::{Atom, Capability, Completion, Namespace, PromiseState, PropertyKey, Reaction};
use crate::host::{HostModule, ModuleSource};
use crate::syntax::ast::{FunctionId, ImportName, Phase};
use crate::syntax::names::Name;
use crate::syntax::scope::ScopeId;
use crate::syntax::{Goal, ParseOptions, parse, resolve};
use std::cell::Cell;

/// A module known to the runtime.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ModuleId(pub(crate) u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Status {
    /// The host has not provided the source yet.
    Loading,
    /// Will never load; `error` says why.
    Failed,
    Unlinked,
    Linking,
    Linked,
    Evaluating,
    EvaluatingAsync,
    Evaluated,
}

#[derive(Clone, Copy, Debug)]
enum ExportName {
    Name(Atom),
    Namespace,
    Source,
}

#[derive(Debug)]
pub(super) struct Request {
    pub(super) specifier: String,
    pub(super) kind: Option<String>,
    pub(super) phase: Phase,
    /// Known once the graph is being loaded.
    pub(super) module: Option<ModuleId>,
}

#[derive(Debug)]
struct Import {
    request: usize,
    name: ExportName,
    /// Where the importing module keeps the variable.
    slot: u32,
}

/// `Cyclic Module Record`, also used for modules without code, such as JSON.
#[derive(Debug)]
pub(crate) struct Module {
    address: String,
    place: Place,
    pub(super) status: Status,
    pub(super) realm: u32,
    code: Option<Rc<Code>>,
    /// Set for modules that are not made of JavaScript.
    pub(super) host: Option<Rc<dyn HostModule>>,
    /// What such a module imports: requests and names.
    pub(super) host_imports: Vec<(usize, Atom)>,
    /// Whether something wants more than the source.
    needs_graph: bool,
    pub(super) environment: Option<EnvironmentId>,
    /// The module's function, stopped where linking ends.
    coroutine: Option<ObjectId>,
    pub(super) requests: Vec<Request>,
    imports: Vec<Import>,
    pub(super) local_exports: Vec<(Atom, u32)>,
    indirect_exports: Vec<(Atom, usize, ExportName)>,
    star_exports: Vec<usize>,
    namespace: Option<ObjectId>,
    deferred_namespace: Option<ObjectId>,
    meta: Option<ObjectId>,
    error: Option<Value>,
    /// Why the host could not load it. It is asked again for the next import.
    missing: Option<String>,
    // State of the depth-first walks.
    index: u32,
    ancestor: u32,
    // State of asynchronous evaluation.
    has_await: bool,
    cycle_root: Option<ModuleId>,
    async_order: Option<u32>,
    pending_dependencies: u32,
    async_parents: Vec<ModuleId>,
    capability: Option<Capability>,
}

struct GraphState {
    /// Whether everything has loaded or failed.
    is_complete: bool,
    /// Something that the host could not load.
    missing: Option<ModuleId>,
    /// What else is wrong: the first in the order of the imports, once all is
    /// complete.
    error: Option<Value>,
}

/// A module that loads with all that it imports, before it runs.
#[derive(Clone, Debug)]
pub struct ModuleGraph {
    module: ModuleId,
    has_all: Rc<Cell<Option<bool>>>,
}

impl ModuleGraph {
    /// Whether the host had everything, or `None` while something loads.
    pub fn has_all(&self) -> Option<bool> {
        self.has_all.get()
    }
}

/// Who waits for a graph to load.
#[derive(Debug)]
enum Waiter {
    Import(Capability),
    Host(Rc<Cell<Option<bool>>>),
}

impl Module {
    fn new(address: String, realm: u32) -> Self {
        Self {
            address,
            place: Place::default(),
            status: Status::Loading,
            realm,
            code: None,
            host: None,
            host_imports: Vec::new(),
            needs_graph: false,
            environment: None,
            coroutine: None,
            requests: Vec::new(),
            imports: Vec::new(),
            local_exports: Vec::new(),
            indirect_exports: Vec::new(),
            star_exports: Vec::new(),
            namespace: None,
            deferred_namespace: None,
            meta: None,
            error: None,
            missing: None,
            index: 0,
            ancestor: 0,
            has_await: false,
            cycle_root: None,
            async_order: None,
            pending_dependencies: 0,
            async_parents: Vec::new(),
            capability: None,
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct Modules {
    list: Vec<Module>,
    /// By realm, address and type.
    by_address: FastMap<(u32, ModuleKey), ModuleId>,
    /// Imports whose graph is still loading.
    waiting: Vec<(ModuleId, Phase, Waiter)>,
    async_counter: u32,
}

impl std::ops::Index<ModuleId> for Modules {
    type Output = Module;
    fn index(&self, id: ModuleId) -> &Module {
        &self.list[id.0 as usize]
    }
}

impl std::ops::IndexMut<ModuleId> for Modules {
    fn index_mut(&mut self, id: ModuleId) -> &mut Module {
        &mut self.list[id.0 as usize]
    }
}

impl Modules {
    /// Marks what the modules of a realm need.
    pub fn trace(&self, realm: u32, m: &mut Marker<'_>) {
        for module in self.list.iter().filter(|module| module.realm == realm) {
            module.trace(m);
        }
        for (id, _, waiter) in &self.waiting {
            if let Waiter::Import(capability) = waiter
                && self[*id].realm == realm
            {
                capability.trace(m);
            }
        }
    }

    /// Lets go of the modules of a realm that is gone. Their numbers stay.
    pub fn forget(&mut self, realm: u32) {
        self.by_address.retain(|(of, _), _| *of != realm);
        let list = &self.list;
        self.waiting.retain(|(id, ..)| list[id.0 as usize].realm != realm);
        for module in self.list.iter_mut().filter(|module| module.realm == realm) {
            *module = Module::new(String::new(), u32::MAX);
        }
    }
}

impl Trace for Module {
    fn trace(&self, m: &mut Marker<'_>) {
        self.code.iter().for_each(|c| m.code(c));
        self.host.iter().for_each(|host| host.trace(&mut crate::host::Tracer(m)));
        self.host_imports.iter().for_each(|(_, name)| m.atom(*name));
        self.environment.iter().for_each(|e| m.environment(*e));
        let objects = [self.coroutine, self.namespace, self.deferred_namespace, self.meta];
        objects.iter().flatten().for_each(|o| m.object(*o));
        self.error.iter().for_each(|e| m.value(*e));
        self.local_exports.iter().for_each(|(name, _)| m.atom(*name));
        let imports = self.imports.iter().map(|i| i.name);
        for name in imports.chain(self.indirect_exports.iter().map(|(_, _, name)| *name)) {
            if let ExportName::Name(name) = name {
                m.atom(name);
            }
        }
        self.indirect_exports.iter().for_each(|(name, ..)| m.atom(*name));
        self.capability.iter().for_each(|c| c.trace(m));
    }
}

/// `ResolvedBinding`
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Resolution {
    Found(ModuleId, Binding),
    Missing,
    Ambiguous,
}

/// What an export stands for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Binding {
    Variable(u32),
    Namespace(Phase),
    Source,
}

type ModuleKey = (String, Option<String>);

impl Vm {
    // Loading.

    /// Imports a module like `import()` does: loads what it needs through the
    /// host's hooks, then evaluates it. Returns the promise of its namespace.
    pub fn import(&mut self, specifier: &str, referrer: &str) -> JsResult<ObjectId> {
        self.enter(|vm| {
            let promise = vm.start_import(specifier, referrer, None, Phase::Evaluation)?;
            vm.to_object(promise)
        })
    }

    /// Like `import`, for a module whose source the host has at hand, such as
    /// an inline script. `address` identifies it and is what its own imports are relative to.
    pub fn import_source(&mut self, source: &str, address: &str) -> JsResult<ObjectId> {
        self.enter(|vm| {
            let constructor = vm.intrinsics().promise.into();
            let capability = vm.new_capability(constructor)?;
            let id = vm.add_source(source, address, Place::default());
            vm.wait_for(id, Phase::Evaluation, Waiter::Import(capability));
            vm.to_object(capability.promise)
        })
    }

    fn add_source(&mut self, source: &str, address: &str, place: Place) -> ModuleId {
        let id = self.add_module((address.to_owned(), None));
        self.modules[id].place = place;
        self.fill_module(id, None, ModuleSource::Ready(source.to_owned()));
        id
    }

    /// Loads a module and what it imports, but does not run it yet.
    pub fn load_graph(&mut self, address: &str) -> JsResult<ModuleGraph> {
        self.enter(|vm| {
            let id = vm.load_module((address.to_owned(), None));
            Ok(vm.watch_graph(id))
        })
    }

    /// The same for a module whose source the host has at hand. See `import_source`.
    pub fn load_graph_of(&mut self, source: &str, address: &str, place: Place) -> JsResult<ModuleGraph> {
        self.enter(|vm| {
            let id = vm.add_source(source, address, place);
            Ok(vm.watch_graph(id))
        })
    }

    fn watch_graph(&mut self, module: ModuleId) -> ModuleGraph {
        let has_all = Rc::default();
        self.wait_for(module, Phase::Evaluation, Waiter::Host(Rc::clone(&has_all)));
        ModuleGraph { module, has_all }
    }

    /// Links and evaluates a module once the host had everything for it.
    /// Returns the promise of its namespace.
    pub fn run_graph(&mut self, graph: &ModuleGraph) -> JsResult<ObjectId> {
        self.enter(|vm| {
            let constructor = vm.intrinsics().promise.into();
            let capability = vm.new_capability(constructor)?;
            for value in [capability.promise, capability.resolve, capability.reject] {
                vm.keep(value);
            }
            let error = vm.graph_state(graph.module, Phase::Evaluation).error;
            vm.as_entry(Some(vm.realm), |vm| {
                vm.finish_import(graph.module, Phase::Evaluation, capability, error)
            })?;
            vm.to_object(capability.promise)
        })
    }

    /// Whether a module was asked for or loaded already.
    pub fn has_module(&self, address: &str) -> bool {
        self.modules.by_address.contains_key(&(self.realm, (address.to_owned(), None)))
    }

    /// Whether a module was asked for and is not there yet.
    pub fn is_module_loading(&self, address: &str) -> bool {
        let id = self.modules.by_address.get(&(self.realm, (address.to_owned(), None)));
        id.is_some_and(|id| self.modules[*id].status == Status::Loading)
    }

    /// Whether any module here has an `await` outside of functions.
    pub fn has_waited_for_modules(&self) -> bool {
        self.modules.list.iter().any(|module| module.has_await)
    }

    /// Whether the code of a module started to run.
    pub fn has_module_run(&self, address: &str) -> bool {
        let id = self.modules.by_address.get(&(self.realm, (address.to_owned(), None)));
        id.is_some_and(|id| {
            matches!(
                self.modules[*id].status,
                Status::Evaluating | Status::EvaluatingAsync | Status::Evaluated
            )
        })
    }

    /// Gives the runtime a module it was told is `Pending`. `kind` is the same
    /// as in the call to `Hooks::load_module`.
    pub fn provide_module(&mut self, address: &str, kind: Option<&str>, source: ModuleSource) {
        let key = (self.realm, (address.to_owned(), kind.map(str::to_owned)));
        let Some(id) = self.modules.by_address.get(&key).copied() else { return };
        if self.modules[id].status != Status::Loading {
            return;
        }
        // Parsing measures native stack use from here.
        let _ = self.enter(|vm| {
            vm.fill_module(id, kind, source);
            if vm.modules[id].missing.is_some() {
                vm.modules.by_address.remove(&key);
            }
            // Whoever wanted it may have failed for another reason.
            if vm.modules[id].needs_graph && vm.is_awaited(id) {
                vm.load_requests(vec![id]);
            }
            vm.settle_waiting();
            Ok(())
        });
    }

    fn start_import(
        &mut self,
        specifier: &str,
        referrer: &str,
        kind: Option<String>,
        phase: Phase,
    ) -> JsResult {
        let constructor = self.intrinsics().promise.into();
        let capability = self.new_capability(constructor)?;
        match self.hooks.resolve_module(self.realm, specifier, referrer) {
            Ok(address) => {
                let id = self.load_module((address, kind));
                self.wait_for(id, phase, Waiter::Import(capability));
            }
            Err(message) => {
                let error = self.new_error(ErrorKind::Type, &message);
                self.call(capability.reject, Value::Undefined, &[error.into()])?;
            }
        }
        Ok(capability.promise)
    }

    fn add_module(&mut self, key: ModuleKey) -> ModuleId {
        let id = ModuleId(self.modules.list.len() as u32);
        self.modules.list.push(Module::new(key.0.clone(), self.realm));
        self.modules.by_address.insert((self.realm, key), id);
        id
    }

    /// Loads what a module imports, and tells someone once all of it is there.
    fn wait_for(&mut self, id: ModuleId, phase: Phase, waiter: Waiter) {
        if phase != Phase::Source {
            self.load_requests(vec![id]);
        }
        self.modules.waiting.push((id, phase, waiter));
        self.settle_waiting();
    }

    /// The module at an address, asking the host for it if it is new.
    fn load_module(&mut self, key: ModuleKey) -> ModuleId {
        let key = (self.realm, key);
        if let Some(id) = self.modules.by_address.get(&key) {
            return *id;
        }
        let key = key.1;
        let source = self.hooks.load_module(self.realm, &key.0, key.1.as_deref());
        let id = self.add_module(key.clone());
        self.fill_module(id, key.1.as_deref(), source);
        if self.modules[id].missing.is_some() {
            self.modules.by_address.remove(&(self.realm, key));
        }
        id
    }

    /// Finds everything the given modules import, directly or not. What was
    /// missing before is loaded again.
    fn load_requests(&mut self, mut pending: Vec<ModuleId>) {
        let mut seen = FastSet::default();
        while let Some(id) = pending.pop() {
            if !seen.insert(id) {
                continue;
            }
            self.modules[id].needs_graph = true;
            // All others have what they need, or never will.
            if self.modules[id].status != Status::Unlinked {
                continue;
            }
            for index in 0..self.modules[id].requests.len() {
                let module = &self.modules[id];
                let request = &module.requests[index];
                if let Some(known) = request.module.filter(|known| self.modules[*known].missing.is_none()) {
                    if request.phase != Phase::Source {
                        pending.push(known);
                    }
                    continue;
                }
                let kind = request.kind.clone();
                let realm = module.realm;
                let address = self.hooks.resolve_module(realm, &request.specifier, &module.address);
                match address {
                    Ok(address) => {
                        let requested = self.in_realm(realm, |vm| vm.load_module((address, kind)));
                        let request = &mut self.modules[id].requests[index];
                        request.module = Some(requested);
                        if request.phase != Phase::Source {
                            pending.push(requested);
                        }
                    }
                    Err(message) => {
                        let error = self.new_error(ErrorKind::Type, &message);
                        self.fail_module(id, error.into());
                        break;
                    }
                }
            }
        }
    }

    fn fail_module(&mut self, id: ModuleId, error: Value) {
        self.modules[id].status = Status::Failed;
        self.modules[id].error = Some(error);
    }

    fn fill_module(&mut self, id: ModuleId, kind: Option<&str>, source: ModuleSource) {
        let text = match source {
            ModuleSource::Bytes(bytes) if kind == Some("bytes") => {
                let array = self.new_uint8_array(bytes);
                self.make_buffer_immutable(array);
                return self.value_module(id, array.into());
            }
            ModuleSource::Bytes(_) => {
                let error = self.new_error(ErrorKind::Type, "The module is not text");
                return self.fail_module(id, error.into());
            }
            ModuleSource::Host(host, address) => {
                let module = &mut self.modules[id];
                let asked = std::mem::replace(&mut module.address, address);
                module.place.shown_as = Some(asked).filter(|asked| *asked != module.address);
                return self.fill_host_module(id, host);
            }
            ModuleSource::Invalid(name, message) => {
                let error = self.new_error_named(name, &message);
                return self.fail_module(id, error.into());
            }
            ModuleSource::Pending => return,
            ModuleSource::Failed(message) => {
                // Every import gets an error of its own.
                self.modules[id].status = Status::Failed;
                self.modules[id].missing = Some(message);
                return;
            }
            ModuleSource::Value(value) => return self.value_module(id, value),
            ModuleSource::Ready(text) => text,
            ModuleSource::Moved(text, address) => {
                let module = &mut self.modules[id];
                let asked = std::mem::replace(&mut module.address, address);
                module.place.shown_as = Some(asked).filter(|asked| *asked != module.address);
                text
            }
        };
        let result = match kind {
            None => self.parse_module(id, &text),
            Some("json") => {
                let result = self.parse_json(&JsString::from(&*text));
                if let Err(Error::Exception(Value::Object(error))) = result {
                    let module = &self.modules[id];
                    let address = module.place.shown_as.as_ref().unwrap_or(&module.address);
                    let trace = format!("    at {address}:1:1");
                    self.heap[error].kind = Kind::Error(trace.into());
                }
                result.map(|value| self.value_module(id, value))
            }
            Some("text") => {
                let text = self.new_string(&text);
                self.value_module(id, text);
                Ok(())
            }
            Some(kind) => self.throw_type(&format!("Unknown module type '{kind}'")),
        };
        if let Err(Error::Exception(error)) = result {
            self.fail_module(id, error);
        }
    }

    /// `CreateDefaultExportSyntheticModule`
    fn value_module(&mut self, id: ModuleId, value: Value) {
        let environment = self.heap.new_environment(None, [value.into()].as_slice().into());
        let default = self.names.default;
        let module = &mut self.modules[id];
        module.environment = Some(environment);
        module.local_exports = vec![(default, 0)];
        module.status = Status::Unlinked;
    }

    fn parse_module(&mut self, id: ModuleId, text: &str) -> JsResult<()> {
        let module = &self.modules[id];
        let source = Rc::new(Source::new(module.address.as_str(), text, Some(id.0)).at(module.place.clone()));
        let stack = self.native_stack;
        let compiled = parse(text, ParseOptions::new(Goal::Module, stack)).and_then(|mut ast| {
            resolve(&mut ast, None, stack)?;
            compile(ast, Rc::clone(&source), &mut self.heap, None, stack)
        });
        let (program, code) = match compiled {
            Ok(compiled) => compiled,
            Err(error) => return self.throw_syntax(&error, &source),
        };
        let ast = program.ast();
        let scope: ScopeId = ast[FunctionId(0)].scope;
        let slot = |name: Name| ast[scope].get(name).map_or(0, |b| b.slot);
        let mut atom = |name: Name| self.heap.intern(ast.names.get(name));
        let mut export = |name: ImportName| match name {
            ImportName::Name(name) => ExportName::Name(atom(name)),
            ImportName::Namespace => ExportName::Namespace,
            ImportName::Source => ExportName::Source,
        };
        let info = &ast.module;
        let text = |name: Name| ast.names.get(name).to_string();
        let imports = info
            .imports
            .iter()
            .map(|i| Import { request: i.request as usize, name: export(i.name), slot: slot(i.local) })
            .collect();
        let indirect: Vec<_> =
            info.indirect_exports.iter().map(|(n, r, from)| (*n, *r as usize, export(*from))).collect();
        let mut atom = |name: Name| self.heap.intern(ast.names.get(name));
        let indirect = indirect.into_iter().map(|(n, r, from)| (atom(n), r, from)).collect();
        let local = info.local_exports.iter().map(|(name, local)| (atom(*name), slot(*local))).collect();
        let environment = self.heap.new_environment(None, code.environments[0].as_slice().into());
        let module = &mut self.modules[id];
        module.imports = imports;
        module.indirect_exports = indirect;
        module.local_exports = local;
        module.star_exports = info.star_exports.iter().map(|r| *r as usize).collect();
        module.requests = info
            .requests
            .iter()
            .map(|(name, kind, phase)| Request {
                specifier: text(*name),
                kind: kind.map(text),
                phase: *phase,
                module: None,
            })
            .collect();
        module.has_await = info.has_top_level_await;
        module.environment = Some(environment);
        module.code = Some(code);
        module.status = Status::Unlinked;
        Ok(())
    }

    /// Queues the evaluation of imports that have everything they need.
    fn settle_waiting(&mut self) {
        let waiting = std::mem::take(&mut self.modules.waiting);
        for (module, phase, waiter) in waiting {
            let state = self.graph_state(module, phase);
            if !state.is_complete && state.missing.is_none() {
                self.modules.waiting.push((module, phase, waiter));
                continue;
            }
            match waiter {
                Waiter::Host(has_all) => has_all.set(Some(state.missing.is_none())),
                Waiter::Import(capability) => {
                    let message = state.missing.and_then(|missing| self.modules[missing].missing.clone());
                    let error = match message {
                        Some(message) => Some(self.new_error(ErrorKind::Type, &message).into()),
                        None => state.error,
                    };
                    let job = Job::Import { module, phase, capability, error };
                    self.jobs.push_back((job, self.job_context()));
                }
            }
        }
    }

    /// Whether something that waits needs a module.
    fn is_awaited(&self, id: ModuleId) -> bool {
        let mut seen = FastSet::default();
        let roots = self.modules.waiting.iter().filter(|(_, phase, _)| *phase != Phase::Source);
        let mut pending: Vec<ModuleId> = roots.map(|(root, ..)| *root).collect();
        while let Some(next) = pending.pop() {
            if next == id {
                return true;
            }
            if self.modules[next].status == Status::Unlinked && seen.insert(next) {
                pending.extend(self.dependencies(next).map(|(id, _)| id));
            }
        }
        false
    }

    /// Looks at everything reachable from a module.
    fn graph_state(&self, root: ModuleId, phase: Phase) -> GraphState {
        let mut seen = vec![false; self.modules.list.len()];
        let mut pending = vec![(root, phase)];
        let mut state = GraphState { is_complete: true, missing: None, error: None };
        while let Some((id, phase)) = pending.pop() {
            let module = &self.modules[id];
            match module.status {
                Status::Loading => state.is_complete = false,
                Status::Failed if module.missing.is_some() => _ = state.missing.get_or_insert(id),
                Status::Failed => _ = state.error.get_or_insert(module.error.unwrap_or_default()),
                Status::Unlinked if phase != Phase::Source && !seen[id.0 as usize] => {
                    seen[id.0 as usize] = true;
                    let requests = module.requests.iter().rev();
                    pending.extend(requests.filter_map(|r| Some((r.module?, r.phase))));
                }
                _ => {}
            }
        }
        state
    }

    /// `ContinueDynamicImport`
    pub(crate) fn finish_import(
        &mut self,
        id: ModuleId,
        phase: Phase,
        capability: Capability,
        error: Option<Value>,
    ) -> JsResult<()> {
        let result = match (error, phase) {
            (Some(error), _) => Err(Error::Exception(error)),
            (None, Phase::Source) => self.module_source(id).map(Some),
            (None, _) => self.link_module(id).map(|()| None),
        };
        match result {
            Ok(Some(source)) => {
                self.keep(source);
                self.call(capability.resolve, Value::Undefined, &[source])?;
            }
            Ok(None) => {
                let promise = match phase {
                    Phase::Defer => self.evaluate_asynchronous(id)?,
                    _ => Some(self.evaluate_module(id)?),
                };
                let is_deferred = phase == Phase::Defer;
                let captures =
                    vec![Value::from(id.0), capability.resolve, capability.reject, is_deferred.into()];
                let finish = self.new_closure(import_finished, 0, captures);
                let Some(promise) = promise else {
                    self.call(finish, Value::Undefined, &[])?;
                    return Ok(());
                };
                let reaction =
                    Reaction::Then { capability: None, on_fulfilled: finish, on_rejected: capability.reject };
                self.add_reaction(promise, reaction);
            }
            Err(Error::Exception(error)) => {
                self.keep(error);
                self.call(capability.reject, Value::Undefined, &[error])?;
            }
            Err(error) => return Err(error),
        }
        Ok(())
    }

    /// `GetModuleSource`
    fn module_source(&mut self, id: ModuleId) -> JsResult {
        match self.modules[id].host.clone() {
            Some(host) => host.source(self),
            None => {
                let message = format!("The module '{}' has no source object", self.modules[id].address);
                self.throw(ErrorKind::Syntax, &message)
            }
        }
    }

    /// The value of an export that is not a variable, but a module.
    pub(super) fn module_value(&mut self, id: ModuleId, binding: Binding) -> JsResult {
        match binding {
            Binding::Namespace(phase) => Ok(self.namespace(id, phase)?.into()),
            _ => self.module_source(id),
        }
    }

    // `import defer`.

    /// `IsModuleSCCEvaluated`
    fn is_evaluated(&self, id: ModuleId) -> bool {
        let root = self.modules[id].cycle_root.unwrap_or(id);
        self.modules[root].status == Status::Evaluated
    }

    /// The modules that a module needs before it can run.
    fn dependencies(&self, id: ModuleId) -> impl DoubleEndedIterator<Item = (ModuleId, Phase)> + '_ {
        let requests = self.modules[id].requests.iter().filter(|r| r.phase != Phase::Source);
        requests.filter_map(|r| Some((r.module?, r.phase)))
    }

    /// `GatherAsynchronousTransitiveDependencies`: what has to run before a
    /// deferred module so that it can run without waiting.
    fn gather_asynchronous(&self, root: ModuleId) -> Vec<ModuleId> {
        let mut seen = vec![false; self.modules.list.len()];
        let mut result = Vec::new();
        let mut pending = vec![root];
        while let Some(id) = pending.pop() {
            if std::mem::replace(&mut seen[id.0 as usize], true) {
                continue;
            }
            let module = &self.modules[id];
            if self.is_evaluated(id) && (!module.has_await || module.error.is_none()) {
                continue;
            }
            if module.status != Status::Linked || module.has_await {
                result.push(id);
            } else {
                pending.extend(self.dependencies(id).rev().map(|(id, _)| id));
            }
        }
        result
    }

    /// `ReadyForSyncExecution`
    fn can_run_now(&self, root: ModuleId) -> bool {
        let mut seen = vec![false; self.modules.list.len()];
        let mut pending = vec![root];
        while let Some(id) = pending.pop() {
            if std::mem::replace(&mut seen[id.0 as usize], true) || self.is_evaluated(id) {
                continue;
            }
            let module = &self.modules[id];
            if module.status != Status::Linked || module.has_await {
                return false;
            }
            pending.extend(self.dependencies(id).map(|(id, _)| id));
        }
        true
    }

    /// `EvaluateModuleSync`
    pub(crate) fn evaluate_now(&mut self, id: ModuleId) -> JsResult<()> {
        if self.is_evaluated(id) && self.modules[id].error.is_none() {
            return Ok(());
        }
        if !self.can_run_now(id) {
            let address = self.modules[id].address.clone();
            return self.throw_type(&format!("The module '{address}' cannot run at the moment"));
        }
        let promise = self.evaluate_module(id)?;
        self.set_handled(promise);
        match self.promise_result(promise) {
            Some(Err(error)) => Err(Error::Exception(error)),
            _ => Ok(()),
        }
    }

    /// Evaluates what a deferred module has to wait for. Returns a promise
    /// for all of it, or `None` if there is no such thing.
    fn evaluate_asynchronous(&mut self, id: ModuleId) -> JsResult<Option<ObjectId>> {
        let modules = self.gather_asynchronous(id);
        if modules.is_empty() {
            return Ok(None);
        }
        let constructor = self.intrinsics().promise.into();
        let all = self.new_capability(constructor)?;
        let remaining = self.heap.new_object(None, Kind::Number(modules.len() as f64));
        self.keep(all.promise);
        self.keep(all.resolve);
        self.keep(all.reject);
        self.keep(remaining.into());
        let mut promises = Vec::new();
        for module in modules {
            let promise = self.evaluate_module(module)?;
            self.keep(promise.into());
            promises.push(promise);
        }
        for promise in promises {
            let on_fulfilled = self.new_closure(one_evaluated, 1, vec![remaining.into(), all.resolve]);
            let on_rejected = all.reject;
            self.add_reaction(promise, Reaction::Then { capability: None, on_fulfilled, on_rejected });
        }
        self.to_object(all.promise).map(Some)
    }

    // `import()` and `import.meta`.

    pub(crate) fn import_call(&mut self, specifier: Value, options: Value, phase: Phase) -> JsResult {
        let referrer = self.referrer();
        let result = self.to_js_string(specifier).and_then(|specifier| {
            if !self.limits.can_import {
                return self.throw_type("import() is not allowed here");
            }
            let kind = self.import_attributes(options)?;
            Ok((specifier.to_string(), kind))
        });
        match result {
            Ok((specifier, kind)) => self.start_import(&specifier, &referrer, kind, phase),
            Err(Error::Exception(error)) => {
                let promise = self.new_promise();
                self.reject_promise(promise, error);
                Ok(promise.into())
            }
            Err(error) => Err(error),
        }
    }

    /// The `type` in the options of `import()`.
    fn import_attributes(&mut self, options: Value) -> JsResult<Option<String>> {
        if options.is_undefined() {
            return Ok(None);
        }
        let Value::Object(options) = options else {
            return self.throw_type("The second argument of import() must be an object");
        };
        let attributes = self.get(options, self.names.with)?;
        if attributes.is_undefined() {
            return Ok(None);
        }
        let Value::Object(attributes) = attributes else {
            return self.throw_type("The 'with' option of import() must be an object");
        };
        let mut kind = None;
        let mut unknown = false;
        for key in self.own_keys(attributes)? {
            if self.heap.is_symbol(key) {
                continue;
            }
            if !self.get_own_property(attributes, key)?.is_some_and(|p| p.flags.enumerable()) {
                continue;
            }
            let Value::String(value) = self.get(attributes, key)? else {
                return self.throw_type("Import attributes must be strings");
            };
            if key == PropertyKey::Atom(self.names.type_) {
                kind = Some(self.heap.string(value).to_string());
            } else {
                unknown = true;
            }
        }
        if unknown {
            return self.throw_type("Unsupported import attribute");
        }
        Ok(kind)
    }

    pub(crate) fn import_meta(&mut self) -> JsResult {
        let module = self.frames.last().and_then(|f| f.code.source.module);
        let Some(id) = module.map(ModuleId) else { return Ok(Value::Undefined) };
        if let Some(meta) = self.modules[id].meta {
            return Ok(meta.into());
        }
        let meta = self.heap.new_object(None, Kind::Ordinary);
        let address = self.modules[id].address.clone();
        let url = self.new_string(&address);
        self.put_value(meta, "url", url);
        // <https://html.spec.whatwg.org/multipage/webappapis.html#hostgetimportmetaproperties>
        let resolve = self.new_function_from("resolve", 1, move |vm, call| {
            let specifier = {
                let given = call.arg(vm, 0);
                vm.to_js_string(given)?.to_string()
            };
            match vm.hooks.resolve_module(vm.realm, &specifier, &address) {
                Ok(found) => Ok(vm.new_string(&found)),
                Err(message) => vm.throw_type(&message),
            }
        });
        self.put_value(meta, "resolve", resolve.into());
        self.modules[id].meta = Some(meta);
        Ok(meta.into())
    }

    // Exports.

    pub(super) fn requested(&self, id: ModuleId, request: usize) -> ModuleId {
        self.modules[id].requests[request].module.unwrap_or(id)
    }

    /// `ResolveExport`
    pub(super) fn resolve_export(
        &mut self,
        id: ModuleId,
        name: Atom,
        seen: &mut Vec<(ModuleId, Atom)>,
    ) -> JsResult<Resolution> {
        self.check_native_stack()?;
        self.tick()?;
        if seen.contains(&(id, name)) {
            return Ok(Resolution::Missing);
        }
        seen.push((id, name));
        let module = &self.modules[id];
        if let Some((_, slot)) = module.local_exports.iter().find(|(n, _)| *n == name) {
            return Ok(Resolution::Found(id, Binding::Variable(*slot)));
        }
        if let Some((_, request, from)) = module.indirect_exports.iter().find(|(n, ..)| *n == name) {
            let phase = module.requests[*request].phase;
            let (from, target) = (*from, self.requested(id, *request));
            return match from {
                ExportName::Namespace => Ok(Resolution::Found(target, Binding::Namespace(phase))),
                ExportName::Source => Ok(Resolution::Found(target, Binding::Source)),
                ExportName::Name(name) => self.resolve_export(target, name, seen),
            };
        }
        if name == self.names.default {
            return Ok(Resolution::Missing);
        }
        let mut found = Resolution::Missing;
        for index in 0..self.modules[id].star_exports.len() {
            let target = self.requested(id, self.modules[id].star_exports[index]);
            match (self.resolve_export(target, name, seen)?, found) {
                (Resolution::Ambiguous, _) => return Ok(Resolution::Ambiguous),
                (Resolution::Missing, _) => {}
                (resolution, Resolution::Missing) => found = resolution,
                (resolution, found) if resolution != found => return Ok(Resolution::Ambiguous),
                _ => {}
            }
        }
        Ok(found)
    }

    /// `GetExportedNames`
    fn exported_names(&self, root: ModuleId) -> Vec<Atom> {
        let mut names = Vec::new();
        let mut seen = vec![root];
        let mut position = 0;
        while let Some(id) = seen.get(position).copied() {
            position += 1;
            let module = &self.modules[id];
            let local = module.local_exports.iter().map(|(n, _)| *n);
            names.extend(
                local
                    .chain(module.indirect_exports.iter().map(|(n, ..)| *n))
                    .filter(|n| id == root || *n != self.names.default),
            );
            for request in &module.star_exports {
                let target = self.requested(id, *request);
                if !seen.contains(&target) {
                    seen.push(target);
                }
            }
        }
        names
    }

    /// `GetModuleNamespace`
    fn namespace(&mut self, id: ModuleId, phase: Phase) -> JsResult<ObjectId> {
        let is_deferred = phase == Phase::Defer;
        let module = &self.modules[id];
        let known = if is_deferred { module.deferred_namespace } else { module.namespace };
        if let Some(namespace) = known {
            return Ok(namespace);
        }
        self.check_native_stack()?;
        let kind = Kind::Namespace(Box::new(Namespace { module: id.0, is_deferred, exports: Vec::new() }));
        let object = self.heap.new_object(None, kind);
        let module = &mut self.modules[id];
        *(if is_deferred { &mut module.deferred_namespace } else { &mut module.namespace }) = Some(object);
        let mut names = self.exported_names(id);
        names.retain(|name| !is_deferred || *name != self.names.then);
        names.sort_by_cached_key(|n| self.heap[*n].text.clone());
        names.dedup();
        let mut exports = Vec::new();
        for name in names {
            match self.resolve_export(id, name, &mut Vec::new())? {
                Resolution::Found(target, Binding::Variable(slot)) => {
                    exports.extend(self.modules[target].environment.map(|e| (name, e, slot)));
                }
                Resolution::Found(target, binding) => {
                    // Without a source, using it is an error, like for a variable without a value.
                    let value = match self.module_value(target, binding) {
                        Err(Error::Exception(_)) if binding == Binding::Source => Value::Empty,
                        value => value?,
                    };
                    exports.push((
                        name,
                        self.heap.new_environment(None, [value.into()].as_slice().into()),
                        0,
                    ));
                }
                Resolution::Missing | Resolution::Ambiguous => {}
            }
        }
        if let Kind::Namespace(namespace) = &mut self.heap[object].kind {
            namespace.exports = exports;
        }
        let tag = self.new_string(if is_deferred { "Deferred Module" } else { "Module" });
        self.heap.put(object, self.names.sym_to_string_tag, tag, Flags::NONE);
        self.heap[object].extensible = false;
        Ok(object)
    }

    // Linking.

    fn link_module(&mut self, id: ModuleId) -> JsResult<()> {
        let mut stack = Vec::new();
        let result = self.link_inner(id, &mut stack, 0);
        if result.is_err() {
            for id in stack {
                self.modules[id].status = Status::Unlinked;
            }
        }
        result.map(|_| ())
    }

    fn link_inner(&mut self, id: ModuleId, stack: &mut Vec<ModuleId>, mut index: u32) -> JsResult<u32> {
        self.check_native_stack()?;
        if self.modules[id].status != Status::Unlinked {
            return Ok(index);
        }
        let module = &mut self.modules[id];
        module.status = Status::Linking;
        module.index = index;
        module.ancestor = index;
        index += 1;
        stack.push(id);
        let dependencies: Vec<_> = self.dependencies(id).map(|(id, _)| id).collect();
        for required in dependencies {
            index = self.link_inner(required, stack, index)?;
            if self.modules[required].status == Status::Linking {
                let ancestor = self.modules[required].ancestor;
                let module = &mut self.modules[id];
                module.ancestor = module.ancestor.min(ancestor);
            }
        }
        self.initialize_environment(id)?;
        if self.modules[id].ancestor == self.modules[id].index {
            while let Some(member) = stack.pop() {
                self.modules[member].status = Status::Linked;
                if member == id {
                    break;
                }
            }
        }
        Ok(index)
    }

    /// `InitializeEnvironment`: connects imports and creates hoisted functions.
    fn initialize_environment(&mut self, id: ModuleId) -> JsResult<()> {
        for index in 0..self.modules[id].indirect_exports.len() {
            let name = self.modules[id].indirect_exports[index].0;
            let resolution = self.resolve_export(id, name, &mut Vec::new())?;
            self.check_resolution(resolution, id, name)?;
        }
        for (request, name) in self.modules[id].host_imports.clone() {
            let target = self.requested(id, request);
            let resolution = self.resolve_export(target, name, &mut Vec::new())?;
            self.check_resolution(resolution, target, name)?;
        }
        let Some(environment) = self.modules[id].environment else { return Ok(()) };
        for index in 0..self.modules[id].imports.len() {
            let import = &self.modules[id].imports[index];
            let (name, slot, request) = (import.name, import.slot, import.request);
            let target = self.requested(id, request);
            let value = match name {
                ExportName::Namespace => {
                    let phase = self.modules[id].requests[request].phase;
                    self.namespace(target, phase)?.into()
                }
                ExportName::Source => self.module_source(target)?,
                ExportName::Name(name) => {
                    let resolution = self.resolve_export(target, name, &mut Vec::new())?;
                    match self.check_resolution(resolution, target, name)? {
                        (module, Binding::Variable(slot)) => {
                            let environment = self.modules[module].environment.unwrap_or(environment);
                            self.heap.new_object(None, Kind::Reference { environment, slot }).into()
                        }
                        (module, binding) => self.module_value(module, binding)?,
                    }
                }
            };
            self.heap.environments[environment].slots[slot as usize] = value.into();
        }
        if let Some(code) = self.modules[id].code.clone() {
            let outer = std::mem::replace(&mut self.realm, self.modules[id].realm);
            let function = self.bare_closure(code, Some(environment));
            self.realm = outer;
            let coroutine = self.call(function, Value::Undefined, &[])?;
            self.modules[id].coroutine = coroutine.as_object();
        }
        Ok(())
    }

    fn check_resolution(
        &mut self,
        resolution: Resolution,
        id: ModuleId,
        name: Atom,
    ) -> JsResult<(ModuleId, Binding)> {
        let problem = match resolution {
            Resolution::Found(module, slot) => return Ok((module, slot)),
            Resolution::Missing => "does not provide an export named",
            Resolution::Ambiguous => "has conflicting star exports for the name",
        };
        let message =
            format!("The module '{}' {problem} '{}'", self.modules[id].address, self.heap[name].text);
        self.throw(ErrorKind::Syntax, &message)
    }

    // Evaluation.

    /// `Evaluate`. Returns a promise that settles when the module has run.
    fn evaluate_module(&mut self, mut id: ModuleId) -> JsResult<ObjectId> {
        if matches!(self.modules[id].status, Status::EvaluatingAsync | Status::Evaluated) {
            id = self.modules[id].cycle_root.unwrap_or(id);
        }
        if let Some(capability) = self.modules[id].capability {
            return self.to_object(capability.promise);
        }
        let constructor = self.intrinsics().promise.into();
        let capability = self.new_capability(constructor)?;
        self.modules[id].capability = Some(capability);
        let mut stack = Vec::new();
        match self.evaluate_inner(id, &mut stack, 0) {
            Ok(_) => {
                if self.modules[id].status == Status::Evaluated {
                    self.call(capability.resolve, Value::Undefined, &[Value::Undefined])?;
                }
            }
            Err(Error::Exception(error)) => {
                for member in stack {
                    self.modules[member].status = Status::Evaluated;
                    self.modules[member].error = Some(error);
                }
                self.modules[id].error.get_or_insert(error);
                self.modules[id].status = Status::Evaluated;
                self.call(capability.reject, Value::Undefined, &[error])?;
            }
            Err(error) => return Err(error),
        }
        self.to_object(capability.promise)
    }

    /// `InnerModuleEvaluation`
    fn evaluate_inner(&mut self, id: ModuleId, stack: &mut Vec<ModuleId>, mut index: u32) -> JsResult<u32> {
        self.check_native_stack()?;
        match self.modules[id].status {
            Status::EvaluatingAsync | Status::Evaluated => {
                return match self.modules[id].error {
                    Some(error) => Err(Error::Exception(error)),
                    None => Ok(index),
                };
            }
            Status::Linked => {}
            _ => return Ok(index),
        }
        let module = &mut self.modules[id];
        module.status = Status::Evaluating;
        module.index = index;
        module.ancestor = index;
        module.pending_dependencies = 0;
        index += 1;
        stack.push(id);
        let mut dependencies = Vec::new();
        for (required, phase) in self.dependencies(id) {
            let modules =
                if phase == Phase::Defer { self.gather_asynchronous(required) } else { vec![required] };
            for module in modules {
                if !dependencies.contains(&module) {
                    dependencies.push(module);
                }
            }
        }
        for mut required in dependencies {
            index = self.evaluate_inner(required, stack, index)?;
            if self.modules[required].status == Status::Evaluating {
                let ancestor = self.modules[required].ancestor;
                let module = &mut self.modules[id];
                module.ancestor = module.ancestor.min(ancestor);
            } else {
                required = self.modules[required].cycle_root.unwrap_or(required);
                if let Some(error) = self.modules[required].error {
                    return Err(Error::Exception(error));
                }
            }
            if self.modules[required].async_order.is_some()
                && self.modules[required].status != Status::Evaluated
            {
                self.modules[id].pending_dependencies += 1;
                self.modules[required].async_parents.push(id);
            }
        }
        if self.modules[id].pending_dependencies > 0 || self.modules[id].has_await {
            self.modules.async_counter += 1;
            self.modules[id].async_order = Some(self.modules.async_counter);
            if self.modules[id].pending_dependencies == 0 {
                self.execute_async(id)?;
            }
        } else {
            self.execute(id)?;
        }
        if self.modules[id].ancestor == self.modules[id].index {
            while let Some(member) = stack.pop() {
                let module = &mut self.modules[member];
                module.cycle_root = Some(id);
                module.status = if module.async_order.is_some() && module.status != Status::Evaluated {
                    Status::EvaluatingAsync
                } else {
                    Status::Evaluated
                };
                if member == id {
                    break;
                }
            }
        }
        Ok(index)
    }

    /// Runs the module's code up to its first `await`. Returns its promise.
    fn start_module(&mut self, id: ModuleId) -> JsResult<Option<ObjectId>> {
        let Some(coroutine) = self.modules[id].coroutine.take() else { return Ok(None) };
        self.keep(coroutine.into());
        let promise = self.coroutine(coroutine).and_then(|c| c.promise);
        self.resume(coroutine, Completion::Normal(Value::Undefined))?;
        Ok(promise)
    }

    /// Runs a module without `await`, which finishes right away.
    fn execute(&mut self, id: ModuleId) -> JsResult<()> {
        if let Some(host) = self.modules[id].host.clone() {
            return self.evaluate_host_module(id, host);
        }
        let Some(promise) = self.start_module(id)? else { return Ok(()) };
        self.rejections.retain(|(r, _)| *r != promise);
        match self.promise(promise) {
            Some(p) if p.state == PromiseState::Rejected => Err(Error::Exception(p.result)),
            _ => Ok(()),
        }
    }

    /// `ExecuteAsyncModule`
    fn execute_async(&mut self, id: ModuleId) -> JsResult<()> {
        let Some(promise) = self.start_module(id)? else { return Ok(()) };
        let captures = vec![Value::from(id.0)];
        let on_fulfilled = self.new_closure(module_fulfilled, 0, captures.clone());
        let on_rejected = self.new_closure(module_rejected, 1, captures);
        self.add_reaction(promise, Reaction::Then { capability: None, on_fulfilled, on_rejected });
        Ok(())
    }

    /// `AsyncModuleExecutionFulfilled`
    fn async_fulfilled(&mut self, id: ModuleId) -> JsResult<()> {
        if self.modules[id].status == Status::Evaluated {
            return Ok(());
        }
        self.modules[id].status = Status::Evaluated;
        if let Some(capability) = self.modules[id].capability {
            self.call(capability.resolve, Value::Undefined, &[Value::Undefined])?;
        }
        let mut ready = Vec::new();
        self.gather_ancestors(id, &mut ready)?;
        ready.sort_by_key(|m| self.modules[*m].async_order);
        for id in ready {
            if self.modules[id].status == Status::Evaluated {
                continue;
            }
            if self.modules[id].has_await {
                self.execute_async(id)?;
                continue;
            }
            match self.execute(id) {
                Ok(()) => {
                    self.modules[id].status = Status::Evaluated;
                    if let Some(capability) = self.modules[id].capability {
                        self.call(capability.resolve, Value::Undefined, &[Value::Undefined])?;
                    }
                }
                Err(Error::Exception(error)) => self.async_rejected(id, error)?,
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    /// `GatherAvailableAncestors`
    fn gather_ancestors(&mut self, id: ModuleId, ready: &mut Vec<ModuleId>) -> JsResult<()> {
        self.check_native_stack()?;
        for parent in self.modules[id].async_parents.clone() {
            let root = self.modules[parent].cycle_root.unwrap_or(parent);
            if ready.contains(&parent) || self.modules[root].error.is_some() {
                continue;
            }
            let module = &mut self.modules[parent];
            module.pending_dependencies = module.pending_dependencies.saturating_sub(1);
            if module.pending_dependencies == 0 {
                ready.push(parent);
                if !self.modules[parent].has_await {
                    self.gather_ancestors(parent, ready)?;
                }
            }
        }
        Ok(())
    }

    /// `AsyncModuleExecutionRejected`
    fn async_rejected(&mut self, id: ModuleId, error: Value) -> JsResult<()> {
        self.check_native_stack()?;
        if self.modules[id].status == Status::Evaluated {
            return Ok(());
        }
        self.modules[id].error = Some(error);
        self.modules[id].status = Status::Evaluated;
        if let Some(capability) = self.modules[id].capability {
            self.call(capability.reject, Value::Undefined, &[error])?;
        }
        for parent in self.modules[id].async_parents.clone() {
            self.async_rejected(parent, error)?;
        }
        Ok(())
    }
}

fn captured_module(vm: &Vm, call: &Call) -> ModuleId {
    ModuleId(call.capture(vm, 0).as_number().unwrap_or(0.0) as u32)
}

fn import_finished(vm: &mut Vm, call: &Call) -> JsResult {
    let id = captured_module(vm, call);
    let phase = if call.capture(vm, 3) == Value::TRUE { Phase::Defer } else { Phase::Evaluation };
    match vm.namespace(id, phase) {
        Ok(namespace) => vm.call(call.capture(vm, 1), Value::Undefined, &[namespace.into()]),
        Err(Error::Exception(error)) => vm.call(call.capture(vm, 2), Value::Undefined, &[error]),
        Err(error) => Err(error),
    }
}

/// Counts the modules that a deferred import waits for.
fn one_evaluated(vm: &mut Vm, call: &Call) -> JsResult {
    let Value::Object(remaining) = call.capture(vm, 0) else { return Ok(Value::Undefined) };
    if let Kind::Number(count) = &mut vm.heap[remaining].kind {
        *count -= 1.0;
        if *count == 0.0 {
            vm.call(call.capture(vm, 1), Value::Undefined, &[])?;
        }
    }
    Ok(Value::Undefined)
}

fn module_fulfilled(vm: &mut Vm, call: &Call) -> JsResult {
    vm.async_fulfilled(captured_module(vm, call))?;
    Ok(Value::Undefined)
}

fn module_rejected(vm: &mut Vm, call: &Call) -> JsResult {
    let error = call.arg(vm, 0);
    vm.async_rejected(captured_module(vm, call), error)?;
    Ok(Value::Undefined)
}
