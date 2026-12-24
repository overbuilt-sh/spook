use super::*;
use spook_webgl::{Program, Shader, Stage};

struct Owner {
    context: Value,
    count: Rc<Cell<usize>>,
}
impl Owner {
    fn new(cx: &mut Cx) -> JsResult<Option<Self>> {
        let gl = cx.state::<Gl>()?;
        let count = gl.objects.clone();
        if count.get() >= 64 {
            gl.gl.borrow_mut().record(Error::OutOfMemory);
            return Ok(None);
        }
        count.set(count.get() + 1);
        Ok(Some(Self { context: cx.this, count }))
    }
}
impl Drop for Owner {
    fn drop(&mut self) {
        self.count.set(self.count.get() - 1);
    }
}
struct Source {
    deleted: Cell<bool>,
    owner: Owner,
    stage: Stage,
    source: RefCell<String>,
    compiled: RefCell<Option<Shader>>,
    log: RefCell<String>,
}
impl State for Source {
    fn trace(&self, t: &mut Tracer) {
        t.value(self.owner.context);
    }
}
pub(super) struct Pipeline {
    deleted: Cell<bool>,
    owner: Owner,
    attached: Cell<[Value; 2]>,
    pub linked: RefCell<Option<Program>>,
    log: RefCell<String>,
    generation: Cell<u64>,
}
impl State for Pipeline {
    fn trace(&self, t: &mut Tracer) {
        t.value(self.owner.context);
        for shader in self.attached.get() {
            t.value(shader);
        }
    }
}
struct Location {
    program: Value,
    generation: u64,
    name: String,
}
impl State for Location {
    fn trace(&self, t: &mut Tracer) {
        t.value(self.program);
    }
}

fn source_at(cx: &mut Cx, i: usize) -> JsResult<Rc<Source>> {
    let Some(s) = cx.state_of::<Source>(cx.arg(i)) else {
        return cx.type_error("Expected WebGLShader");
    };
    Ok(s)
}
fn pipeline(cx: &mut Cx) -> JsResult<Rc<Pipeline>> {
    let Some(p) = cx.state_of::<Pipeline>(cx.arg(0)) else {
        return cx.type_error("Expected WebGLProgram");
    };
    Ok(p)
}
fn invalid(cx: &mut Cx) -> JsResult {
    cx.state::<Gl>()?.gl.borrow_mut().record(Error::InvalidOperation);
    Ok(Value::Null)
}
pub(super) fn shader(cx: &mut Cx) -> JsResult {
    let stage = match cx.ulong(0)? {
        35633 => Stage::Vertex,
        35632 => Stage::Fragment,
        _ => {
            cx.state::<Gl>()?.gl.borrow_mut().record(Error::InvalidEnum);
            return Ok(Value::Null);
        }
    };
    let Some(owner) = Owner::new(cx)? else {
        return Ok(Value::Null);
    };
    cx.create(
        "WebGLShader",
        Source {
            deleted: Cell::new(false),
            owner,
            stage,
            source: Default::default(),
            compiled: Default::default(),
            log: Default::default(),
        },
    )
}
pub(super) fn source(cx: &mut Cx) -> JsResult {
    let s = source_at(cx, 0)?;
    let text = cx.string(1)?;
    if s.owner.context != cx.this {
        return invalid(cx);
    }
    if text.len() > 256 * 1024 {
        return cx.state::<Gl>()?.error(Error::OutOfMemory);
    }
    *s.source.borrow_mut() = text;
    Ok(Value::Undefined)
}
pub(super) fn compile(cx: &mut Cx) -> JsResult {
    let s = source_at(cx, 0)?;
    if s.owner.context != cx.this {
        return invalid(cx);
    }
    match Shader::compile(s.stage, &s.source.borrow()) {
        Ok(shader) => {
            s.log.borrow_mut().clear();
            *s.compiled.borrow_mut() = Some(shader);
        }
        Err(log) => {
            *s.log.borrow_mut() = log;
            *s.compiled.borrow_mut() = None;
        }
    }
    Ok(Value::Undefined)
}
pub(super) fn shader_parameter(cx: &mut Cx) -> JsResult {
    let s = source_at(cx, 0)?;
    let key = cx.ulong(1)?;
    if s.owner.context != cx.this {
        return invalid(cx);
    }
    Ok(match key {
        35713 => s.compiled.borrow().is_some().into(),
        35712 => s.deleted.get().into(),
        35663 => (if s.stage == Stage::Vertex { 35633u32 } else { 35632 }).into(),
        _ => {
            cx.state::<Gl>()?.gl.borrow_mut().record(Error::InvalidEnum);
            Value::Null
        }
    })
}
pub(super) fn shader_log(cx: &mut Cx) -> JsResult {
    let s = source_at(cx, 0)?;
    if s.owner.context != cx.this {
        return invalid(cx);
    }
    cx.new_string(&s.log.borrow())
}
pub(super) fn program(cx: &mut Cx) -> JsResult {
    let Some(owner) = Owner::new(cx)? else {
        return Ok(Value::Null);
    };
    cx.create(
        "WebGLProgram",
        Pipeline {
            deleted: Cell::new(false),
            owner,
            attached: Cell::new([Value::Null; 2]),
            linked: Default::default(),
            log: Default::default(),
            generation: Cell::new(0),
        },
    )
}
pub(super) fn attach(cx: &mut Cx) -> JsResult {
    let p = pipeline(cx)?;
    let s = source_at(cx, 1)?;
    let mut attached = p.attached.get();
    let i = usize::from(s.stage == Stage::Fragment);
    if p.owner.context != cx.this || s.owner.context != cx.this || attached[i] != Value::Null {
        return invalid(cx);
    }
    attached[i] = cx.arg(1);
    p.attached.set(attached);
    Ok(Value::Undefined)
}
pub(super) fn detach(cx: &mut Cx) -> JsResult {
    let p = pipeline(cx)?;
    let s = source_at(cx, 1)?;
    let mut slots = p.attached.get();
    let i = usize::from(s.stage == Stage::Fragment);
    if p.owner.context != cx.this || slots[i] != cx.arg(1) {
        return invalid(cx);
    }
    slots[i] = Value::Null;
    p.attached.set(slots);
    Ok(Value::Undefined)
}
pub(super) fn attached(cx: &mut Cx) -> JsResult {
    let p = pipeline(cx)?;
    if p.owner.context != cx.this {
        return invalid(cx);
    }
    let shaders = p.attached.get().into_iter().filter(|v| !v.is_nullish()).collect();
    Ok(cx.vm.new_array(shaders).into())
}
fn release(p: &Pipeline) {
    p.linked.borrow_mut().take();
    p.attached.set([Value::Null; 2]);
}
pub(super) fn delete(cx: &mut Cx, program: bool) -> JsResult {
    if cx.arg(0).is_nullish() {
        return Ok(Value::Undefined);
    }
    if program {
        let p = pipeline(cx)?;
        if p.owner.context != cx.this {
            return invalid(cx);
        }
        p.deleted.set(true);
        if cx.state::<Gl>()?.current.get() != cx.arg(0) {
            release(&p);
        }
    } else {
        let s = source_at(cx, 0)?;
        if s.owner.context != cx.this {
            return invalid(cx);
        }
        s.deleted.set(true);
    }
    Ok(Value::Undefined)
}
pub(super) fn link(cx: &mut Cx) -> JsResult {
    let p = pipeline(cx)?;
    if p.owner.context != cx.this {
        return invalid(cx);
    }
    let [v, f] =
        p.attached.get().map(|value| cx.state_of::<Source>(value).and_then(|s| s.compiled.borrow().clone()));
    let linked = match (v, f) {
        (Some(v), Some(f)) => Program::from_shaders(v, f),
        _ => Err("Both shaders must compile before linking".into()),
    };
    p.generation.set(p.generation.get().saturating_add(1));
    match linked {
        Ok(program) => {
            p.log.borrow_mut().clear();
            *p.linked.borrow_mut() = Some(program);
        }
        Err(log) => {
            *p.log.borrow_mut() = log;
            *p.linked.borrow_mut() = None;
        }
    }
    Ok(Value::Undefined)
}
pub(super) fn program_parameter(cx: &mut Cx) -> JsResult {
    let p = pipeline(cx)?;
    let key = cx.ulong(1)?;
    if p.owner.context != cx.this {
        return invalid(cx);
    }
    match key {
        35714 => Ok(p.linked.borrow().is_some().into()),
        35712 => Ok(p.deleted.get().into()),
        35717 => Ok((p.attached.get().into_iter().filter(|v| !v.is_nullish()).count() as u32).into()),
        _ => {
            cx.state::<Gl>()?.gl.borrow_mut().record(Error::InvalidEnum);
            Ok(Value::Null)
        }
    }
}
pub(super) fn program_log(cx: &mut Cx) -> JsResult {
    let p = pipeline(cx)?;
    if p.owner.context != cx.this {
        return invalid(cx);
    }
    cx.new_string(&p.log.borrow())
}
pub(super) fn use_program(cx: &mut Cx) -> JsResult {
    let gl = cx.state::<Gl>()?;
    let previous = gl.current.get();
    if cx.arg(0).is_nullish() {
        gl.current.set(Value::Null);
    } else {
        let p = pipeline(cx)?;
        if p.owner.context != cx.this || p.linked.borrow().is_none() {
            return invalid(cx);
        }
        gl.current.set(cx.arg(0));
    }
    if previous != gl.current.get()
        && let Some(p) = cx.state_of::<Pipeline>(previous)
        && p.deleted.get()
    {
        release(&p);
    }
    Ok(Value::Undefined)
}
pub(super) fn attribute(cx: &mut Cx) -> JsResult {
    let p = pipeline(cx)?;
    let name = cx.string(1)?;
    if p.owner.context != cx.this || p.linked.borrow().is_none() {
        invalid(cx)?;
        return Ok((-1i32).into());
    }
    let loc = p.linked.borrow().as_ref().and_then(|p| p.attribute_location(&name));
    Ok(loc.map_or(-1, |n| n as i32).into())
}
pub(super) fn uniform(cx: &mut Cx) -> JsResult {
    let p = pipeline(cx)?;
    let name = cx.string(1)?;
    if p.owner.context != cx.this || p.linked.borrow().is_none() {
        return invalid(cx);
    }
    if !p.linked.borrow().as_ref().is_some_and(|p| p.has_uniform(&name)) {
        return Ok(Value::Null);
    }
    cx.create("WebGLUniformLocation", Location { program: cx.arg(0), generation: p.generation.get(), name })
}
pub(super) fn set(cx: &mut Cx, n: usize, integer: bool) -> JsResult {
    let mut values = [0.; 4];
    for (i, v) in values[..n].iter_mut().enumerate() {
        *v = if integer { cx.long(i + 1)? as f32 } else { cx.double(i + 1)? as f32 };
    }
    write(cx, &values[..n])
}
fn write(cx: &mut Cx, values: &[f32]) -> JsResult {
    if cx.arg(0).is_nullish() {
        return Ok(Value::Undefined);
    }
    let gl = cx.state::<Gl>()?;
    let Some(loc) = cx.state_of::<Location>(cx.arg(0)) else {
        return cx.type_error("Expected WebGLUniformLocation");
    };
    let Some(p) = cx.state_of::<Pipeline>(gl.current.get()) else {
        return invalid(cx);
    };
    if loc.program != gl.current.get() || p.generation.get() != loc.generation {
        return invalid(cx);
    }
    let mut linked = p.linked.borrow_mut();
    let Some(program) = linked.as_mut() else {
        return invalid(cx);
    };
    if let Err(e) = program.set_uniform(&loc.name, values) {
        return gl.error(e);
    }
    Ok(Value::Undefined)
}
pub(super) fn floats(cx: &mut Cx, index: usize, count: usize) -> JsResult<Option<Vec<f32>>> {
    let value = cx.arg(index);
    let Some(object) = value.as_object() else {
        return cx.type_error("Expected a float sequence");
    };
    if let Some((memory, start, len)) = cx.vm.buffer_source_range(value) {
        if !matches!(cx.vm.shape(object), spook_js::Shape::View("Float32Array", ..)) {
            return cx.type_error("Expected Float32Array");
        }
        if len < count * 4 || !len.is_multiple_of(count * 4) {
            return Ok(None);
        }
        let bytes = memory.borrow();
        let Some(src) = bytes.get(start..).and_then(|s| s.get(..count * 4)) else {
            return Ok(None);
        };
        return Ok(Some(src.as_chunks::<4>().0.iter().map(|b| f32::from_ne_bytes(*b)).collect()));
    }
    let Some(length) = cx.member(Some(object), "length")? else {
        return cx.type_error("Expected a float sequence");
    };
    let n = cx.vm.to_uint32(length)? as usize;
    if n < count || !n.is_multiple_of(count) {
        return Ok(None);
    }
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let x = cx.vm.get(object, spook_js::PropertyKey::Index(i as u32))?;
        out.push(cx.vm.to_number(x)? as f32);
    }
    Ok(Some(out))
}
pub(super) fn vector(cx: &mut Cx, n: usize, matrix: bool) -> JsResult {
    let gl = cx.state::<Gl>()?;
    let values = floats(cx, if matrix { 2 } else { 1 }, n)?;
    if cx.arg(0).is_nullish() {
        return Ok(Value::Undefined);
    }
    if matrix && cx.bool(1) {
        return gl.error(Error::InvalidValue);
    }
    let Some(values) = values else {
        return gl.error(Error::InvalidValue);
    };
    write(cx, &values)
}
