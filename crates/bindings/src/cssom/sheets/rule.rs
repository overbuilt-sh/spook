//! <https://drafts.csswg.org/cssom/#css-rules>

use super::lists;
use super::shared::Rule;
use super::sheet::{SheetObject, delete, insert};
use crate::webidl::Member::{ArrayLike, Attr, Const, Get, Method};
use crate::webidl::{Cx, Interface, State, interface};
use spook_css::{
    DeclarationText, FunctionText, RuleKind, container_text, counter_descriptor, counter_style_name,
    function_text, import_text, keyframe_selector_text, media_text, namespace_text, navigation_types_of,
    page_selector_text, position_try, scope_text, selector_text,
};
use spook_js::{JsResult, Tracer, Value};
use std::cell::Cell;
use std::rc::Rc;

pub struct RuleObject {
    pub rule: Rc<Rule>,
    /// The object of the sheet that it is or was in.
    pub sheet: Value,
    pub is_removed: Cell<bool>,
}

impl State for RuleObject {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.sheet);
    }
}

pub fn interface_name(kind: RuleKind) -> &'static str {
    match kind {
        RuleKind::Style => "CSSStyleRule",
        RuleKind::Import => "CSSImportRule",
        RuleKind::Namespace => "CSSNamespaceRule",
        RuleKind::Media => "CSSMediaRule",
        RuleKind::Supports => "CSSSupportsRule",
        RuleKind::Container => "CSSContainerRule",
        RuleKind::Layer => "CSSLayerBlockRule",
        RuleKind::Scope => "CSSScopeRule",
        RuleKind::StartingStyle => "CSSStartingStyleRule",
        RuleKind::LayerStatement => "CSSLayerStatementRule",
        RuleKind::FontFace => "CSSFontFaceRule",
        RuleKind::CounterStyle => "CSSCounterStyleRule",
        RuleKind::FontPaletteValues => "CSSFontPaletteValuesRule",
        RuleKind::FontFeatureValues => "CSSFontFeatureValuesRule",
        // Scripts get no object for it.
        RuleKind::FeatureValues => "CSSRule",
        RuleKind::Property => "CSSPropertyRule",
        RuleKind::PositionTry => "CSSPositionTryRule",
        RuleKind::Function => "CSSFunctionRule",
        RuleKind::ViewTransition => "CSSViewTransitionRule",
        RuleKind::FunctionDeclarations => "CSSFunctionDeclarations",
        RuleKind::Keyframes => "CSSKeyframesRule",
        RuleKind::Keyframe => "CSSKeyframeRule",
        RuleKind::NestedDeclarations => "CSSNestedDeclarations",
        RuleKind::Page => "CSSPageRule",
        RuleKind::Margin => "CSSMarginRule",
    }
}

fn type_number(kind: RuleKind) -> i32 {
    match kind {
        RuleKind::Style => 1,
        RuleKind::Import => 3,
        RuleKind::Media => 4,
        RuleKind::FontFace => 5,
        RuleKind::Page => 6,
        RuleKind::Keyframes => 7,
        RuleKind::Keyframe => 8,
        RuleKind::Margin => 9,
        RuleKind::Namespace => 10,
        RuleKind::CounterStyle => 11,
        RuleKind::Supports => 12,
        RuleKind::FontFeatureValues => 14,
        _ => 0,
    }
}

impl RuleObject {
    pub fn new(rule: Rc<Rule>, sheet: Value) -> Self {
        Self { rule, sheet, is_removed: Cell::new(false) }
    }

    pub fn is_position_try(&self) -> bool {
        self.rule.kind == RuleKind::PositionTry
    }

    /// Whether it has the descriptors of a function instead of properties.
    pub fn is_function(&self) -> bool {
        self.rule.kind == RuleKind::FunctionDeclarations
    }

    /// Whether it has the descriptors of a font.
    pub fn is_font_face(&self) -> bool {
        self.rule.kind == RuleKind::FontFace
    }

    /// The declarations in a text that the rule can have.
    pub fn read(&self, text: &str) -> Vec<DeclarationText> {
        match self.is_function() {
            true => spook_css::function_declaration_texts(text),
            false if self.is_font_face() => spook_css::font_face_declaration_texts(text),
            false => spook_css::declaration_texts(text),
        }
    }

    /// Replaces the declarations, except for what the rule cannot have.
    pub fn set(&self, cx: &mut Cx, mut declarations: Vec<DeclarationText>) {
        if self.is_position_try() {
            declarations.retain(|d| !d.important && position_try::is_allowed_name(&d.name));
        }
        *self.rule.declarations.borrow_mut() = declarations;
        self.changed(cx);
    }

    /// Lets the page show what has changed in the rule.
    pub fn changed(&self, cx: &mut Cx) {
        self.rule.touch();
        if let Some(sheet) = cx.state_of::<SheetObject>(self.sheet) {
            sheet.changed(cx);
        }
    }
}

pub(super) fn prelude(cx: &mut Cx) -> JsResult {
    let state = cx.state::<RuleObject>()?;
    let text = state.rule.prelude.borrow().clone();
    cx.new_string(&text)
}

pub(super) fn set_prelude(cx: &mut Cx, text: String) -> JsResult {
    let state = cx.state::<RuleObject>()?;
    *state.rule.prelude.borrow_mut() = text;
    state.changed(cx);
    Ok(Value::Undefined)
}

/// The value of a descriptor.
fn descriptor(cx: &mut Cx, name: &str) -> JsResult {
    let value = descriptor_text(cx, name)?;
    cx.new_string(&value.unwrap_or_default())
}

fn descriptor_text(cx: &mut Cx, name: &str) -> JsResult<Option<String>> {
    let state = cx.state::<RuleObject>()?;
    let value = state.rule.declarations.borrow().iter().find(|d| d.name == name).map(|d| d.value.clone());
    Ok(value)
}

fn rules(cx: &mut Cx) -> JsResult {
    let state = cx.state::<RuleObject>()?;
    cx.cached("cssRules", |cx| lists::rule_list(cx, state.sheet, Some(state.rule.clone())))
}

fn sheet_of(cx: &mut Cx, state: &RuleObject) -> JsResult<Rc<SheetObject>> {
    match cx.state_of::<SheetObject>(state.sheet) {
        Some(sheet) => Ok(sheet),
        None => cx.type_error("The style sheet is gone"),
    }
}

const STYLE: crate::webidl::Member = Attr("style", crate::cssom::declaration::rule_style, |cx| {
    let text = cx.string(0)?;
    let state = cx.state::<RuleObject>()?;
    let declarations = state.read(&text);
    state.set(cx, declarations);
    Ok(Value::Undefined)
});

const INSERT: crate::webidl::Member = Method("insertRule", 1, |cx| {
    let text = cx.string(0)?;
    let index = if cx.has(1) { cx.ulong(1)? } else { 0 };
    let state = cx.state::<RuleObject>()?;
    let sheet = sheet_of(cx, &state)?;
    insert(cx, &sheet, Some(&state.rule), &text, index)
});

const DELETE: crate::webidl::Member = Method("deleteRule", 1, |cx| {
    let index = cx.ulong(0)?;
    let state = cx.state::<RuleObject>()?;
    let sheet = sheet_of(cx, &state)?;
    delete(cx, &sheet, Some(&state.rule), index)
});

pub const RULE: Interface = interface("CSSRule").members(&[
    Const("STYLE_RULE", 1.0),
    Const("CHARSET_RULE", 2.0),
    Const("IMPORT_RULE", 3.0),
    Const("MEDIA_RULE", 4.0),
    Const("FONT_FACE_RULE", 5.0),
    Const("PAGE_RULE", 6.0),
    Const("KEYFRAMES_RULE", 7.0),
    Const("KEYFRAME_RULE", 8.0),
    Const("MARGIN_RULE", 9.0),
    Const("NAMESPACE_RULE", 10.0),
    Const("COUNTER_STYLE_RULE", 11.0),
    Const("SUPPORTS_RULE", 12.0),
    Const("FONT_FEATURE_VALUES_RULE", 14.0),
    Attr(
        "cssText",
        |cx| {
            let text = cx.state::<RuleObject>()?.rule.text();
            cx.new_string(&text)
        },
        // By the specification this does nothing.
        |_| Ok(Value::Undefined),
    ),
    Get("type", |cx| Ok(type_number(cx.state::<RuleObject>()?.rule.kind).into())),
    Get("parentRule", |cx| {
        let state = cx.state::<RuleObject>()?;
        let Some(parent) = state.rule.parent() else { return Ok(Value::Null) };
        let sheet = sheet_of(cx, &state)?;
        sheet.rule(cx, state.sheet, &parent)
    }),
    Get("parentStyleSheet", |cx| {
        let state = cx.state::<RuleObject>()?;
        Ok(if state.is_removed.get() { Value::Null } else { state.sheet })
    }),
]);

pub const STYLE_RULE: Interface = interface("CSSStyleRule").extends("CSSRule").members(&[
    Attr("selectorText", prelude, |cx| {
        let text = cx.string(0)?;
        let state = cx.state::<RuleObject>()?;
        let parent = state.rule.parent().and_then(|rule| rule.selectors());
        let namespaces = sheet_of(cx, &state)?.sheet.namespaces();
        match selector_text(&text, parent.as_deref(), &namespaces) {
            Some(text) => set_prelude(cx, text),
            None => Ok(Value::Undefined),
        }
    }),
    STYLE,
    Get("styleMap", crate::cssom::typed::rule_style_map),
    Get("cssRules", rules),
    INSERT,
    DELETE,
]);

pub const SCOPE_RULE: Interface = interface("CSSScopeRule")
    .extends("CSSGroupingRule")
    .members(&[Get("start", |cx| scope_part(cx, 0)), Get("end", |cx| scope_part(cx, 1))]);

pub const STARTING_STYLE_RULE: Interface = interface("CSSStartingStyleRule").extends("CSSGroupingRule");

fn scope_part(cx: &mut Cx, index: usize) -> JsResult {
    let state = cx.state::<RuleObject>()?;
    let parts = scope_text(&state.rule.prelude.borrow());
    cx.nullable(parts[index].as_deref())
}

pub const GROUPING_RULE: Interface =
    interface("CSSGroupingRule").extends("CSSRule").members(&[Get("cssRules", rules), INSERT, DELETE]);

pub const CONDITION_RULE: Interface =
    interface("CSSConditionRule").extends("CSSGroupingRule").members(&[Get("conditionText", prelude)]);

pub const MEDIA_RULE: Interface =
    interface("CSSMediaRule").extends("CSSConditionRule").members(&[Attr("media", lists::media, |cx| {
        let text = media_text(&cx.string_not_null(0)?);
        set_prelude(cx, text)
    })]);

pub const SUPPORTS_RULE: Interface =
    interface("CSSSupportsRule").extends("CSSConditionRule").members(&[Get("matches", |cx| {
        let state = cx.state::<RuleObject>()?;
        let matches = spook_css::supports(&state.rule.prelude.borrow());
        Ok(matches.into())
    })]);

pub const CONTAINER_RULE: Interface = interface("CSSContainerRule").extends("CSSConditionRule").members(&[
    // These are only about rules with a single query.
    Get("containerName", |cx| container_part(cx, 0)),
    Get("containerQuery", |cx| container_part(cx, 1)),
    Get("conditions", |cx| {
        cx.cached("conditions", |cx| {
            let state = cx.state::<RuleObject>()?;
            let queries = container_text(&state.rule.prelude.borrow());
            let mut list = Vec::new();
            for parts in queries {
                let object = cx.vm.new_object();
                for (key, part) in ["name", "query"].into_iter().zip(parts) {
                    let text = cx.vm.new_string(&part.unwrap_or_default());
                    let key = cx.vm.key(key);
                    cx.vm.set(object, key, text)?;
                }
                cx.freeze(object)?;
                list.push(object.into());
            }
            let array = cx.vm.new_array(list);
            cx.freeze(array)?;
            Ok(array.into())
        })
    }),
]);

fn container_part(cx: &mut Cx, index: usize) -> JsResult {
    let state = cx.state::<RuleObject>()?;
    let queries = container_text(&state.rule.prelude.borrow());
    let part = match queries.as_slice() {
        [query] => query[index].clone(),
        _ => None,
    };
    cx.new_string(&part.unwrap_or_default())
}

pub const LAYER_BLOCK_RULE: Interface =
    interface("CSSLayerBlockRule").extends("CSSGroupingRule").members(&[Get("name", prelude)]);

pub const LAYER_STATEMENT_RULE: Interface =
    interface("CSSLayerStatementRule").extends("CSSRule").members(&[Get("nameList", |cx| {
        cx.cached("nameList", |cx| {
            let names = cx.state::<RuleObject>()?.rule.prelude.borrow().clone();
            let names: Vec<Value> = names.split(',').map(|name| cx.vm.new_string(name.trim())).collect();
            let array = cx.vm.new_array(names);
            cx.freeze(array)?;
            Ok(array.into())
        })
    })]);

pub const IMPORT_RULE: Interface = interface("CSSImportRule").extends("CSSRule").members(&[
    Get("href", |cx| {
        let state = cx.state::<RuleObject>()?;
        let address = import_text(&state.rule.prelude.borrow()).unwrap_or_default().address;
        cx.new_string(&address)
    }),
    Attr("media", lists::media, lists::set_media),
    Get("styleSheet", |cx| {
        let state = cx.state::<RuleObject>()?;
        let sheet = state.rule.imported.get().and_then(|imported| imported.sheet.clone());
        let Some(sheet) = sheet else { return Ok(Value::Null) };
        cx.cached("styleSheet", |cx| cx.create("CSSStyleSheet", SheetObject::imported(sheet, cx.this)))
    }),
    Get("layerName", |cx| {
        let state = cx.state::<RuleObject>()?;
        let layer = import_text(&state.rule.prelude.borrow()).unwrap_or_default().layer;
        cx.nullable(layer.as_deref())
    }),
    Get("supportsText", |cx| {
        let state = cx.state::<RuleObject>()?;
        let condition = import_text(&state.rule.prelude.borrow()).unwrap_or_default().supports;
        cx.nullable(condition.as_deref())
    }),
]);

/// <https://drafts.csswg.org/cssom/#the-cssnamespacerule-interface>
pub const NAMESPACE_RULE: Interface = interface("CSSNamespaceRule").extends("CSSRule").members(&[
    Get("namespaceURI", |cx| {
        let state = cx.state::<RuleObject>()?;
        let (_, address) = namespace_text(&state.rule.prelude.borrow()).unwrap_or_default();
        cx.new_string(&address)
    }),
    Get("prefix", |cx| {
        let state = cx.state::<RuleObject>()?;
        let (prefix, _) = namespace_text(&state.rule.prelude.borrow()).unwrap_or_default();
        cx.new_string(&prefix.unwrap_or_default())
    }),
]);

pub const FONT_FACE_RULE: Interface = interface("CSSFontFaceRule").extends("CSSRule").members(&[STYLE]);

/// <https://drafts.csswg.org/cssom/#the-csspagerule-interface>
pub const PAGE_RULE: Interface = interface("CSSPageRule").extends("CSSGroupingRule").members(&[
    Attr("selectorText", prelude, |cx| {
        let text = cx.string(0)?;
        match page_selector_text(&text) {
            Some(text) => set_prelude(cx, text),
            None => Ok(Value::Undefined),
        }
    }),
    STYLE,
]);

/// <https://drafts.csswg.org/cssom/#the-cssmarginrule-interface>
pub const MARGIN_RULE: Interface =
    interface("CSSMarginRule").extends("CSSRule").members(&[Get("name", prelude), STYLE]);

pub const NESTED_DECLARATIONS: Interface =
    interface("CSSNestedDeclarations").extends("CSSRule").members(&[STYLE]);

/// Sets a descriptor of a counter style, unless that would not be valid.
fn set_counter_descriptor(cx: &mut Cx, name: &str) -> JsResult {
    let text = cx.string(0)?;
    let state = cx.state::<RuleObject>()?;
    let value = counter_descriptor(name, &text, &state.rule.declarations.borrow());
    if let Some(value) = value {
        {
            let mut all = state.rule.declarations.borrow_mut();
            match all.iter_mut().find(|d| d.name == name) {
                Some(known) => known.value = value,
                None => all.push(DeclarationText { name: name.to_owned(), value, important: false }),
            }
        }
        state.changed(cx);
    }
    Ok(Value::Undefined)
}

/// <https://drafts.csswg.org/css-counter-styles/#the-csscounterstylerule-interface>
pub const COUNTER_STYLE_RULE: Interface = interface("CSSCounterStyleRule").extends("CSSRule").members(&[
    Attr("name", prelude, |cx| match counter_style_name(&cx.string(0)?) {
        Some(name) => set_prelude(cx, name),
        None => Ok(Value::Undefined),
    }),
    Attr("system", |cx| descriptor(cx, "system"), |cx| set_counter_descriptor(cx, "system")),
    Attr("symbols", |cx| descriptor(cx, "symbols"), |cx| set_counter_descriptor(cx, "symbols")),
    Attr(
        "additiveSymbols",
        |cx| descriptor(cx, "additive-symbols"),
        |cx| set_counter_descriptor(cx, "additive-symbols"),
    ),
    Attr("negative", |cx| descriptor(cx, "negative"), |cx| set_counter_descriptor(cx, "negative")),
    Attr("prefix", |cx| descriptor(cx, "prefix"), |cx| set_counter_descriptor(cx, "prefix")),
    Attr("suffix", |cx| descriptor(cx, "suffix"), |cx| set_counter_descriptor(cx, "suffix")),
    Attr("range", |cx| descriptor(cx, "range"), |cx| set_counter_descriptor(cx, "range")),
    Attr("pad", |cx| descriptor(cx, "pad"), |cx| set_counter_descriptor(cx, "pad")),
    Attr("speakAs", |cx| descriptor(cx, "speak-as"), |cx| set_counter_descriptor(cx, "speak-as")),
    Attr("fallback", |cx| descriptor(cx, "fallback"), |cx| set_counter_descriptor(cx, "fallback")),
]);

pub const FONT_PALETTE_RULE: Interface = interface("CSSFontPaletteValuesRule").extends("CSSRule").members(&[
    Get("name", prelude),
    Get("fontFamily", |cx| descriptor(cx, "font-family")),
    Get("basePalette", |cx| descriptor(cx, "base-palette")),
    Get("overrideColors", |cx| descriptor(cx, "override-colors")),
]);

/// <https://drafts.css-houdini.org/css-properties-values-api/#the-css-property-rule-interface>
pub const PROPERTY_RULE: Interface = interface("CSSPropertyRule").extends("CSSRule").members(&[
    Get("name", prelude),
    Get("syntax", |cx| {
        let text = descriptor_text(cx, "syntax")?.unwrap_or_default();
        cx.new_string(&spook_css::unquoted(&text))
    }),
    Get("inherits", |cx| Ok((descriptor_text(cx, "inherits")?.as_deref() == Some("true")).into())),
    Get("initialValue", |cx| {
        let text = descriptor_text(cx, "initial-value")?;
        cx.nullable(text.as_deref())
    }),
]);

/// <https://drafts.csswg.org/css-anchor-position/#interfaces>
pub const POSITION_TRY_RULE: Interface =
    interface("CSSPositionTryRule").extends("CSSRule").members(&[Get("name", prelude), STYLE]);

/// <https://drafts.csswg.org/css-view-transitions-2/#cssom>
pub const VIEW_TRANSITION_RULE: Interface = interface("CSSViewTransitionRule").extends("CSSRule").members(&[
    Get("navigation", |cx| descriptor(cx, "navigation")),
    Get("types", |cx| {
        cx.cached("types", |cx| {
            let text = descriptor_text(cx, "types")?.unwrap_or_default();
            let names = navigation_types_of(&text);
            let names = names.iter().map(|name| cx.vm.new_string(name)).collect();
            let list = cx.vm.new_array(names);
            cx.freeze(list)?;
            Ok(list.into())
        })
    }),
]);

/// <https://drafts.csswg.org/css-mixins-1/#the-cssfunctionrule-interface>
pub const FUNCTION_RULE: Interface = interface("CSSFunctionRule").extends("CSSGroupingRule").members(&[
    Get("name", |cx| {
        let function = function(cx)?;
        cx.new_string(&function.name)
    }),
    Method("getParameters", 0, |cx| {
        let mut list = Vec::new();
        for (name, form, default) in function(cx)?.parameters {
            let object = cx.vm.new_object();
            let parts = [("name", Some(name)), ("type", Some(form)), ("defaultValue", default)];
            for (key, part) in parts {
                let Some(part) = part else { continue };
                let text = cx.vm.new_string(&part);
                let key = cx.vm.key(key);
                cx.vm.set(object, key, text)?;
            }
            list.push(object.into());
        }
        Ok(cx.vm.new_array(list).into())
    }),
    Get("returnType", |cx| {
        let function = function(cx)?;
        cx.new_string(&function.returns)
    }),
]);

fn function(cx: &mut Cx) -> JsResult<FunctionText> {
    let state = cx.state::<RuleObject>()?;
    let found = function_text(&state.rule.prelude.borrow());
    match found {
        Some(function) => Ok(function),
        None => cx.type_error("The rule has no function"),
    }
}

/// <https://drafts.csswg.org/css-mixins-1/#cssfunctiondeclarations>
pub const FUNCTION_DECLARATIONS: Interface =
    interface("CSSFunctionDeclarations").extends("CSSRule").members(&[STYLE]);

pub const KEYFRAME_RULE: Interface = interface("CSSKeyframeRule").extends("CSSRule").members(&[
    Attr("keyText", prelude, |cx| {
        let text = cx.string(0)?;
        match keyframe_selector_text(&text) {
            Some(text) => set_prelude(cx, text),
            None => cx.throw("SyntaxError", "The keyframe selector is not valid"),
        }
    }),
    STYLE,
]);

/// Where the last keyframe with a selector is.
fn find_keyframe(cx: &mut Cx) -> JsResult<Option<usize>> {
    let Some(selector) = keyframe_selector_text(&cx.string(0)?) else { return Ok(None) };
    let state = cx.state::<RuleObject>()?;
    let index = state.rule.rules.borrow().iter().rposition(|rule| *rule.prelude.borrow() == selector);
    Ok(index)
}

/// <https://drafts.csswg.org/css-animations/#interface-csskeyframesrule>
pub const KEYFRAMES_RULE: Interface =
    interface("CSSKeyframesRule").extends("CSSRule").class(|| Rc::new(lists::KEYFRAMES)).members(&[
        Attr("name", prelude, |cx| {
            let name = cx.string(0)?;
            set_prelude(cx, name)
        }),
        Get("cssRules", rules),
        Get("length", |cx| Ok(cx.state::<RuleObject>()?.rule.rules.borrow().len().into())),
        Method("appendRule", 1, |cx| {
            let text = cx.string(0)?;
            let state = cx.state::<RuleObject>()?;
            let found = spook_css::rule_text(&format!("@keyframes a {{ {text} }}"));
            if let Some(found) = found.and_then(|mut rule| rule.rules.pop()) {
                let rule = Rule::new(found);
                rule.set_parent(Some(&state.rule));
                state.rule.rules.borrow_mut().push(rule);
                state.changed(cx);
            }
            Ok(Value::Undefined)
        }),
        Method("deleteRule", 1, |cx| {
            if let Some(index) = find_keyframe(cx)? {
                let state = cx.state::<RuleObject>()?;
                let sheet = sheet_of(cx, &state)?;
                delete(cx, &sheet, Some(&state.rule), index as u32)?;
            }
            Ok(Value::Undefined)
        }),
        Method("findRule", 1, |cx| {
            let Some(index) = find_keyframe(cx)? else { return Ok(Value::Null) };
            let state = cx.state::<RuleObject>()?;
            let found = state.rule.rules.borrow().get(index).cloned();
            let sheet = sheet_of(cx, &state)?;
            found.map_or(Ok(Value::Null), |rule| sheet.rule(cx, state.sheet, &rule))
        }),
        ArrayLike,
    ]);
