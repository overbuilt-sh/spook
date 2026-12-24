//! Whether what is in controls is fine, and telling the user if it is not:
//! <https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#constraints>

use super::{focus, forms, input};
use crate::dom::events;
use crate::webidl::Member::{self, Get, Method};
use crate::webidl::{Cx, Interface, State, interface};
use spook_dom::NodeId;
use spook_dom::forms::{Complaint, Flaw, Judges, flaws, is_candidate, message};
use spook_js::regexp::Program;
use spook_js::{JsResult, Tracer, Value};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

/// What is wrong with a control, for the user to read next to it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    pub node: NodeId,
    /// Where it is in the window: left, top, width and height, in whole pixels.
    pub area: [i32; 4],
    pub message: String,
}

/// How often a `pattern` may ask whether to go on before it counts as one that
/// does not match.
const PATIENCE: u32 = 2_000;

pub const JUDGES: Judges = Judges { fits_pattern, is_address: |text| url::Url::parse(text).is_ok() };

fn fits_pattern(pattern: &str, text: &str) -> Option<bool> {
    thread_local! {
        /// The patterns that were used last. Broken ones are `None`.
        static KNOWN: RefCell<HashMap<String, Option<Rc<Program>>>> = RefCell::default();
    }
    let program = KNOWN.with_borrow_mut(|known| {
        if let Some(program) = known.get(pattern) {
            return program.clone();
        }
        if known.len() >= 64 {
            known.clear();
        }
        // Alone first, as brackets that do not match could fit those around it.
        let alone = Program::new(pattern, "v").ok();
        let whole = alone.and_then(|_| Program::new(&format!("^(?:{pattern})$"), "v").ok()).map(Rc::new);
        known.insert(pattern.to_owned(), whole.clone());
        whole
    })?;
    let mut asked = 0;
    let found = program.find_in(text, &mut || {
        asked += 1;
        asked > PATIENCE
    });
    Some(found.is_ok_and(|found| found.is_some()))
}

struct Validity(Value);

impl State for Validity {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.0);
    }
}

const FLAWS: [(&str, Flaw); 10] = [
    ("valueMissing", Flaw::ValueMissing),
    ("typeMismatch", Flaw::TypeMismatch),
    ("patternMismatch", Flaw::PatternMismatch),
    ("tooLong", Flaw::TooLong),
    ("tooShort", Flaw::TooShort),
    ("rangeUnderflow", Flaw::RangeUnderflow),
    ("rangeOverflow", Flaw::RangeOverflow),
    ("stepMismatch", Flaw::StepMismatch),
    ("badInput", Flaw::BadInput),
    ("customError", Flaw::CustomError),
];

fn known_flaws(cx: &mut Cx) -> JsResult<Vec<Flaw>> {
    let owner = cx.state::<Validity>()?.0;
    let node = cx.node_of(owner);
    Ok(node.map(|node| flaws(&cx.world.document.borrow(), node)).unwrap_or_default())
}

fn has_flaw(cx: &mut Cx, flaw: Flaw) -> JsResult {
    Ok(known_flaws(cx)?.contains(&flaw).into())
}

pub const VALIDITY: Interface = interface("ValidityState").members(&[
    Get("valueMissing", |cx| has_flaw(cx, Flaw::ValueMissing)),
    Get("typeMismatch", |cx| has_flaw(cx, Flaw::TypeMismatch)),
    Get("patternMismatch", |cx| has_flaw(cx, Flaw::PatternMismatch)),
    Get("tooLong", |cx| has_flaw(cx, Flaw::TooLong)),
    Get("tooShort", |cx| has_flaw(cx, Flaw::TooShort)),
    Get("rangeUnderflow", |cx| has_flaw(cx, Flaw::RangeUnderflow)),
    Get("rangeOverflow", |cx| has_flaw(cx, Flaw::RangeOverflow)),
    Get("stepMismatch", |cx| has_flaw(cx, Flaw::StepMismatch)),
    Get("badInput", |cx| has_flaw(cx, Flaw::BadInput)),
    Get("customError", |cx| has_flaw(cx, Flaw::CustomError)),
    Get("valid", |cx| Ok(known_flaws(cx)?.is_empty().into())),
]);

/// The `ValidityState` of an element.
pub fn state_of(cx: &mut Cx, owner: Value) -> JsResult {
    cx.cached("validity", |cx| cx.create("ValidityState", Validity(owner)))
}

/// The flaws that a script gives as `ValidityStateFlags`.
pub fn read_flags(cx: &mut Cx, index: usize) -> JsResult<Vec<Flaw>> {
    let flags = cx.dict(index)?;
    let mut found = Vec::new();
    for (name, flaw) in FLAWS {
        if cx.member_bool(flags, name)? {
            found.push(flaw);
        }
    }
    Ok(found)
}

/// Remembers what a script says is wrong with a control.
pub fn complain(cx: &Cx, node: NodeId, flaws: Vec<Flaw>, message: String) {
    if let Some(element) = cx.world.document.borrow_mut().element_mut(node) {
        let complaint = (!flaws.is_empty()).then(|| Box::new(Complaint { flaws, message }));
        if complaint.is_some() || element.extra.is_some() {
            element.extra_mut().complaint = complaint;
        }
    }
}

/// What came out of looking at some controls.
#[derive(Default)]
pub struct Findings {
    has_flaws: bool,
    /// The controls with flaws that no script takes care of.
    pub open: Vec<NodeId>,
}

impl Findings {
    pub fn is_fine(&self) -> bool {
        !self.has_flaws
    }
}

/// Checks controls and tells them if something is wrong.
pub fn check(cx: &mut Cx, nodes: Vec<NodeId>) -> Findings {
    let mut findings = Findings::default();
    let is_wrong = |cx: &Cx, node: &NodeId| {
        let document = cx.world.document.borrow();
        is_candidate(&document, *node) && !flaws(&document, *node).is_empty()
    };
    let wrong: Vec<NodeId> = nodes.into_iter().filter(|node| is_wrong(cx, node)).collect();
    for node in wrong {
        findings.has_flaws = true;
        if events::fire_at(cx, node, "invalid", false, true) {
            findings.open.push(node);
        }
    }
    findings
}

pub fn check_form(cx: &mut Cx, form: NodeId) -> Findings {
    let controls = forms::listed_with_images(&cx.world.document.borrow(), form);
    check(cx, controls)
}

/// Tells the user about the first control that is wrong:
/// <https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#report-validity-steps>
pub fn report(cx: &mut Cx, findings: &Findings) {
    let is_there = |node: &&NodeId| !cx.view_of(**node).boxes(**node).is_empty();
    // Nobody could see what belongs to one that is hidden.
    let Some(node) = findings.open.iter().find(is_there).copied() else { return };
    let target = focus::delegate(cx, node).unwrap_or(node);
    if focus::is_focusable(cx, target) {
        focus::set(cx, Some(target), true);
    }
    let anchor = super::internals::anchor_of(cx, node).unwrap_or(node);
    let view = cx.view_of(anchor);
    view.reveal(anchor);
    let message = message(&cx.world.document.borrow(), node);
    let Some(rect) = view.boxes(anchor).first().copied().filter(|_| !message.is_empty()) else { return };
    let [left, top] = cx.world.window_for(anchor).map_or([0.0; 2], |window| input::place_of(cx, &window));
    let area = [left + rect.x, top + rect.y, rect.width, rect.height].map(|length| length.round() as i32);
    cx.world.embedder.show_problem(Problem { node, area, message });
}

pub fn check_one(cx: &mut Cx, node: NodeId, reports: bool) -> JsResult {
    let findings = check(cx, vec![node]);
    if reports {
        report(cx, &findings);
    }
    Ok(findings.is_fine().into())
}

pub const VALIDATION: &[Member] = &[
    Get("willValidate", |cx| {
        let node = cx.this_node()?;
        Ok(is_candidate(&cx.world.document.borrow(), node).into())
    }),
    Get("validity", |cx| {
        let owner = cx.this;
        state_of(cx, owner)
    }),
    Get("validationMessage", |cx| {
        let node = cx.this_node()?;
        let message = message(&cx.world.document.borrow(), node);
        cx.new_string(&message)
    }),
    Method("checkValidity", 0, |cx| {
        let node = cx.this_node()?;
        check_one(cx, node, false)
    }),
    Method("reportValidity", 0, |cx| {
        let node = cx.this_node()?;
        check_one(cx, node, true)
    }),
    Method("setCustomValidity", 1, |cx| {
        let (node, message) = (cx.this_node()?, cx.string(0)?);
        let message = message.replace("\r\n", "\n").replace('\r', "\n");
        let flaws = if message.is_empty() { Vec::new() } else { vec![Flaw::CustomError] };
        complain(cx, node, flaws, message);
        Ok(Value::Undefined)
    }),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_match_all_or_nothing() {
        assert_eq!(fits_pattern("[a-z]+", "abc"), Some(true));
        assert_eq!(fits_pattern("[a-z]+", "abc1"), Some(false));
        assert_eq!(fits_pattern("a|b", "ab"), Some(false));
        assert_eq!(fits_pattern("a)(b", "ab"), None);
        assert_eq!(fits_pattern(r"(\d+)*$", "12345678901234567890123456789123456789z"), Some(false));
    }
}
