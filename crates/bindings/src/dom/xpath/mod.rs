//! XPath: <https://dom.spec.whatwg.org/#xpath>
//!
//! Known gaps: the namespace axis finds nothing, as in other browsers.

mod parse;
mod run;

use super::attr;
use crate::webidl::Member::{Const, Get, Method};
use crate::webidl::{Cx, Interface, State, interface};
use crate::world::World;
use parse::Expr;
use run::{Found, Item, Run};
use spook_dom::{NodeData, NodeId};
use spook_js::{JsResult, Tracer, Value};
use std::cell::Cell;
use std::rc::Rc;

/// An expression and what its prefixes stand for.
struct Expression {
    expr: Expr,
    namespaces: Vec<String>,
}

impl State for Expression {}

const NUMBER: u32 = 1;
const STRING: u32 = 2;
const BOOLEAN: u32 = 3;
const UNORDERED_ITERATOR: u32 = 4;
const ORDERED_ITERATOR: u32 = 5;
const UNORDERED_SNAPSHOT: u32 = 6;
const ORDERED_SNAPSHOT: u32 = 7;
const ANY_NODE: u32 = 8;
const FIRST_NODE: u32 = 9;

struct Outcome {
    world: Rc<World>,
    /// One of the types above.
    kind: u32,
    number: f64,
    text: String,
    truth: bool,
    nodes: Vec<NodeId>,
    next: Cell<usize>,
    /// How often the page had changed.
    changes: u64,
}

impl State for Outcome {
    fn trace(&self, tracer: &mut Tracer) {
        self.nodes.iter().for_each(|node| self.world.trace_tree(*node, tracer));
    }
}

impl Outcome {
    fn is_iterator(&self) -> bool {
        matches!(self.kind, UNORDERED_ITERATOR | ORDERED_ITERATOR)
    }

    fn is_outdated(&self) -> bool {
        self.is_iterator() && self.world.tree_changes.get() != self.changes
    }
}

/// The result, if it has one of some types.
fn outcome(cx: &mut Cx, kinds: &[u32]) -> JsResult<Rc<Outcome>> {
    let outcome = cx.state::<Outcome>()?;
    if kinds.contains(&outcome.kind) { Ok(outcome) } else { cx.type_error("The result has another type") }
}

pub const XPATH_RESULT: Interface = interface("XPathResult").members(&[
    Const("ANY_TYPE", 0.0),
    Const("NUMBER_TYPE", 1.0),
    Const("STRING_TYPE", 2.0),
    Const("BOOLEAN_TYPE", 3.0),
    Const("UNORDERED_NODE_ITERATOR_TYPE", 4.0),
    Const("ORDERED_NODE_ITERATOR_TYPE", 5.0),
    Const("UNORDERED_NODE_SNAPSHOT_TYPE", 6.0),
    Const("ORDERED_NODE_SNAPSHOT_TYPE", 7.0),
    Const("ANY_UNORDERED_NODE_TYPE", 8.0),
    Const("FIRST_ORDERED_NODE_TYPE", 9.0),
    Get("resultType", |cx| Ok(f64::from(cx.state::<Outcome>()?.kind).into())),
    Get("numberValue", |cx| Ok(outcome(cx, &[NUMBER])?.number.into())),
    Get("stringValue", |cx| {
        let outcome = outcome(cx, &[STRING])?;
        cx.new_string(&outcome.text)
    }),
    Get("booleanValue", |cx| Ok(outcome(cx, &[BOOLEAN])?.truth.into())),
    Get("singleNodeValue", |cx| {
        let node = outcome(cx, &[ANY_NODE, FIRST_NODE])?.nodes.first().copied();
        cx.wrap_opt(node)
    }),
    Get("invalidIteratorState", |cx| Ok(cx.state::<Outcome>()?.is_outdated().into())),
    Get("snapshotLength", |cx| {
        Ok((outcome(cx, &[UNORDERED_SNAPSHOT, ORDERED_SNAPSHOT])?.nodes.len() as f64).into())
    }),
    Method("iterateNext", 0, |cx| {
        let outcome = outcome(cx, &[UNORDERED_ITERATOR, ORDERED_ITERATOR])?;
        if outcome.is_outdated() {
            return cx.throw("InvalidStateError", "The document changed since the nodes were looked for");
        }
        let node = outcome.nodes.get(outcome.next.get()).copied();
        outcome.next.set(outcome.next.get() + 1);
        cx.wrap_opt(node)
    }),
    Method("snapshotItem", 1, |cx| {
        let outcome = outcome(cx, &[UNORDERED_SNAPSHOT, ORDERED_SNAPSHOT])?;
        let index = cx.ulong(0)? as usize;
        cx.wrap_opt(outcome.nodes.get(index).copied())
    }),
]);

pub const XPATH_EXPRESSION: Interface =
    interface("XPathExpression").members(&[Method("evaluate", 1, |cx| {
        let expression = cx.state::<Expression>()?;
        let node = cx.node(0)?;
        let kind = if cx.has(1) { cx.ulong(1)? } else { 0 };
        run(cx, &expression, node, kind)
    })]);

pub const XPATH_EVALUATOR: Interface =
    interface("XPathEvaluator").constructor(0, |cx| cx.construct(())).members(&[
        Method("createExpression", 1, create_expression),
        Method("createNSResolver", 1, create_resolver),
        Method("evaluate", 2, evaluate),
    ]);

pub fn create_expression(cx: &mut Cx) -> JsResult {
    let expression = read(cx, 1)?;
    cx.create("XPathExpression", expression)
}

/// A node is a resolver itself.
pub fn create_resolver(cx: &mut Cx) -> JsResult {
    cx.node(0)?;
    Ok(cx.arg(0))
}

pub fn evaluate(cx: &mut Cx) -> JsResult {
    let node = cx.node(1)?;
    let kind = if cx.has(3) { cx.ulong(3)? } else { 0 };
    let expression = read(cx, 2)?;
    run(cx, &expression, node, kind)
}

/// Reads the expression in the first argument, whose prefixes `resolver` knows.
fn read(cx: &mut Cx, resolver: usize) -> JsResult<Expression> {
    let source = cx.string(0)?;
    let resolver = cx.arg(resolver);
    if !resolver.is_nullish() && !resolver.is_object() {
        return cx.type_error("The resolver is not an object");
    }
    let Ok((expr, prefixes)) = parse::parse(&source) else {
        return cx.throw("SyntaxError", &format!("'{source}' is not a valid XPath expression"));
    };
    let mut namespaces = Vec::with_capacity(prefixes.len());
    for prefix in prefixes {
        let found = if resolver.is_nullish() { Value::Null } else { resolve(cx, resolver, &prefix)? };
        if found.is_nullish() {
            return cx.throw("NamespaceError", &format!("The prefix '{prefix}' stands for no namespace"));
        }
        namespaces.push(cx.text(found)?);
    }
    Ok(Expression { expr, namespaces })
}

/// <https://webidl.spec.whatwg.org/#call-a-user-objects-operation>
fn resolve(cx: &mut Cx, resolver: Value, prefix: &str) -> JsResult {
    let prefix = cx.new_string(prefix)?;
    if cx.vm.is_function(resolver) {
        return cx.vm.call(resolver, Value::Undefined, &[prefix]);
    }
    let key = cx.vm.key("lookupNamespaceURI");
    let function = cx.vm.get_value(resolver, key)?;
    if !cx.vm.is_function(function) {
        return cx.type_error("The resolver has no lookupNamespaceURI function");
    }
    cx.vm.call(function, resolver, &[prefix])
}

fn run(cx: &mut Cx, expression: &Expression, node: NodeId, kind: u32) -> JsResult {
    let world = cx.world.clone();
    let (found, number, text, truth) = {
        let document = world.document.borrow();
        if matches!(document.data(node), Some(NodeData::Doctype { .. } | NodeData::Fragment)) {
            drop(document);
            return cx.throw("NotSupportedError", "Expressions cannot start at this kind of node");
        }
        let (run, item) = Run::new(&document, &expression.namespaces, node);
        match run.evaluate(&expression.expr, item) {
            Ok(found) => {
                let number = if kind == NUMBER { run.number(&found) } else { 0.0 };
                let text = if kind == STRING { run.text(&found) } else { String::new() };
                let truth = kind == BOOLEAN && run.truth(&found);
                (found, number, text, truth)
            }
            Err(run::NotNodes) => {
                drop(run);
                drop(document);
                return cx.type_error("The expression needs nodes where it has something else");
            }
        }
    };
    let mut outcome =
        Outcome { world, kind, number, text, truth, nodes: Vec::new(), next: Cell::new(0), changes: 0 };
    match found {
        _ if matches!(kind, NUMBER | STRING | BOOLEAN) => {}
        Found::Nodes(mut items) if kind <= FIRST_NODE => {
            if kind == 0 {
                outcome.kind = UNORDERED_ITERATOR;
            } else if matches!(kind, ANY_NODE | FIRST_NODE) {
                items.truncate(1);
            }
            for item in items {
                outcome.nodes.push(node_of(cx, item)?);
            }
        }
        Found::Number(number) if kind == 0 => (outcome.kind, outcome.number) = (NUMBER, number),
        Found::Text(text) if kind == 0 => (outcome.kind, outcome.text) = (STRING, text),
        Found::Truth(truth) if kind == 0 => (outcome.kind, outcome.truth) = (BOOLEAN, truth),
        _ => return cx.type_error("The result cannot have this type"),
    }
    outcome.changes = cx.world.tree_changes.get();
    cx.create("XPathResult", outcome)
}

fn node_of(cx: &mut Cx, item: Item) -> JsResult<NodeId> {
    let (element, index) = match item {
        Item::Node(node) => return Ok(node),
        Item::Attribute(element, index) => (element, index),
    };
    let attribute =
        cx.world.document.borrow().element(element).and_then(|e| e.attributes.get(index).cloned());
    let Some(attribute) = attribute else { return Ok(element) };
    let value = attr::node_for(cx, element, &attribute)?;
    Ok(cx.node_of(value).unwrap_or(element))
}
