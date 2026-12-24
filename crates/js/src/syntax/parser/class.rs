use super::function::Header;
use super::*;

impl Parser<'_> {
    /// Parses a class. Only a declaration's name may come from the outer code.
    pub(super) fn class(&mut self, is_declaration: bool) -> Result<ClassId> {
        self.check_depth()?;
        let anonymous_allowed = std::mem::take(&mut self.anonymous_class_allowed);
        let (early_start, mut decorators) = self.early_decorators.take().unwrap_or_default();
        let mut start = early_start.unwrap_or(self.token.start);
        let before = self.counts();
        let from = AgainFrom::Class {
            at: self.token.start,
            is_async: self.state.is_async,
            is_generator: self.state.is_generator,
            has_decorators: !decorators.is_empty(),
        };
        if self.at(T::At) {
            if !decorators.is_empty() {
                return self.error(start, "Decorators cannot be both before and after 'export'");
            }
            decorators = self.decorators()?;
        }
        if !self.at_word(Name::CLASS) {
            return self.unexpected();
        }
        start = start.min(self.advance()?.start);
        let outer_strict = std::mem::replace(&mut self.state.strict, true);
        let mut name = None;
        if matches!(self.token.kind, T::Word(n) if n != Name::EXTENDS || self.token.escaped) {
            name = Some(self.binding_identifier()?);
        } else if is_declaration && !anonymous_allowed {
            return self.unexpected();
        }
        let scope = self.push_scope(ScopeKind::Class);
        if let Some(name) = name {
            self.ast[scope].declare(name, BindingKind::Const, u32::MAX);
        }
        let heritage = if self.eat_word(Name::EXTENDS)? { Some(self.left_hand_side()?) } else { None };
        if let Some((at, message)) = self.cover_error.take() {
            return self.error(at, message);
        }

        self.classes.push(ClassState::default());
        self.expect(T::LBrace)?;
        let mut body = ClassBody::default();
        if !decorators.is_empty() {
            self.class_record(scope, &mut body);
        }
        while !self.at(T::RBrace) {
            if !self.eat(T::Semicolon)? {
                self.class_member(scope, heritage.is_some(), &mut body)?;
            }
        }
        self.advance()?;
        let end = self.previous_end;

        let blocks = self.classes.last_mut().map(|class| std::mem::take(&mut class.static_blocks));
        let private_names = self.finish_private_names(scope)?;
        let constructor = match body.constructor {
            Some(id) => id,
            None => self.default_constructor(start, heritage.is_some()),
        };
        self.ast[constructor].name = name;
        (self.ast[constructor].start, self.ast[constructor].end) = (start, end);
        let mut instance_fields = body.instance_fields;
        // Instances have their private methods before any field initializer runs.
        let mut first = body.private_methods;
        if let Some(record) = body.record {
            for method in &mut first {
                if let FieldInit::PrivateMethod { is_ready, .. } = method {
                    *is_ready = true;
                }
            }
            if body.decorates_instances {
                first.push(FieldInit::Added { record });
            }
        }
        if !first.is_empty() {
            let (id, fields, ()) = self.in_class_init(instance_fields, start, |_| Ok(()))?;
            instance_fields = Some((id, first.into_iter().chain(fields).collect()));
        }
        let instance_init = self.class_init(instance_fields);
        let static_init = self.class_init(body.static_fields);
        for id in blocks.into_iter().flatten().chain(instance_init).chain(static_init) {
            self.can_parse_again(id, from, before);
        }
        self.scopes.pop();
        self.state.strict = outer_strict;
        self.ast.classes.push(Class {
            name,
            scope,
            decorators,
            record: body.record,
            heritage,
            constructor,
            members: body.members,
            instance_init,
            static_init,
            private_names,
            start,
            end,
        });
        Ok(ClassId(self.ast.classes.len() as u32 - 1))
    }

    fn default_constructor(&mut self, start: u32, derived: bool) -> FunctionId {
        let kind = if derived { FunctionKind::DerivedConstructor } else { FunctionKind::Constructor };
        let saved = self.enter_function(&Header::new(kind, start));
        self.ast[self.state.id].body = Body::DefaultConstructor;
        self.leave_function(saved)
    }

    fn class_init(&mut self, fields: Option<(FunctionId, Vec<FieldInit>)>) -> Option<FunctionId> {
        let (id, fields) = fields?;
        self.ast[id].body = Body::Fields(fields);
        Some(id)
    }

    /// Declares the class's private names and checks the uses in its body.
    fn finish_private_names(&mut self, scope: ScopeId) -> Result<Vec<Name>> {
        let class = self.classes.pop().unwrap_or_default();
        let mut names: Vec<Name> = Vec::new();
        for (name, ..) in &class.declared {
            if !names.contains(name) {
                names.push(*name);
                self.ast[scope].declare(*name, BindingKind::PrivateName, 0);
            }
        }
        for (name, at) in class.used {
            if !names.contains(&name) {
                self.use_private_name(name, at)?;
            }
        }
        Ok(names)
    }

    /// Records a use, to be checked when the innermost class ends.
    pub(super) fn use_private_name(&mut self, name: Name, at: u32) -> Result<()> {
        if let Some(class) = self.classes.last_mut() {
            class.used.push((name, at));
            return Ok(());
        }
        if self.again.is_some() || self.options.private_names.contains(self.lexer.names.get(name)) {
            return Ok(());
        }
        let name = self.lexer.names.get(name);
        self.error(at, format!("Private field '{name}' must be declared in an enclosing class"))
    }

    fn declare_private_name(
        &mut self,
        name: Name,
        kind: Option<MethodKind>,
        is_static: bool,
        at: u32,
    ) -> Result<()> {
        if name == Name::PRIVATE_CONSTRUCTOR {
            return self.error(at, "Classes may not have a private field named '#constructor'");
        }
        let Some(class) = self.classes.last_mut() else { return Ok(()) };
        let is_pair = |other: &(Name, Option<MethodKind>, bool)| {
            matches!(
                (other.1, kind),
                (Some(MethodKind::Get), Some(MethodKind::Set))
                    | (Some(MethodKind::Set), Some(MethodKind::Get))
            ) && other.2 == is_static
        };
        let mut existing = class.declared.iter().filter(|d| d.0 == name);
        let conflict = match (existing.next(), existing.next()) {
            (None, _) => false,
            (Some(only), None) => !is_pair(only),
            _ => true,
        };
        class.declared.push((name, kind, is_static));
        if conflict { self.already_declared(name, at) } else { Ok(()) }
    }

    /// The binding of the record that a class with decorators needs.
    fn class_record(&mut self, scope: ScopeId, body: &mut ClassBody) -> Name {
        *body.record.get_or_insert_with(|| {
            let record = self.synthetic_name("decorations");
            self.ast[scope].declare(record, BindingKind::Internal, 0);
            record
        })
    }

    fn class_member(&mut self, scope: ScopeId, derived: bool, body: &mut ClassBody) -> Result<()> {
        let decorators = self.decorators()?;
        let start = self.token.start;
        let mut is_static = false;
        if self.at_word(Name::STATIC) {
            let next = self.peek()?;
            if next.kind == T::LBrace && decorators.is_empty() {
                self.advance()?;
                return self.static_block(start, body);
            }
            if !matches!(next.kind, T::LParen | T::Eq | T::Semicolon | T::RBrace) {
                self.advance()?;
                is_static = true;
            }
        }
        let is_accessor = matches!(self.token.kind, T::Word(n) if self.lexer.names.get(n).is("accessor"))
            && !self.token.escaped
            && {
                let next = self.peek()?;
                !next.newline_before
                    && matches!(
                        next.kind,
                        T::Word(_)
                            | T::String(_)
                            | T::Number(_)
                            | T::BigInt(_)
                            | T::PrivateName(_)
                            | T::LBracket
                    )
            };
        if is_accessor {
            self.advance()?;
        }
        let at = self.token.start;
        let mut head = self.method_head()?;
        head.start = if is_static || is_accessor { at } else { start };
        let is_method = head.is_special() || self.at(T::LParen);
        if let PropertyName::Private(name) = head.name {
            self.declare_private_name(name, is_method.then_some(head.kind), is_static, at)?;
        }
        let is_constructor = !is_static && head.name == PropertyName::Static(Name::CONSTRUCTOR);
        if is_constructor && !decorators.is_empty() {
            return self.error(at, "Constructors cannot have decorators");
        }
        let record = if decorators.is_empty() { None } else { Some(self.class_record(scope, body)) };
        if record.is_some() {
            body.members.push(Member::Decorators(decorators));
        }
        if is_method && !is_accessor {
            if is_constructor {
                if head.is_special() {
                    return self.error(at, "Class constructor may not be an accessor, generator or async");
                }
                if body.constructor.is_some() {
                    return self.error(at, "A class may only have one constructor");
                }
                let kind = if derived { FunctionKind::DerivedConstructor } else { FunctionKind::Constructor };
                body.constructor = Some(self.method_rest(&head, kind)?);
                return Ok(());
            }
            if is_static && head.name == PropertyName::Static(Name::PROTOTYPE) {
                return self.error(at, "Classes may not have a static property named 'prototype'");
            }
            let function = self.method_rest(&head, FunctionKind::Method)?;
            body.elements += 1;
            body.decorates_instances |= record.is_some() && !is_static;
            if let (PropertyName::Private(name), false) = (head.name, is_static) {
                let binding = self.synthetic_name("method");
                self.ast[scope].declare(binding, BindingKind::Internal, 0);
                body.members.push(Member::PrivateMethod { name, function, kind: head.kind, binding });
                body.private_methods.push(FieldInit::PrivateMethod {
                    name,
                    kind: head.kind,
                    binding,
                    is_ready: false,
                });
            } else {
                body.members.push(Member::Method { name: head.name, function, kind: head.kind, is_static });
            }
            return Ok(());
        }

        // A field.
        let forbidden = head.name == PropertyName::Static(Name::CONSTRUCTOR)
            || (is_static && head.name == PropertyName::Static(Name::PROTOTYPE));
        if forbidden || head.is_special() {
            return self.error(at, "Invalid class field name");
        }
        let name = if is_accessor {
            let storage = self.synthetic_name("accessor");
            self.ast[scope].declare(storage, BindingKind::PrivateName, 0);
            let binding = match head.name {
                PropertyName::Private(name) if !is_static => {
                    let binding = self.synthetic_name("accessor");
                    self.ast[scope].declare(binding, BindingKind::Internal, 0);
                    let kind = MethodKind::Method;
                    body.private_methods.push(FieldInit::PrivateMethod {
                        name,
                        kind,
                        binding,
                        is_ready: true,
                    });
                    Some(binding)
                }
                _ => None,
            };
            body.members.push(Member::Accessor { name: head.name, storage, is_static, binding });
            FieldName::Private(storage)
        } else {
            match head.name {
                PropertyName::Static(name) => FieldName::Static(name),
                PropertyName::Private(name) => FieldName::Private(name),
                PropertyName::Computed(key) => {
                    let binding = self.synthetic_name("key");
                    self.ast[scope].declare(binding, BindingKind::Internal, 0);
                    body.members.push(Member::FieldKey { key, binding });
                    FieldName::Computed(binding)
                }
            }
        };
        if record.is_some() && !is_accessor {
            body.members.push(Member::DecoratedField { name, is_static });
        }
        let decorated = record.map(|record| DecoratedField { record, element: body.elements });
        if record.is_some() || is_accessor {
            body.elements += 1;
        }
        let fields = if is_static { &mut body.static_fields } else { &mut body.instance_fields };
        let taken = fields.take();
        let (id, mut list, value) = self.in_class_init(taken, start, |p| p.initializer())?;
        list.push(FieldInit::Field { name, value, at, decorated });
        let fields = if is_static { &mut body.static_fields } else { &mut body.instance_fields };
        *fields = Some((id, list));
        self.semicolon()
    }

    /// Parses inside the function that initializes fields, creating it if needed.
    fn in_class_init<R>(
        &mut self,
        fields: Option<(FunctionId, Vec<FieldInit>)>,
        start: u32,
        parse: impl FnOnce(&mut Self) -> Result<R>,
    ) -> Result<(FunctionId, Vec<FieldInit>, R)> {
        let saved = self.enter_function(&Header::new(FunctionKind::ClassInit, start));
        let new_id = self.state.id;
        let id = fields.as_ref().map_or(new_id, |(id, _)| *id);
        self.state.id = id;
        let result = parse(self)?;
        self.state.id = new_id;
        self.leave_function(saved);
        Ok((id, fields.map(|(_, list)| list).unwrap_or_default(), result))
    }

    fn static_block(&mut self, start: u32, body: &mut ClassBody) -> Result<()> {
        let saved = self.enter_function(&Header::new(FunctionKind::ClassInit, start));
        self.state.static_block = true;
        let block = self.state.id;
        self.expect(T::LBrace)?;
        let statements = self.function_statements(T::RBrace, true)?;
        self.expect(T::RBrace)?;
        self.ast[block].body = Body::Statements(statements);
        if let Some(class) = self.classes.last_mut() {
            class.static_blocks.push(block);
        }
        self.leave_function(saved);
        let taken = body.static_fields.take();
        let (id, mut list, ()) = self.in_class_init(taken, start, |_| Ok(()))?;
        list.push(FieldInit::StaticBlock(block));
        body.static_fields = Some((id, list));
        Ok(())
    }
}

#[derive(Default)]
struct ClassBody {
    constructor: Option<FunctionId>,
    members: Vec<Member>,
    private_methods: Vec<FieldInit>,
    instance_fields: Option<(FunctionId, Vec<FieldInit>)>,
    static_fields: Option<(FunctionId, Vec<FieldInit>)>,
    record: Option<Name>,
    /// How many elements the record would have by now.
    elements: u32,
    /// Whether anything but a field of instances has decorators.
    decorates_instances: bool,
}
