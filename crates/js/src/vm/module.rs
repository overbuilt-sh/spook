//! ECMAScript modules: loading, linking and evaluation.

use super::*;
use crate::compiler::{Source, compile};
use crate::hash::FastMap;
use crate::heap::{Atom, Capability, Completion, Namespace, PromiseState, PropertyKey, Reaction};
use crate::host::ModuleSource;
use crate::syntax::ast::{FunctionId, ImportName};
use crate::syntax::names::Name;
use crate::syntax::scope::ScopeId;
use crate::syntax::{Goal, ParseOptions, parse, resolve};

/// A module known to the runtime.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ModuleId(pub(crate) u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Status {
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
}

#[derive(Debug)]
struct Request {
    specifier: String,
    kind: Option<String>,
    /// Known once the graph is being loaded.
    module: Option<ModuleId>,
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
    status: Status,
    realm: u32,
    code: Option<Rc<Code>>,
    environment: Option<EnvironmentId>,
    /// The module's function, stopped where linking ends.
    coroutine: Option<ObjectId>,
    requests: Vec<Request>,
    imports: Vec<Import>,
    local_exports: Vec<(Atom, u32)>,
    indirect_exports: Vec<(Atom, usize, ExportName)>,
    star_exports: Vec<usize>,
    namespace: Option<ObjectId>,
    meta: Option<ObjectId>,
    error: Option<Value>,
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

impl Module {
    fn new(address: String, realm: u32) -> Self {
        Self {
            address,
            status: Status::Loading,
            realm,
            code: None,
            environment: None,
            coroutine: None,
            requests: Vec::new(),
            imports: Vec::new(),
            local_exports: Vec::new(),
            indirect_exports: Vec::new(),
            star_exports: Vec::new(),
            namespace: None,
            meta: None,
            error: None,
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
    waiting: Vec<(ModuleId, Capability)>,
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
        let waiting = self.waiting.iter().filter(|(id, _)| self[*id].realm == realm);
        waiting.for_each(|(_, c)| c.trace(m));
    }

    /// Lets go of the modules of a realm that is gone. Their numbers stay.
    pub fn forget(&mut self, realm: u32) {
        self.by_address.retain(|(of, _), _| *of != realm);
        let list = &self.list;
        self.waiting.retain(|(id, _)| list[id.0 as usize].realm != realm);
        for module in self.list.iter_mut().filter(|module| module.realm == realm) {
            *module = Module::new(String::new(), u32::MAX);
        }
    }
}

impl Trace for Module {
    fn trace(&self, m: &mut Marker<'_>) {
        self.code.iter().for_each(|c| m.code(c));
        self.environment.iter().for_each(|e| m.environment(*e));
        let objects = [self.coroutine, self.namespace, self.meta];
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
enum Resolution {
    Found(ModuleId, Option<u32>),
    Missing,
    Ambiguous,
}

type ModuleKey = (String, Option<String>);

impl Vm {
    // Loading.

    /// Imports a module like `import()` does: loads what it needs through the
    /// host's hooks, then evaluates it. Returns the promise of its namespace.
    pub fn import(&mut self, specifier: &str, referrer: &str) -> JsResult<ObjectId> {
        self.enter(|vm| {
            let promise = vm.start_import(specifier, referrer, None)?;
            vm.to_object(promise)
        })
    }

    /// Like `import`, for a module whose source the host has at hand, such as
    /// an inline script. `address` identifies it and is what its own imports are relative to.
    pub fn import_source(&mut self, source: &str, address: &str) -> JsResult<ObjectId> {
        self.enter(|vm| {
            let constructor = vm.intrinsics().promise.into();
            let capability = vm.new_capability(constructor)?;
            let id = vm.add_module((address.to_owned(), None));
            vm.fill_module(id, None, ModuleSource::Ready(source.to_owned()));
            vm.load_requests(vec![id]);
            vm.modules.waiting.push((id, capability));
            vm.settle_waiting();
            vm.to_object(capability.promise)
        })
    }

    /// Whether a module was asked for or loaded already.
    pub fn has_module(&self, address: &str) -> bool {
        self.modules.by_address.contains_key(&(self.realm, (address.to_owned(), None)))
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
            vm.load_requests(vec![id]);
            vm.settle_waiting();
            Ok(())
        });
    }

    fn start_import(&mut self, specifier: &str, referrer: &str, kind: Option<String>) -> JsResult {
        let constructor = self.intrinsics().promise.into();
        let capability = self.new_capability(constructor)?;
        match self.hooks.resolve_module(self.realm, specifier, referrer) {
            Ok(address) => {
                let id = self.load_module((address, kind));
                self.load_requests(vec![id]);
                self.modules.waiting.push((id, capability));
                self.settle_waiting();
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

    /// The module at an address, asking the host for it if it is new.
    fn load_module(&mut self, key: ModuleKey) -> ModuleId {
        let key = (self.realm, key);
        if let Some(id) = self.modules.by_address.get(&key) {
            return *id;
        }
        let key = key.1;
        let source = self.hooks.load_module(self.realm, &key.0, key.1.as_deref());
        let kind = key.1.clone();
        let id = self.add_module(key);
        self.fill_module(id, kind.as_deref(), source);
        id
    }

    /// Finds everything the given modules import, directly or not.
    fn load_requests(&mut self, mut pending: Vec<ModuleId>) {
        while let Some(id) = pending.pop() {
            for index in 0..self.modules[id].requests.len() {
                let module = &self.modules[id];
                let request = &module.requests[index];
                if request.module.is_some() {
                    continue;
                }
                let kind = request.kind.clone();
                let realm = module.realm;
                let address = self.hooks.resolve_module(realm, &request.specifier, &module.address);
                match address {
                    Ok(address) => {
                        let requested = self.in_realm(realm, |vm| vm.load_module((address, kind)));
                        self.modules[id].requests[index].module = Some(requested);
                        pending.push(requested);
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
            ModuleSource::Pending => return,
            ModuleSource::Failed(message) => {
                let error = self.new_error(ErrorKind::Type, &message);
                return self.fail_module(id, error.into());
            }
            ModuleSource::Ready(text) => text,
            ModuleSource::Moved(text, address) => {
                self.modules[id].address = address;
                text
            }
        };
        let result = match kind {
            None => self.parse_module(id, &text),
            Some("json") => self.json_module(id, &text),
            Some(kind) => self.throw_type(&format!("Unknown module type '{kind}'")),
        };
        if let Err(Error::Exception(error)) = result {
            self.fail_module(id, error);
        }
    }

    fn json_module(&mut self, id: ModuleId, text: &str) -> JsResult<()> {
        let value = self.parse_json(&JsString::from(text))?;
        let environment = self.heap.new_environment(None, vec![value]);
        let default = self.names.default;
        let module = &mut self.modules[id];
        module.environment = Some(environment);
        module.local_exports = vec![(default, 0)];
        module.status = Status::Unlinked;
        Ok(())
    }

    fn parse_module(&mut self, id: ModuleId, text: &str) -> JsResult<()> {
        let source = Rc::new(Source::new(self.modules[id].address.as_str(), text, Some(id.0)));
        let stack = self.native_stack;
        let compiled = parse(text, ParseOptions::new(Goal::Module, stack)).and_then(|mut ast| {
            resolve(&mut ast, None, stack)?;
            let code = compile(&ast, Rc::clone(&source), &mut self.heap, None, stack)?;
            Ok((ast, code))
        });
        let (ast, code) = match compiled {
            Ok(compiled) => compiled,
            Err(error) => return self.throw_syntax(&error, &source),
        };
        let scope: ScopeId = ast[FunctionId(0)].scope;
        let slot = |name: Name| ast[scope].get(name).map_or(0, |b| b.slot);
        let mut atom = |name: Name| self.heap.intern(ast.names.get(name));
        let mut export = |name: ImportName| match name {
            ImportName::Name(name) => ExportName::Name(atom(name)),
            ImportName::Namespace => ExportName::Namespace,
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
        let environment = self.heap.new_environment(None, code.environments[0].clone());
        let module = &mut self.modules[id];
        module.imports = imports;
        module.indirect_exports = indirect;
        module.local_exports = local;
        module.star_exports = info.star_exports.iter().map(|r| *r as usize).collect();
        module.requests = info
            .requests
            .iter()
            .map(|(name, kind)| Request { specifier: text(*name), kind: kind.map(text), module: None })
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
        for (id, capability) in waiting {
            match self.graph_state(id) {
                Ok(true) => {
                    self.jobs.push_back(Job::Import { module: id, capability, error: None });
                }
                Ok(false) => self.modules.waiting.push((id, capability)),
                Err(error) => {
                    self.jobs.push_back(Job::Import { module: id, capability, error: Some(error) });
                }
            }
        }
    }

    /// Whether everything reachable has loaded, or the first error.
    fn graph_state(&self, root: ModuleId) -> Result<bool, Value> {
        let mut seen = vec![false; self.modules.list.len()];
        let mut pending = vec![root];
        let mut complete = true;
        while let Some(id) = pending.pop() {
            if std::mem::replace(&mut seen[id.0 as usize], true) {
                continue;
            }
            let module = &self.modules[id];
            match module.status {
                Status::Loading => complete = false,
                Status::Failed => return Err(module.error.unwrap_or_default()),
                Status::Unlinked => {
                    pending.extend(module.requests.iter().rev().filter_map(|r| r.module));
                }
                _ => {}
            }
        }
        Ok(complete)
    }

    /// `ContinueDynamicImport`
    pub(crate) fn finish_import(
        &mut self,
        id: ModuleId,
        capability: Capability,
        error: Option<Value>,
    ) -> JsResult<()> {
        let result = match error {
            Some(error) => Err(Error::Exception(error)),
            None => self.link_module(id),
        };
        match result {
            Ok(()) => {
                let promise = self.evaluate_module(id)?;
                let namespace = self.new_closure(
                    import_finished,
                    0,
                    vec![Value::from(id.0), capability.resolve, capability.reject],
                );
                let reaction = Reaction::Then {
                    capability: None,
                    on_fulfilled: namespace,
                    on_rejected: capability.reject,
                };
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

    // `import()` and `import.meta`.

    pub(crate) fn import_call(&mut self, specifier: Value, options: Value) -> JsResult {
        let referrer = self.frames.last().map_or_else(String::new, |f| f.code.source.name.clone());
        let result = self.to_js_string(specifier).and_then(|specifier| {
            let kind = self.import_attributes(options)?;
            Ok((specifier.to_string(), kind))
        });
        match result {
            Ok((specifier, kind)) => self.start_import(&specifier, &referrer, kind),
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

    fn requested(&self, id: ModuleId, request: usize) -> ModuleId {
        self.modules[id].requests[request].module.unwrap_or(id)
    }

    /// `ResolveExport`
    fn resolve_export(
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
            return Ok(Resolution::Found(id, Some(*slot)));
        }
        if let Some((_, request, from)) = module.indirect_exports.iter().find(|(n, ..)| *n == name) {
            let (from, target) = (*from, self.requested(id, *request));
            return match from {
                ExportName::Namespace => Ok(Resolution::Found(target, None)),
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
    pub(crate) fn namespace(&mut self, id: ModuleId) -> JsResult<ObjectId> {
        if let Some(namespace) = self.modules[id].namespace {
            return Ok(namespace);
        }
        self.check_native_stack()?;
        let kind = Kind::Namespace(Box::new(Namespace { module: id.0, exports: Vec::new() }));
        let object = self.heap.new_object(None, kind);
        self.modules[id].namespace = Some(object);
        let mut names = self.exported_names(id);
        names.sort_by_cached_key(|n| self.heap[*n].text.clone());
        names.dedup();
        let mut exports = Vec::new();
        for name in names {
            match self.resolve_export(id, name, &mut Vec::new())? {
                Resolution::Found(target, Some(slot)) => {
                    exports.extend(self.modules[target].environment.map(|e| (name, e, slot)));
                }
                Resolution::Found(target, None) => {
                    let namespace = self.namespace(target)?;
                    exports.push((name, self.heap.new_environment(None, vec![namespace.into()]), 0));
                }
                Resolution::Missing | Resolution::Ambiguous => {}
            }
        }
        if let Kind::Namespace(namespace) = &mut self.heap[object].kind {
            namespace.exports = exports;
        }
        let tag = self.new_string("Module");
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
        for request in 0..self.modules[id].requests.len() {
            let required = self.requested(id, request);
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
        let Some(environment) = self.modules[id].environment else { return Ok(()) };
        for index in 0..self.modules[id].imports.len() {
            let import = &self.modules[id].imports[index];
            let (name, slot) = (import.name, import.slot);
            let target = self.requested(id, import.request);
            let value = match name {
                ExportName::Namespace => self.namespace(target)?.into(),
                ExportName::Name(name) => {
                    let resolution = self.resolve_export(target, name, &mut Vec::new())?;
                    match self.check_resolution(resolution, target, name)? {
                        (module, Some(slot)) => {
                            let environment = self.modules[module].environment.unwrap_or(environment);
                            self.heap.new_object(None, Kind::Reference { environment, slot }).into()
                        }
                        (module, None) => self.namespace(module)?.into(),
                    }
                }
            };
            self.heap.environments[environment].slots[slot as usize] = value;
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
    ) -> JsResult<(ModuleId, Option<u32>)> {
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
        for request in 0..self.modules[id].requests.len() {
            let mut required = self.requested(id, request);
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
        let Some(promise) = self.start_module(id)? else { return Ok(()) };
        self.rejections.retain(|r| *r != promise);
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
    match vm.namespace(id) {
        Ok(namespace) => vm.call(call.capture(vm, 1), Value::Undefined, &[namespace.into()]),
        Err(Error::Exception(error)) => vm.call(call.capture(vm, 2), Value::Undefined, &[error]),
        Err(error) => Err(error),
    }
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
