use super::*;
use crate::heap::ElementKind;
use crate::vm::decorator::Initializers;

impl Compiler<'_> {
    /// Pushes the constructor of a class.
    pub(super) fn class(&mut self, id: ClassId, hint: NameHint) -> Result<()> {
        if self.is_strict() {
            return self.class_parts(id, hint);
        }
        let start = self.unit.ops.len() as u32;
        self.unit.class_head = true;
        let result = self.class_parts(id, hint);
        self.unit.class_head = false;
        self.unit.strict_ranges.push((start, self.unit.ops.len() as u32));
        result
    }

    fn class_parts(&mut self, id: ClassId, hint: NameHint) -> Result<()> {
        self.check_depth()?;
        let ast = self.ast;
        let class = &ast[id];
        let at = class.start;
        let from_key = class.name.is_none() && matches!(hint, NameHint::Key);
        let outer_scope = self.scope;
        if class.record.is_some() {
            self.decorators(&class.decorators)?;
            self.emit(Op::NewDecorations(class.decorators.len() as u32));
        }
        self.enter_scope(class.scope)?;
        if let Some(record) = class.record {
            self.initialize(record);
        }
        let storages = class.members.iter().filter_map(|m| match m {
            Member::Accessor { storage, .. } => Some(storage),
            _ => None,
        });
        for name in class.private_names.iter().chain(storages) {
            let index = self.name_index(*name);
            self.emit(Op::NewPrivateName(index));
            self.initialize(*name);
        }
        match class.heritage {
            Some(heritage) => {
                self.expr(heritage)?;
                self.at(at);
                self.emit(Op::ClassHeritage);
            }
            None => {
                self.emit(Op::ClassDefaults);
            }
        }
        let name = match (class.name, hint) {
            (Some(name), _) | (None, NameHint::Static(name)) => Some(self.atom(name)),
            _ => None,
        };
        let constructor = self.function(class.constructor, name, class.instance_init.is_some())?;
        self.emit(Op::CreateClass(constructor));
        if from_key {
            self.emit(Op::NameFromKey { under: true });
        }

        // On the stack: constructor, prototype.
        match class.record {
            Some(record) => self.decorated_members(record, &class.members)?,
            None => class.members.iter().try_for_each(|member| self.member(member))?,
        }
        if let Some(init) = class.instance_init {
            let init = self.function(init, None, false)?;
            self.emit(Op::Closure(init));
            self.emit(Op::SetInstanceInit);
        }
        if let Some(record) = class.record {
            return self.finish_decorated(class, record, outer_scope);
        }
        self.emit(Op::Pop);
        if let Some(name) = class.name {
            self.emit(Op::Dup);
            self.initialize(name);
        }
        if let Some(init) = class.static_init {
            let init = self.function(init, None, false)?;
            self.emit(Op::Dup);
            self.emit(Op::Closure(init));
            self.emit(Op::SetHome);
            self.emit(Op::Swap);
            self.emit(Op::Call(0));
            self.emit(Op::Pop);
        }
        self.leave_scope(class.scope);
        self.scope = outer_scope;
        Ok(())
    }

    /// Pushes decorators, each with its receiver.
    fn decorators(&mut self, decorators: &[ExprId]) -> Result<()> {
        decorators.iter().try_for_each(|decorator| self.callee(*decorator))
    }

    /// Puts what the class consists of into its record, and lets the decorators
    /// of members run.
    fn decorated_members(&mut self, record: Name, members: &[Member]) -> Result<()> {
        // The number of decorators before the next member, and of elements so far.
        let (mut count, mut index) = (0, 0);
        let mut bindings = Vec::new();
        for member in members {
            let (kind, is_static) = match member {
                Member::Decorators(decorators) => {
                    self.decorators(decorators)?;
                    let Ok(length) = u16::try_from(decorators.len()) else {
                        return Err(SyntaxError::new("Too many decorators", self.unit.position));
                    };
                    count = length;
                    continue;
                }
                Member::FieldKey { .. } => {
                    self.member(member)?;
                    continue;
                }
                Member::DecoratedField { name, is_static } => {
                    self.field_key(*name);
                    self.emit(Op::Undefined);
                    (ElementKind::Field, *is_static)
                }
                Member::Method { name, function, kind, is_static } => {
                    self.property_key(*name)?;
                    self.function_expression(*function, NameHint::None)?;
                    (ElementKind::Method(*kind), *is_static)
                }
                Member::PrivateMethod { name, function, binding, kind } => {
                    self.load(*name, u32::MAX);
                    self.function_expression(*function, NameHint::None)?;
                    bindings.push((index, *binding));
                    (ElementKind::Method(*kind), false)
                }
                Member::Accessor { name, storage, is_static, binding } => {
                    self.property_key(*name)?;
                    self.load(*storage, u32::MAX);
                    bindings.extend(binding.map(|binding| (index, binding)));
                    (ElementKind::Accessor, *is_static)
                }
            };
            self.load(record, u32::MAX);
            self.emit(Op::AddClassElement { kind, is_static, count });
            count = 0;
            index += 1;
        }
        self.load(record, u32::MAX);
        self.emit(Op::DecorateElements);
        for (index, binding) in bindings {
            self.load(record, u32::MAX);
            self.emit(Op::DecoratedElement(index));
            self.initialize(binding);
        }
        Ok(())
    }

    /// Lets the decorators of a class run and initializes what they returned.
    fn finish_decorated(&mut self, class: &Class, record: Name, outer_scope: ScopeId) -> Result<()> {
        // In static fields, `super` still belongs to the class itself.
        let mut static_init = None;
        if let Some(init) = class.static_init {
            let init = self.function(init, None, false)?;
            let slot = self.new_local()?;
            self.emit(Op::Swap);
            self.emit(Op::Closure(init));
            self.emit(Op::SetHome);
            self.emit(Op::StoreLocal(slot));
            self.emit(Op::Swap);
            static_init = Some(slot);
        }
        self.load(record, u32::MAX);
        self.emit(Op::DecorateClass);
        self.emit(Op::Pop);
        if let Some(name) = class.name {
            self.emit(Op::Dup);
            self.initialize(name);
        }
        self.load(record, u32::MAX);
        self.emit(Op::RunInitializers(Initializers::Static));
        if let Some(slot) = static_init {
            self.emit(Op::Dup);
            self.emit(Op::LoadLocal(slot));
            self.emit(Op::Swap);
            self.emit(Op::Call(0));
            self.emit(Op::Pop);
        }
        self.load(record, u32::MAX);
        self.emit(Op::RunInitializers(Initializers::Class));
        self.leave_scope(class.scope);
        self.scope = outer_scope;
        Ok(())
    }

    /// Pushes the key of a field.
    fn field_key(&mut self, name: FieldName) {
        match name {
            FieldName::Static(name) => self.push_key(name),
            FieldName::Private(name) | FieldName::Computed(name) => self.load(name, u32::MAX),
        }
    }

    fn member(&mut self, member: &Member) -> Result<()> {
        match member {
            Member::Method { name, function, kind, is_static } => {
                if *is_static {
                    self.emit(Op::Swap);
                }
                self.property_key(*name)?;
                self.function_expression(*function, NameHint::None)?;
                self.emit(match name {
                    PropertyName::Private(_) => Op::DefinePrivateMethod(*kind),
                    _ => Op::DefineMethod { kind: *kind, enumerable: false },
                });
                if *is_static {
                    self.emit(Op::Swap);
                }
            }
            Member::PrivateMethod { function, binding, .. } => {
                self.function_expression(*function, NameHint::None)?;
                self.emit(Op::SetHome);
                self.initialize(*binding);
            }
            Member::FieldKey { key, binding } => {
                self.expr(*key)?;
                self.emit(Op::ToPropertyKey);
                self.initialize(*binding);
            }
            Member::Accessor { name, storage, binding: Some(binding), .. } => {
                self.property_key(*name)?;
                self.load(*storage, u32::MAX);
                self.emit(Op::AccessorPair);
                self.initialize(*binding);
            }
            // Only classes with a record have these.
            Member::Decorators(_) | Member::DecoratedField { .. } => {}
            Member::Accessor { name, storage, is_static, .. } => {
                if *is_static {
                    self.emit(Op::Swap);
                }
                self.property_key(*name)?;
                self.load(*storage, u32::MAX);
                self.emit(Op::DefineAccessorField);
                if *is_static {
                    self.emit(Op::Swap);
                }
            }
        }
        Ok(())
    }

    /// The body of the function that initializes fields.
    pub(super) fn fields(&mut self, fields: &[FieldInit]) -> Result<()> {
        for field in fields {
            self.emit(Op::LoadThis);
            match field {
                FieldInit::Added { record } => {
                    self.load(*record, u32::MAX);
                    self.emit(Op::RunInitializers(Initializers::Instance));
                    self.emit(Op::Pop);
                }
                FieldInit::PrivateMethod { name, kind, binding, is_ready } => {
                    self.load(*name, u32::MAX);
                    self.load(*binding, u32::MAX);
                    self.emit(match is_ready {
                        true => Op::InstallPrivate(*kind),
                        false => Op::DefinePrivateMethod(*kind),
                    });
                    self.emit(Op::Pop);
                }
                FieldInit::StaticBlock(block) => {
                    self.function_expression(*block, NameHint::None)?;
                    self.emit(Op::SetHome);
                    self.emit(Op::Swap);
                    self.emit(Op::Call(0));
                    self.emit(Op::Pop);
                }
                FieldInit::Field { name, value, at, decorated } => {
                    self.at(*at);
                    self.field_key(*name);
                    let hint = match name {
                        FieldName::Static(name) | FieldName::Private(name) => NameHint::Static(*name),
                        FieldName::Computed(_) => NameHint::Key,
                    };
                    match value {
                        Some(value) => self.named_expr(*value, hint)?,
                        None => {
                            self.emit(Op::Undefined);
                        }
                    }
                    if let Some(DecoratedField { record, element }) = decorated {
                        self.load(*record, u32::MAX);
                        self.emit(Op::InitializeElement(*element));
                    }
                    self.emit(match name {
                        FieldName::Private(_) => Op::DefinePrivate,
                        _ => Op::DefineIndex,
                    });
                    if let Some(DecoratedField { record, element }) = decorated {
                        self.load(*record, u32::MAX);
                        let element = u16::try_from(*element).map_err(|_| {
                            SyntaxError::new("Too many decorated elements in one class", self.unit.position)
                        })?;
                        self.emit(Op::RunInitializers(Initializers::Element(element)));
                    }
                    self.emit(Op::Pop);
                }
            }
        }
        Ok(())
    }
}
