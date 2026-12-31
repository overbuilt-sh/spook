//! Lists of style sheets, rules and media queries.

use super::rule::RuleObject;
use super::shared::{Rule, ScriptSheet};
use super::sheet::{SheetObject, object_for};
use crate::dom::collection::context;
use crate::webidl::Member::{ArrayLike, Attr, Get, Method};
use crate::webidl::{Cx, Interface, State, interface};
use spook_css::{RuleKind, import_text, import_with_media, media_text};
use spook_dom::NodeId;
use spook_js::{Flags, HostClass, JsResult, ObjectId, PropertyKey, Tracer, Value, Vm};
use std::rc::Rc;

/// Something whose items are its indexed properties.
pub struct Items {
    pub count: fn(&mut Cx) -> JsResult<usize>,
    pub item: fn(&mut Cx, usize) -> JsResult,
}

impl HostClass for Items {
    fn get(&self, vm: &mut Vm, object: ObjectId, key: PropertyKey) -> JsResult<Option<(Value, Flags)>> {
        let PropertyKey::Index(index) = key else { return Ok(None) };
        let Some(mut cx) = context(vm, object) else { return Ok(None) };
        let value = (self.item)(&mut cx, index as usize)?;
        let flags = Flags(Flags::ENUMERABLE.0 | Flags::CONFIGURABLE.0);
        Ok((value != Value::Null).then_some((value, flags)))
    }

    fn set(&self, _: &mut Vm, _: ObjectId, key: PropertyKey, _: Value) -> JsResult<Option<bool>> {
        Ok(matches!(key, PropertyKey::Index(_)).then_some(false))
    }

    fn delete(&self, vm: &mut Vm, object: ObjectId, key: PropertyKey) -> JsResult<Option<bool>> {
        Ok(self.get(vm, object, key)?.map(|_| false))
    }

    fn keys(&self, vm: &mut Vm, object: ObjectId) -> JsResult<Vec<PropertyKey>> {
        let Some(mut cx) = context(vm, object) else { return Ok(Vec::new()) };
        Ok((0..(self.count)(&mut cx)? as u32).map(PropertyKey::Index).collect())
    }
}

/// The rules of a sheet, or of one of its rules.
struct RuleList {
    sheet: Value,
    group: Option<Rc<Rule>>,
}

impl State for RuleList {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.sheet);
    }
}

pub fn rule_list(cx: &mut Cx, sheet: Value, group: Option<Rc<Rule>>) -> JsResult {
    cx.create("CSSRuleList", RuleList { sheet, group })
}

fn rule_count(cx: &mut Cx) -> JsResult<usize> {
    let state = cx.state::<RuleList>()?;
    Ok(match (&state.group, cx.state_of::<SheetObject>(state.sheet)) {
        (Some(group), _) => group.rules.borrow().len(),
        (None, Some(sheet)) => sheet.sheet.rules().len(),
        (None, None) => 0,
    })
}

fn rule_at(cx: &mut Cx, index: usize) -> JsResult {
    let state = cx.state::<RuleList>()?;
    let Some(sheet) = cx.state_of::<SheetObject>(state.sheet) else { return Ok(Value::Null) };
    let rule = match &state.group {
        Some(group) => group.rules.borrow().get(index).cloned(),
        None => sheet.sheet.rules().get(index).cloned(),
    };
    rule.map_or(Ok(Value::Null), |rule| sheet.rule(cx, state.sheet, &rule))
}

pub const RULE_LIST: Interface =
    interface("CSSRuleList").class(|| Rc::new(Items { count: rule_count, item: rule_at })).members(&[
        Get("length", |cx| Ok(rule_count(cx)?.into())),
        Method("item", 1, |cx| {
            let index = cx.ulong(0)?;
            rule_at(cx, index as usize)
        }),
        ArrayLike,
    ]);

/// The items of a `@keyframes` rule.
pub const KEYFRAMES: Items = Items {
    count: |cx| Ok(cx.state::<RuleObject>()?.rule.rules.borrow().len()),
    item: |cx, index| {
        let state = cx.state::<RuleObject>()?;
        let rule = state.rule.rules.borrow().get(index).cloned();
        let (Some(rule), Some(sheet)) = (rule, cx.state_of::<SheetObject>(state.sheet)) else {
            return Ok(Value::Null);
        };
        sheet.rule(cx, state.sheet, &rule)
    },
};

/// The style sheets of a tree.
struct SheetList {
    root: NodeId,
    owner: Value,
}

impl State for SheetList {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.owner);
    }
}

/// `styleSheets` of a document or shadow root
pub fn sheet_list(cx: &mut Cx) -> JsResult {
    let (root, owner) = (cx.this_node()?, cx.this);
    cx.cached("styleSheets", |cx| cx.create("StyleSheetList", SheetList { root, owner }))
}

fn sheet_nodes(cx: &mut Cx) -> JsResult<Vec<NodeId>> {
    let root = cx.state::<SheetList>()?.root;
    Ok(super::sheet::nodes(cx, root))
}

fn sheet_at(cx: &mut Cx, index: usize) -> JsResult {
    let node = sheet_nodes(cx)?.get(index).copied();
    node.map_or(Ok(Value::Null), |node| object_for(cx, node))
}

pub const SHEET_LIST: Interface = interface("StyleSheetList")
    .class(|| Rc::new(Items { count: |cx| Ok(sheet_nodes(cx)?.len()), item: sheet_at }))
    .members(&[
        Get("length", |cx| Ok(sheet_nodes(cx)?.len().into())),
        Method("item", 1, |cx| {
            let index = cx.ulong(0)?;
            sheet_at(cx, index as usize)
        }),
        ArrayLike,
    ]);

/// The media queries of a sheet or rule, whose object this holds.
struct MediaList(Value);

impl State for MediaList {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.0);
    }
}

pub fn media(cx: &mut Cx) -> JsResult {
    cx.cached("media", |cx| cx.create("MediaList", MediaList(cx.this)))
}

/// `media` of a style sheet can be set to the text of the list.
pub fn set_media(cx: &mut Cx) -> JsResult {
    let text = cx.string_not_null(0)?;
    let owner = cx.this;
    write(cx, owner, &text);
    Ok(Value::Undefined)
}

/// The text of a `MediaList`, if that is what a value is.
pub fn media_of(cx: &Cx, list: Value) -> Option<String> {
    cx.state_of::<MediaList>(list).map(|list| read(cx, list.0))
}

fn read(cx: &Cx, owner: Value) -> String {
    let of_sheet = cx.state_of::<SheetObject>(owner).map(|state| state.sheet.media());
    of_sheet.map(|media| media_text(&media)).unwrap_or_else(|| {
        let Some(state) = cx.state_of::<RuleObject>(owner) else { return String::new() };
        let prelude = state.rule.prelude.borrow().clone();
        match state.rule.kind {
            RuleKind::Import => import_text(&prelude).unwrap_or_default().media,
            _ => prelude,
        }
    })
}

fn write(cx: &mut Cx, owner: Value, text: &str) {
    let text = ScriptSheet::usable_media(&media_text(text));
    if let Some(state) = cx.state_of::<SheetObject>(owner) {
        state.sheet.set_media(text);
        state.changed(cx);
    } else if let Some(state) = cx.state_of::<RuleObject>(owner) {
        let text = match state.rule.kind {
            RuleKind::Media => text,
            RuleKind::Import => {
                let sheet = state.rule.imported.get().and_then(|imported| imported.sheet.as_ref());
                if let Some(sheet) = sheet {
                    sheet.set_media(text.clone());
                    sheet.touch();
                }
                let prelude = state.rule.prelude.borrow();
                import_with_media(&prelude, text).unwrap_or_else(|| prelude.clone())
            }
            _ => return,
        };
        *state.rule.prelude.borrow_mut() = text;
        state.changed(cx);
    }
}

fn queries(cx: &mut Cx) -> JsResult<Vec<String>> {
    let owner = cx.state::<MediaList>()?.0;
    let text = read(cx, owner);
    Ok(text.split(',').map(|query| query.trim().to_owned()).filter(|query| !query.is_empty()).collect())
}

fn query_at(cx: &mut Cx, index: usize) -> JsResult {
    let query = queries(cx)?.into_iter().nth(index);
    cx.nullable(query.as_deref())
}

fn media_string(cx: &mut Cx) -> JsResult {
    let owner = cx.state::<MediaList>()?.0;
    let text = read(cx, owner);
    cx.new_string(&text)
}

/// <https://drafts.csswg.org/cssom/#the-medialist-interface>
pub const MEDIA_LIST: Interface = interface("MediaList")
    .class(|| Rc::new(Items { count: |cx| Ok(queries(cx)?.len()), item: query_at }))
    .members(&[
        Attr("mediaText", media_string, |cx| {
            let text = cx.string_not_null(0)?;
            let owner = cx.state::<MediaList>()?.0;
            write(cx, owner, &text);
            Ok(Value::Undefined)
        }),
        Method("toString", 0, media_string),
        Get("length", |cx| Ok(queries(cx)?.len().into())),
        Method("item", 1, |cx| {
            let index = cx.ulong(0)?;
            query_at(cx, index as usize)
        }),
        Method("appendMedium", 1, |cx| {
            let (medium, mut all) = (media_text(&cx.string(0)?), queries(cx)?);
            let owner = cx.state::<MediaList>()?.0;
            // Only one can come along.
            if !medium.is_empty() && !medium.contains(',') && !all.contains(&medium) {
                all.push(medium);
                write(cx, owner, &all.join(", "));
            }
            Ok(Value::Undefined)
        }),
        Method("deleteMedium", 1, |cx| {
            let (medium, mut all) = (media_text(&cx.string(0)?), queries(cx)?);
            let owner = cx.state::<MediaList>()?.0;
            let before = all.len();
            all.retain(|query| *query != medium);
            if all.len() == before {
                return cx.throw("NotFoundError", "The list does not have this medium");
            }
            write(cx, owner, &all.join(", "));
            Ok(Value::Undefined)
        }),
        ArrayLike,
    ]);
