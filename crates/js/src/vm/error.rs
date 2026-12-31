use super::Vm;
use crate::heap::{Flags, Kind, ObjectId};
use crate::string::{JsString, StringBuilder};
use crate::value::Value;

/// Why JavaScript code stopped without a result.
#[derive(Clone, Copy, Debug)]
pub enum Error {
    /// It threw this value.
    Exception(Value),
    /// The host interrupted it, or it ran out of memory. Scripts cannot catch this.
    Terminated,
}

pub type JsResult<T = Value> = Result<T, Error>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    Error,
    Type,
    Range,
    Syntax,
    Reference,
    Eval,
    Uri,
    Aggregate,
    Suppressed,
    // Only hosts show these to scripts, in `WebAssembly`.
    Compile,
    Link,
    Runtime,
    Suspend,
}

/// Stack frames listed in an error's `stack`.
const STACK_FRAMES: usize = 16;

/// A trace below its title.
pub(crate) fn with_title(title: &JsString, trace: &str) -> JsString {
    let mut out = StringBuilder::new();
    out.push(title);
    if !trace.is_empty() {
        out.push_str("\n");
        out.push_str(trace);
    }
    out.finish()
}

impl Vm {
    pub(crate) fn error_prototype(&self, kind: ErrorKind) -> ObjectId {
        let intrinsics = self.intrinsics();
        match kind {
            ErrorKind::Error => intrinsics.error_prototype,
            ErrorKind::Type => intrinsics.type_error_prototype,
            ErrorKind::Range => intrinsics.range_error_prototype,
            ErrorKind::Syntax => intrinsics.syntax_error_prototype,
            ErrorKind::Reference => intrinsics.reference_error_prototype,
            ErrorKind::Eval => intrinsics.eval_error_prototype,
            ErrorKind::Uri => intrinsics.uri_error_prototype,
            ErrorKind::Aggregate => intrinsics.aggregate_error_prototype,
            ErrorKind::Suppressed => intrinsics.suppressed_error_prototype,
            ErrorKind::Compile => intrinsics.compile_error_prototype,
            ErrorKind::Link => intrinsics.link_error_prototype,
            ErrorKind::Runtime => intrinsics.runtime_error_prototype,
            ErrorKind::Suspend => intrinsics.suspend_error_prototype,
        }
    }

    /// Makes an error object of the current realm.
    pub(crate) fn new_error(&mut self, kind: ErrorKind, message: &str) -> ObjectId {
        let prototype = self.error_prototype(kind);
        let trace = self.stack_trace().into();
        let error = self.heap.new_object(Some(prototype), Kind::Error(trace));
        let message = self.new_string(message);
        self.heap.put(error, self.names.message, message, Flags::HIDDEN);
        error
    }

    pub(crate) fn throw<T>(&mut self, kind: ErrorKind, message: &str) -> JsResult<T> {
        let error = self.new_error(kind, message);
        Err(Error::Exception(error.into()))
    }

    pub fn throw_type<T>(&mut self, message: &str) -> JsResult<T> {
        self.throw(ErrorKind::Type, message)
    }

    pub fn throw_range<T>(&mut self, message: &str) -> JsResult<T> {
        self.throw(ErrorKind::Range, message)
    }

    pub fn throw_eval<T>(&mut self, message: &str) -> JsResult<T> {
        self.throw(ErrorKind::Eval, message)
    }

    pub(crate) fn throw_reference<T>(&mut self, message: &str) -> JsResult<T> {
        self.throw(ErrorKind::Reference, message)
    }

    /// Records where this was called in a hidden `stack` property.
    pub(crate) fn add_stack(&mut self, error: ObjectId, title: &JsString) {
        let text = with_title(title, &self.stack_trace());
        let value = self.heap.new_string(text);
        self.heap.put(error, self.names.stack, value.into(), Flags::HIDDEN);
    }

    /// Whether what was just thrown is from code that nobody else may learn
    /// about. This is only said once.
    pub fn take_muted(&mut self) -> bool {
        std::mem::take(&mut self.was_muted)
    }

    /// The file, line and column that the last exception came from which left a
    /// function. This is only said once.
    pub fn take_thrown_at(&mut self) -> Option<(String, u32, u32)> {
        let (code, at) = self.thrown_at.take()?;
        let (line, column) = code.source.position(code.offset_at(at));
        Some((code.source.label().to_owned(), line, column))
    }

    /// Forgets where the last exception came from.
    pub fn forget_thrown(&mut self) {
        (self.was_muted, self.thrown_at) = (false, None);
    }

    /// The file, line and column of the script that runs, if any.
    pub fn position(&self) -> Option<(String, u32, u32)> {
        let frame = self.frames.last()?;
        let source = &frame.code.source;
        let (line, column) = source.position(frame.code.offset_at(frame.pc.saturating_sub(1)));
        Some((source.label().to_owned(), line, column))
    }

    /// A source location suitable for a script-visible error event.
    pub fn reportable_position(&self) -> Option<(String, u32, u32)> {
        if self.frames.last()?.code.source.is_muted() {
            return None;
        }
        self.position()
    }

    /// The running functions, innermost first, one per line.
    pub(crate) fn stack_trace(&self) -> String {
        let mut out = String::new();
        for frame in self.frames.iter().rev().take(STACK_FRAMES) {
            let code = &frame.code;
            let (line, column) = code.source.position(code.offset_at(frame.pc.saturating_sub(1)));
            let name = self.heap[code.name].text.to_string();
            let place = format!("{}:{line}:{column}", code.source.label());
            if !out.is_empty() {
                out.push('\n');
            }
            if name.is_empty() {
                out.push_str(&format!("    at {place}"));
            } else {
                out.push_str(&format!("    at {name} ({place})"));
            }
        }
        out
    }

    /// The trace captured at Error construction, independent of the writable
    /// `stack` property. Arbitrary rejection values have no such trace.
    pub fn error_trace(&self, value: Value) -> Option<&str> {
        let Value::Object(id) = value else { return None };
        let Kind::Error(trace) = &self.heap[id].kind else { return None };
        Some(trace.as_ref())
    }

    /// Describes a thrown value for a log, without running any script.
    pub fn describe_exception(&mut self, value: Value) -> String {
        let Value::Object(id) = value else { return self.describe(value) };
        let text = |vm: &mut Self, key| {
            let mut next = Some(id);
            while let Some(object) = next {
                if let Some(Value::String(s)) = vm.heap.own_value(object, key) {
                    return Some(vm.heap.string(s).to_string());
                }
                next = vm.heap.prototype(object);
            }
            None
        };
        let names = self.names;
        let known = match &self.heap[id].kind {
            Kind::Host(host) => host.data.as_ref().and_then(|data| {
                let (name, message) = data.error()?;
                Some((Some(name.to_owned()), Some(message.to_owned())))
            }),
            _ => None,
        };
        let (name, message) = known.unwrap_or_else(|| (text(self, names.name), text(self, names.message)));
        let stack = match &self.heap[id].kind {
            Kind::Error(trace) if self.heap.own_value(id, names.stack).is_none() => Some(trace.to_string()),
            // It starts with the name and message.
            _ => text(self, names.stack).map(|stack| match stack.find("    at ") {
                Some(start) => stack[start..].to_owned(),
                None => stack,
            }),
        };
        if message.is_none() && stack.is_none() {
            return self.describe(value);
        }
        let mut out = name.unwrap_or_else(|| "Error".to_owned());
        if let Some(message) = message.filter(|m| !m.is_empty()) {
            out.push_str(": ");
            out.push_str(&message);
        }
        if let Some(stack) = stack.filter(|s| !s.is_empty()) {
            out.push('\n');
            out.push_str(&stack);
        }
        out
    }

    /// A short form of any value for messages. Runs no script.
    pub fn describe(&mut self, value: Value) -> String {
        match value {
            Value::Undefined | Value::Empty => "undefined".to_owned(),
            Value::Null => "null".to_owned(),
            Value::Bool(b) => b.to_string(),
            Value::Number(n) => crate::numeric::number_to_string(n),
            Value::String(s) => {
                let s = self.heap.string(s);
                let short = s.slice(0, 80).to_string();
                if s.len() > 80 { format!("\"{short}...\"") } else { format!("\"{short}\"") }
            }
            Value::Symbol(atom) => format!("Symbol({})", self.heap[atom].text),
            Value::BigInt(id) => format!("{}n", self.heap[id]),
            Value::Object(id) if self.heap[id].is_callable() => {
                match self.heap.own_value(id, self.names.name) {
                    Some(Value::String(s)) if self.heap.string_len(s) > 0 => {
                        format!("function {}", self.heap.string(s))
                    }
                    _ => "function".to_owned(),
                }
            }
            Value::Object(id) => match self.heap[id].kind {
                Kind::Array { .. } => "[object Array]".to_owned(),
                _ => "#<Object>".to_owned(),
            },
        }
    }
}
