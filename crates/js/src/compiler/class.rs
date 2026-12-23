use super::*;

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
        self.enter_scope(class.scope)?;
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
        for member in &class.members {
            self.member(member)?;
        }
        if let Some(init) = class.instance_init {
            let init = self.function(init, None, false)?;
            self.emit(Op::Closure(init));
            self.emit(Op::SetInstanceInit);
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
            Member::Accessor { name, storage, is_static } => {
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
                FieldInit::PrivateMethod { name, kind, binding } => {
                    self.load(*name, u32::MAX);
                    self.load(*binding, u32::MAX);
                    self.emit(Op::DefinePrivateMethod(*kind));
                    self.emit(Op::Pop);
                }
                FieldInit::StaticBlock(block) => {
                    self.function_expression(*block, NameHint::None)?;
                    self.emit(Op::SetHome);
                    self.emit(Op::Swap);
                    self.emit(Op::Call(0));
                    self.emit(Op::Pop);
                }
                FieldInit::Field { name, value, at } => {
                    self.at(*at);
                    let hint = match name {
                        FieldName::Static(name) => {
                            self.push_key(*name);
                            NameHint::Static(*name)
                        }
                        FieldName::Private(name) => {
                            self.load(*name, u32::MAX);
                            NameHint::Static(*name)
                        }
                        FieldName::Computed(binding) => {
                            self.load(*binding, u32::MAX);
                            NameHint::Key
                        }
                    };
                    match value {
                        Some(value) => self.named_expr(*value, hint)?,
                        None => {
                            self.emit(Op::Undefined);
                        }
                    }
                    self.emit(match name {
                        FieldName::Private(_) => Op::DefinePrivate,
                        _ => Op::DefineIndex,
                    });
                    self.emit(Op::Pop);
                }
            }
        }
        Ok(())
    }
}
