//! Selectors that scripts look for, read once.

use crate::webidl::Cx;
use spook_css::{SelectorList, SelectorTree, parse_selector_list};
use spook_dom::{Document, Mode, NodeId};
use spook_js::{FastMap, JsResult, JsString};
use std::cell::RefCell;
use std::rc::Rc;

/// Pages use a few over and over. Those that make new ones all the time must
/// not fill the memory with them.
const MOST: usize = 512;

#[derive(Default)]
pub struct Queries(RefCell<FastMap<JsString, Rc<SelectorList>>>);

/// The selectors in the first argument.
pub fn selectors(cx: &mut Cx) -> JsResult<Rc<SelectorList>> {
    let text = cx.vm.to_js_string(cx.arg(0))?;
    if let Some(known) = cx.world.queries.0.borrow().get(&text) {
        return Ok(known.clone());
    }
    let written = String::from(&text);
    let Some(list) = parse_selector_list(&written) else {
        return cx.throw("SyntaxError", &format!("'{written}' is not a valid selector"));
    };
    let list = Rc::new(list);
    let mut known = cx.world.queries.0.borrow_mut();
    if known.len() >= MOST {
        known.clear();
    }
    known.insert(text, list.clone());
    Ok(list)
}

/// The elements below `scope` that match, at most `most` of them, in tree order.
pub fn find(document: &Document, scope: NodeId, list: &SelectorList, most: usize) -> Vec<NodeId> {
    if let Some(plain) = list.plain() {
        if let Some((name, value)) = plain.wanted_value()
            && let Some(all) = document.elements_with(scope, name, value)
        {
            let fits = |id: &NodeId| document.element(*id).is_some_and(|element| plain.matches(element));
            return all.into_iter().filter(fits).take(most).collect();
        }
        let elements = document.descendants(scope).elements();
        return elements.filter(|(_, e)| plain.matches(e)).map(|(id, _)| id).take(most).collect();
    }
    let tree = SelectorTree::scoped(document, scope);
    let is_match = |id: &NodeId| list.matches(&tree, *id);
    // The document knows its elements by id, but not regardless of case.
    let knows_ids = document.kind(scope).mode != Mode::Quirks;
    if let Some(ids) = list.wanted_ids().filter(|_| knows_ids) {
        let named = match ids.as_slice() {
            [id] => document.elements_named(scope, id),
            ids => {
                let all = ids.iter().flat_map(|id| document.elements_named(scope, id)).collect();
                document.in_order(scope, all)
            }
        };
        return named.into_iter().filter(is_match).take(most).collect();
    }
    let mut start = scope;
    let root = document.root_of(scope);
    // A root that is an element could have the id too, and is not below itself.
    let is_narrow = knows_ids && document.element(root).is_none();
    if let Some(id) = list.outer_id().filter(|_| is_narrow) {
        match document.elements_named(root, id).as_slice() {
            [] => return Vec::new(),
            [outer] if document.is_inclusive_descendant(*outer, scope) => start = *outer,
            // It may be around the scope, or there are more.
            _ => {}
        }
    }
    document.descendants(start).filter(is_match).take(most).collect()
}

/// Whether an element itself matches.
pub fn matches(document: &Document, scope: NodeId, list: &SelectorList, id: NodeId) -> bool {
    match list.plain() {
        Some(plain) => document.element(id).is_some_and(|element| plain.matches(element)),
        None => list.matches(&SelectorTree::scoped(document, scope), id),
    }
}
