use super::*;

#[derive(Default)]
pub(super) struct Return {
    value: Option<Value>,
    pub done: Reg,
}

#[derive(Clone)]
pub(super) struct Function<'a> {
    name: &'a str,
    params: Vec<(&'a str, Type)>,
    output: Type,
    start: usize,
    precision: [u8; 2],
}

impl<'a> Compiler<'a> {
    pub(super) fn function(&mut self) -> Result<()> {
        let output = Type::parse(self.take()?).unwrap();
        let name = self.name()?;
        self.expect("(")?;
        let mut params = vec![];
        self.eat("void");
        if !self.eat(")") {
            loop {
                self.eat("in");
                self.qualifier();
                let Some(ty) = Type::parse(self.take()?) else {
                    return self.fail("expected parameter type");
                };
                let arg = self.name()?;
                if params.len() >= 16 || params.iter().any(|&(n, _)| n == arg) {
                    return self.fail("invalid parameter list");
                }
                params.push((arg, ty));
                if self.eat(")") {
                    break;
                }
                self.expect(",")?;
            }
        }
        if self.functions.len() >= 128
            || self
                .functions
                .iter()
                .any(|f| f.name == name && f.params.iter().map(|p| p.1).eq(params.iter().map(|p| p.1)))
        {
            return self.fail("duplicate function or function limit");
        }
        let function = Function { name, params, output, start: self.pos, precision: self.precision };
        // Check even uncalled functions. Discard speculative instructions and writes.
        let code = self.code.len();
        let globals = self.scopes[0].clone();
        let discard = self.discard;
        let args: Vec<_> = function.params.iter().map(|p| Value::scalar(p.1, 0)).collect();
        self.inline(&function, &args)?;
        self.scopes[0] = globals;
        self.discard = discard;
        self.code.truncate(code);
        self.functions.push(function);
        Ok(())
    }
    pub(super) fn invoke(&mut self, name: &str, args: &[Value]) -> Result<Value> {
        let Some(f) = self
            .functions
            .iter()
            .find(|f| f.name == name && f.params.iter().map(|p| p.1).eq(args.iter().map(|a| a.ty)))
            .cloned()
        else {
            return self.call(name, args);
        };
        let pos = self.pos;
        let v = self.inline(&f, args)?;
        self.pos = pos;
        Ok(v)
    }
    fn inline(&mut self, f: &Function<'a>, args: &[Value]) -> Result<Value> {
        self.enter()?;
        let caller = self.scopes.split_off(1);
        let loops = std::mem::take(&mut self.loops);
        let precision = std::mem::replace(&mut self.precision, f.precision);
        let result = std::mem::replace(
            &mut self.result,
            Return { value: Some(Value::scalar(f.output, 0)), ..Default::default() },
        );
        self.scopes.push(
            f.params
                .iter()
                .zip(args)
                .map(|(&(name, _), &value)| {
                    (name.to_owned(), Var { value, storage: Storage::Local, precision: 3 })
                })
                .collect(),
        );
        self.pos = f.start;
        self.block()?;
        if self.result.done == 0 {
            return self.fail("missing return");
        }
        let value = self.result.value.unwrap();
        self.result = result;
        self.precision = precision;
        self.loops = loops;
        self.scopes.pop();
        self.scopes.extend(caller);
        self.depth -= 1;
        Ok(value)
    }
    pub(super) fn return_value(&mut self) -> Result<()> {
        self.expect("return")?;
        if let Some(mut v) = self.result.value {
            let expr = self.expr(0)?;
            if expr.ty != v.ty {
                return self.fail("wrong return type");
            }
            for i in 0..v.ty.len() {
                v.r[i] = self.emit(Op::Select(self.active, expr.r[i], v.r[i]))?;
            }
            self.result.value = Some(v);
        }
        self.expect(";")?;
        self.result.done = self.emit(Op::Binary(Binary::Or, self.result.done, self.active))?;
        Ok(())
    }
}
