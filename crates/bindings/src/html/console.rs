//! <https://console.spec.whatwg.org/>

use crate::webidl::Cx;
use crate::world::World;
use spook_js::{Flags, JsResult, Shape, Value, Vm};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Instant;

#[derive(Default)]
struct State {
    counts: RefCell<HashMap<String, u32>>,
    timers: RefCell<HashMap<String, Instant>>,
    indent: Cell<usize>,
}

pub fn install(vm: &mut Vm, world: &Rc<World>) {
    // Namespaces have an empty prototype of their own, which this one needs:
    // <https://console.spec.whatwg.org/#console-namespace>
    let prototype = vm.new_object();
    let console = vm.new_object_with_prototype(Some(prototype));
    let state = Rc::new(State::default());
    let mut add = |name: &'static str, run: fn(&mut Cx, &State) -> JsResult<Option<String>>| {
        let (world, state) = (world.clone(), state.clone());
        let level = match name {
            "error" | "assert" => "error",
            "warn" => "warn",
            "debug" => "debug",
            _ => "log",
        };
        let function = vm.new_function_from(name, 0, move |vm, call| {
            let mut cx = Cx::new(vm, &world);
            cx.call = Some(*call);
            if let Some(text) = run(&mut cx, &state)? {
                let indent = "  ".repeat(state.indent.get());
                cx.world.embedder.console(level, &format!("{indent}{text}"));
            }
            Ok(Value::Undefined)
        });
        let key = vm.key(name);
        vm.define_value(console, key, function.into(), Flags::ALL);
    };
    for name in ["log", "info", "debug", "warn", "error", "dir", "dirxml", "table"] {
        add(name, |cx, _| {
            let values = cx.args();
            Ok(Some(format(cx, &values)))
        });
    }
    add("trace", |cx, _| {
        let values = cx.args();
        let text = format(cx, &values);
        Ok(Some(format!("Trace: {text}\n{}", cx.vm.trace_stack())))
    });
    add("assert", |cx, _| {
        if cx.bool(0) {
            return Ok(None);
        }
        let values: Vec<Value> = cx.args().into_iter().skip(1).collect();
        Ok(Some(format!("Assertion failed: {}", format(cx, &values))))
    });
    add("clear", |_, _| Ok(None));
    add("count", |cx, state| {
        let label = cx.string_or(0, "default")?;
        let mut counts = state.counts.borrow_mut();
        let count = counts.entry(label.clone()).or_default();
        *count += 1;
        Ok(Some(format!("{label}: {count}")))
    });
    add("countReset", |cx, state| {
        let label = cx.string_or(0, "default")?;
        state.counts.borrow_mut().remove(&label);
        Ok(None)
    });
    for name in ["group", "groupCollapsed"] {
        add(name, |cx, state| {
            let values = cx.args();
            let text = format(cx, &values);
            // The label itself is not indented.
            cx.world.embedder.console("log", &format!("{}{text}", "  ".repeat(state.indent.get())));
            state.indent.set((state.indent.get() + 1).min(20));
            Ok(None)
        });
    }
    add("groupEnd", |_, state| {
        state.indent.set(state.indent.get().saturating_sub(1));
        Ok(None)
    });
    add("time", |cx, state| {
        let label = cx.string_or(0, "default")?;
        state.timers.borrow_mut().entry(label).or_insert_with(Instant::now);
        Ok(None)
    });
    add("timeLog", |cx, state| {
        let label = cx.string_or(0, "default")?;
        let started = state.timers.borrow().get(&label).copied();
        Ok(started.map(|t| format!("{label}: {:.3} ms", t.elapsed().as_secs_f64() * 1000.0)))
    });
    add("timeEnd", |cx, state| {
        let label = cx.string_or(0, "default")?;
        let started = state.timers.borrow_mut().remove(&label);
        Ok(started.map(|t| format!("{label}: {:.3} ms", t.elapsed().as_secs_f64() * 1000.0)))
    });
    let global = vm.global();
    let tag = vm.new_string("console");
    let key = vm.symbol_to_string_tag();
    vm.define_value(console, key, tag, Flags::CONFIGURABLE);
    let key = vm.key("console");
    vm.define_value(global, key, console.into(), Flags::HIDDEN);
}

/// <https://console.spec.whatwg.org/#formatter>
fn format(cx: &mut Cx, values: &[Value]) -> String {
    let mut rest = values.iter().copied();
    let mut out = String::new();
    if let Some(first @ Value::String(_)) = values.first().copied() {
        rest.next();
        let text = cx.text(first).unwrap_or_default();
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            let kind = chars.peek().copied().filter(|_| c == '%');
            match kind {
                Some('%') => {
                    chars.next();
                    out.push('%');
                }
                Some(kind @ ('s' | 'd' | 'i' | 'f' | 'o' | 'O' | 'c')) => {
                    let Some(value) = rest.next() else {
                        out.push('%');
                        continue;
                    };
                    chars.next();
                    match kind {
                        'c' => {}
                        'd' | 'i' => {
                            let number = value.as_number().map_or(f64::NAN, f64::trunc);
                            out.push_str(&cx.vm.describe(number.into()));
                        }
                        _ => out.push_str(&show(cx, value, 0)),
                    }
                }
                _ => out.push(c),
            }
        }
    }
    for value in rest {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&show(cx, value, 0));
    }
    out
}

/// A value for people to read. Runs no script.
fn show(cx: &mut Cx, value: Value, depth: usize) -> String {
    let Value::Object(object) = value else {
        return match value {
            Value::String(_) if depth == 0 => cx.text(value).unwrap_or_default(),
            _ => cx.vm.describe(value),
        };
    };
    if cx.vm.is_function(value) {
        return cx.vm.describe(value);
    }
    if let Some(platform) = cx.world.platform(cx.vm, value) {
        let name = cx.world.interface(platform.interface).name;
        return match platform.node {
            Some(node) => {
                let document = cx.world.document.borrow();
                match document.element(node) {
                    Some(element) => format!("<{}>", element.qualified_name()),
                    None => crate::dom::node::node_name(&document, node),
                }
            }
            None if name == "DOMException" => cx.vm.describe_exception(value),
            None => format!("[object {name}]"),
        };
    }
    let shape = cx.vm.shape(object);
    if matches!(shape, Shape::Error) {
        return cx.vm.describe_exception(value);
    }
    if depth > 2 {
        return if matches!(shape, Shape::Array(_)) { "[…]" } else { "{…}" }.to_owned();
    }
    const MOST: usize = 100;
    if let Shape::Array(length) = shape {
        let mut parts = Vec::new();
        for index in 0..length.min(MOST as u32) {
            let item = cx.vm.plain_property(object, spook_js::PropertyKey::Index(index));
            parts.push(item.map_or_else(|| "<empty>".to_owned(), |(value, _)| show(cx, value, depth + 1)));
        }
        if length as usize > MOST {
            parts.push("…".to_owned());
        }
        return format!("[{}]", parts.join(", "));
    }
    if !matches!(shape, Shape::Ordinary) {
        return cx.vm.describe(value);
    }
    let keys = cx.vm.own_keys(object).unwrap_or_default();
    let mut parts = Vec::new();
    for key in keys.iter().take(MOST) {
        if let Some((value, _)) = cx.vm.plain_property(object, *key) {
            let value = show(cx, value, depth + 1);
            parts.push(format!("{}: {value}", cx.vm.key_name(*key)));
        }
    }
    if parts.is_empty() { "{}".to_owned() } else { format!("{{ {} }}", parts.join(", ")) }
}
