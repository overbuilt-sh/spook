//! <https://drafts.csswg.org/cssom/#the-cssstyledeclaration-interface>

use super::sheets::RuleObject;
use crate::dom::collection::is_inherited;
use crate::dom::mutation;
use crate::webidl::Member::{ArrayLike, Attr, Get, Method};
use crate::webidl::{Cx, Interface, State, interface, world_of};
use spook_css::{
    DeclarationText, current_name, declaration_texts, declared_names, find_sided, font_face_value_text,
    function_value_text, is_property, remove_declaration, value_text, value_without_quirks, without_quirks,
    write_declarations,
};
use spook_dom::{Document, Mode, NodeId};
use spook_js::{FastMap, Flags, HostClass, JsResult, JsString, ObjectId, PropertyKey, Tracer, Value, Vm};
use std::cell::RefCell;
use std::rc::Rc;

pub(super) struct Declaration {
    /// The object of the element or the rule.
    element: Value,
    /// For computed values: which pseudo-element they are of, if any. An empty
    /// name is for one that does not exist, which has no values.
    computed: Option<Option<String>>,
    /// The text of the attribute when it was last read or written, and what it
    /// says. Scripts that move things ask for the same many times.
    read: RefCell<(String, Rc<[DeclarationText]>)>,
}

impl Declaration {
    pub(super) fn new(element: Value, computed: Option<Option<String>>) -> Self {
        Self { element, computed, read: RefCell::new((String::new(), Rc::new([]))) }
    }
}

impl State for Declaration {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.value(self.element);
        let read = self.read.borrow();
        tracer.add_bytes(read.0.capacity() + size_of_val(&*read.1));
        for entry in read.1.iter() {
            tracer.add_bytes(entry.name.capacity() + entry.value.capacity());
        }
    }

    fn is_fixed(&self) -> bool {
        true
    }
}

/// `element.style`
pub fn inline_style(cx: &mut Cx) -> JsResult {
    cx.cached("style", |cx| {
        let element = cx.this;
        cx.create("CSSStyleDeclaration", Declaration::new(element, None))
    })
}

/// `style` of a rule
pub fn rule_style(cx: &mut Cx) -> JsResult {
    let rule = cx.this;
    let state = cx.state::<RuleObject>()?;
    let class = if state.is_position_try() {
        "CSSPositionTryDescriptors"
    } else if state.is_function() {
        "CSSFunctionDescriptors"
    } else if state.is_font_face() {
        "CSSFontFaceDescriptors"
    } else {
        "CSSStyleDeclaration"
    };
    cx.cached("style", |cx| cx.create(class, Declaration::new(rule, None)))
}

/// `getComputedStyle(element, pseudo)`
pub fn computed_style(cx: &mut Cx) -> JsResult {
    let element = cx.arg(0);
    if !cx.is(element, "Element") {
        return cx.type_error("The argument is not an Element");
    }
    let pseudo = cx.nullable_string(1)?.filter(|p| p.starts_with(':'));
    let pseudo = pseudo.map(|p| spook_css::pseudo_element_name(&p).unwrap_or_default());
    cx.create("CSSStyleDeclaration", Declaration::new(element, Some(pseudo)))
}

/// What a computed declaration lists.
const COMPUTED: &[&str] = &[
    "accent-color",
    "align-content",
    "align-items",
    "align-self",
    "anchor-name",
    "anchor-scope",
    "animation-delay",
    "animation-direction",
    "animation-duration",
    "animation-iteration-count",
    "animation-name",
    "animation-play-state",
    "animation-range-end",
    "animation-range-start",
    "animation-timeline",
    "animation-timing-function",
    "appearance",
    "aspect-ratio",
    "background-attachment",
    "background-clip",
    "background-color",
    "background-image",
    "background-origin",
    "background-position-x",
    "background-position-y",
    "background-repeat",
    "background-size",
    "border-bottom-color",
    "border-bottom-left-radius",
    "border-bottom-right-radius",
    "border-bottom-style",
    "border-bottom-width",
    "border-collapse",
    "border-image-outset",
    "border-image-repeat",
    "border-image-slice",
    "border-image-source",
    "border-image-width",
    "border-left-color",
    "border-left-style",
    "border-left-width",
    "border-right-color",
    "border-right-style",
    "border-right-width",
    "border-spacing",
    "border-top-color",
    "border-top-left-radius",
    "border-top-right-radius",
    "border-top-style",
    "border-top-width",
    "bottom",
    "box-decoration-break",
    "box-shadow",
    "box-sizing",
    "break-after",
    "break-before",
    "break-inside",
    "caption-side",
    "caret-color",
    "clear",
    "clip",
    "clip-path",
    "color",
    "color-scheme",
    "column-count",
    "column-fill",
    "column-gap",
    "column-height",
    "column-rule-break",
    "column-rule-color",
    "column-rule-inset-cap-end",
    "column-rule-inset-cap-start",
    "column-rule-inset-junction-end",
    "column-rule-inset-junction-start",
    "column-rule-style",
    "column-rule-visibility-items",
    "column-rule-width",
    "column-span",
    "column-width",
    "column-wrap",
    "content",
    "corner-bottom-left-shape",
    "corner-bottom-right-shape",
    "corner-top-left-shape",
    "corner-top-right-shape",
    "counter-increment",
    "counter-reset",
    "counter-set",
    "cursor",
    "direction",
    "display",
    "empty-cells",
    "filter",
    "flex-basis",
    "flex-direction",
    "flex-grow",
    "flex-line-count",
    "flex-shrink",
    "flex-wrap",
    "float",
    "font-family",
    "font-palette",
    "font-size",
    "font-size-adjust",
    "font-style",
    "font-weight",
    "forced-color-adjust",
    "grid-auto-columns",
    "grid-auto-flow",
    "grid-auto-rows",
    "grid-column-end",
    "grid-column-start",
    "grid-row-end",
    "grid-row-start",
    "grid-template-columns",
    "grid-template-rows",
    "height",
    "hyphens",
    "initial-letter",
    "isolation",
    "justify-content",
    "justify-items",
    "justify-self",
    "left",
    "letter-spacing",
    "line-break",
    "line-height",
    "list-style-image",
    "list-style-position",
    "list-style-type",
    "margin-bottom",
    "margin-left",
    "margin-right",
    "margin-top",
    "margin-trim",
    "math-depth",
    "math-shift",
    "math-style",
    "max-height",
    "max-width",
    "min-height",
    "min-width",
    "object-fit",
    "object-position",
    "object-view-box",
    "offset-anchor",
    "offset-distance",
    "offset-path",
    "offset-position",
    "offset-rotate",
    "opacity",
    "order",
    "orphans",
    "outline-color",
    "outline-offset",
    "outline-style",
    "outline-width",
    "overflow-clip-margin",
    "overflow-wrap",
    "overflow-x",
    "overflow-y",
    "padding-bottom",
    "padding-left",
    "padding-right",
    "padding-top",
    "perspective-origin",
    "pointer-events",
    "position",
    "position-anchor",
    "position-area",
    "position-try-fallbacks",
    "position-try-order",
    "position-visibility",
    "quotes",
    "right",
    "row-gap",
    "row-rule-break",
    "row-rule-color",
    "row-rule-inset-cap-end",
    "row-rule-inset-cap-start",
    "row-rule-inset-junction-end",
    "row-rule-inset-junction-start",
    "row-rule-style",
    "row-rule-visibility-items",
    "row-rule-width",
    "ruby-align",
    "ruby-merge",
    "ruby-overhang",
    "ruby-position",
    "rule-overlap",
    "scroll-timeline-axis",
    "scroll-timeline-name",
    "shape-margin",
    "shape-outside",
    "tab-size",
    "table-layout",
    "text-align",
    "text-align-last",
    "text-autospace",
    "text-box-edge",
    "text-box-trim",
    "text-combine-upright",
    "text-decoration-inset",
    "text-decoration-line",
    "text-emphasis-color",
    "text-emphasis-position",
    "text-emphasis-style",
    "text-indent",
    "text-justify",
    "text-orientation",
    "text-overflow",
    "text-shadow",
    "text-transform",
    "text-wrap",
    "text-wrap-mode",
    "text-wrap-style",
    "timeline-scope",
    "top",
    "transform",
    "transition-delay",
    "transition-duration",
    "transition-property",
    "transition-timing-function",
    "user-select",
    "vertical-align",
    "view-timeline-axis",
    "view-timeline-inset",
    "view-timeline-name",
    "view-transition-class",
    "view-transition-name",
    "visibility",
    "white-space",
    "white-space-collapse",
    "white-space-trim",
    "widows",
    "width",
    "word-break",
    "word-spacing",
    "writing-mode",
    "z-index",
    "-webkit-text-fill-color",
    "-webkit-text-stroke-color",
    "-webkit-text-stroke-width",
];

/// The property that an attribute such as `backgroundColor` is for.
pub fn property_for(key: &str) -> Option<String> {
    let name = match key {
        "cssFloat" => "float".to_owned(),
        _ if key.starts_with("--") => return None,
        _ if key.contains('-') => key.to_owned(),
        _ => {
            let mut name = if key.starts_with("webkit") { "-".to_owned() } else { String::new() };
            for c in key.chars() {
                if c.is_ascii_uppercase() {
                    name.push('-');
                }
                name.push(c.to_ascii_lowercase());
            }
            name
        }
    };
    let name = current_name(&name).to_owned();
    let is_known = is_property(&name) || COMPUTED.contains(&name.as_str());
    is_known.then_some(name)
}

/// The value of a property, also if only its shorthand was given.
fn find(list: &[DeclarationText], name: &str) -> Option<DeclarationText> {
    let parts = |value: &str| -> Option<Vec<String>> {
        let is_simple = !value.contains(['(', '"', ',']);
        is_simple.then(|| value.split(' ').map(str::to_owned).collect())
    };
    if let Some(known) = find_sided(list, name) {
        return Some(known);
    }
    let (shorthand, index) = match name {
        "overflow-x" => ("overflow", 0),
        "overflow-y" => ("overflow", 1),
        "row-gap" => ("gap", 0),
        "column-gap" => ("gap", 1),
        "overflow" if list.iter().all(|d| d.name != name) => {
            let [x, y] = ["overflow-x", "overflow-y"].map(|part| list.iter().find(|d| d.name == part));
            let (x, y) = x.zip(y).filter(|(x, y)| x.important == y.important)?;
            // One value for both has to be all there is for some.
            let value = value_text(name, &format!("{} {}", x.value, y.value));
            let value = value.or_else(|| (x.value == y.value).then(|| x.value.clone()))?;
            return Some(DeclarationText { name: name.to_owned(), value, important: x.important });
        }
        _ => return None,
    };
    let known = list.iter().find(|d| d.name == shorthand)?;
    let values = parts(&known.value)?;
    Some(DeclarationText { value: values.get(index).or(values.first())?.clone(), ..known.clone() })
}

impl Declaration {
    fn node(&self, cx: &Cx) -> Option<NodeId> {
        cx.node_of(self.element)
    }

    fn list(&self, cx: &Cx) -> Rc<[DeclarationText]> {
        if let Some(state) = cx.state_of::<RuleObject>(self.element) {
            return state.rule.declarations.borrow().as_slice().into();
        }
        let Some(node) = self.node(cx) else { return Rc::new([]) };
        let document = cx.world.document.borrow();
        let text = document.element(node).and_then(|element| element.style_attribute()).unwrap_or("");
        let mut read = self.read.borrow_mut();
        if read.0 != text {
            let css = if is_quirky(&document, node) { without_quirks(text) } else { text.into() };
            *read = (text.to_owned(), declaration_texts(&css).into());
        }
        read.1.clone()
    }

    fn names(&self, cx: &Cx) -> Vec<String> {
        if self.computed.is_none() {
            return declared_names(&self.list(cx));
        }
        let Some(node) = self.node(cx).filter(|_| !self.is_of_nothing()) else { return Vec::new() };
        if cx.view_of(node).computed_value(node, None, "display").is_none() {
            return Vec::new();
        }
        let custom = cx.view_of(node).custom_properties(node);
        COMPUTED.iter().map(|name| (*name).to_owned()).chain(custom).collect()
    }

    fn value(&self, cx: &Cx, name: &str) -> String {
        match &self.computed {
            None => find(&self.list(cx), name).map(|d| d.value).unwrap_or_default(),
            Some(pseudo) => {
                crate::svg::smil::catch_up(&cx.world);
                let node = self.node(cx).filter(|_| !self.is_of_nothing());
                let value = node.and_then(|n| cx.view_of(n).computed_value(n, pseudo.as_deref(), name));
                value.unwrap_or_default()
            }
        }
    }

    /// Whether these are the values of a pseudo-element that does not exist.
    fn is_of_nothing(&self) -> bool {
        matches!(&self.computed, Some(Some(pseudo)) if pseudo.is_empty())
    }

    pub(super) fn is_computed(&self) -> bool {
        self.computed.is_some()
    }

    pub(super) fn map_names(&self, cx: &Cx) -> Vec<String> {
        if self.is_computed() && self.connected_node(cx).is_none() {
            return Vec::new();
        }
        self.names(cx)
    }

    fn connected_node(&self, cx: &Cx) -> Option<NodeId> {
        self.node(cx).filter(|node| cx.world.document.borrow().is_connected(*node))
    }

    /// Maps distinguish an absent entry from a present, empty custom property.
    /// Keep percentages and `auto` as computed values, before layout.
    pub(super) fn map_value(&self, cx: &Cx, name: &str) -> Option<String> {
        if self.is_computed() {
            let node = self.connected_node(cx)?;
            let view = cx.view_of(node);
            let text = view.computed_style_text(node, name)?;
            if text.is_empty()
                && name.starts_with("--")
                && !view.custom_properties(node).iter().any(|n| n == name)
            {
                return None;
            }
            return Some(text);
        }
        find(&self.list(cx), name)
            .filter(|entry| !name.starts_with("background-position") || !entry.value.is_empty())
            .map(|entry| entry.value)
    }

    pub(super) fn clear(&self, cx: &mut Cx) -> JsResult<()> {
        if self.is_computed() {
            return cx.throw("NoModificationAllowedError", "Computed styles cannot be changed");
        }
        if !self.list(cx).is_empty() {
            self.write(cx, &[]);
        }
        Ok(())
    }

    /// Sets a property, or removes it if the value is empty. Values that are
    /// not valid change nothing.
    pub(super) fn set(&self, cx: &mut Cx, name: &str, value: &str, important: bool) -> JsResult<()> {
        if self.computed.is_some() {
            return cx.throw("NoModificationAllowedError", "Computed styles cannot be changed");
        }
        let old = self.list(cx);
        let mut list = old.to_vec();
        if value.trim().is_empty() && !(name.starts_with("--") && !value.is_empty()) {
            remove_declaration(&mut list, name);
        } else {
            let rule = cx.state_of::<RuleObject>(self.element);
            let is_function = rule.as_ref().is_some_and(|rule| rule.is_function());
            let is_font_face = rule.is_some_and(|rule| rule.is_font_face());
            let is_lax = self.node(cx).is_some_and(|node| is_quirky(&cx.world.document.borrow(), node));
            let value = match is_function {
                // Nothing in there can be important.
                _ if important && (is_function || is_font_face) => None,
                _ if is_font_face => font_face_value_text(name, value),
                true => function_value_text(name, value),
                false if is_lax => value_text(name, &value_without_quirks(name, value)),
                false => value_text(name, value),
            };
            let Some(value) = value else { return Ok(()) };
            DeclarationText { name: name.to_owned(), value, important }.set_in(&mut list);
        }
        if *list != *old {
            self.write(cx, &list);
        }
        Ok(())
    }

    fn write(&self, cx: &mut Cx, list: &[DeclarationText]) {
        if let Some(state) = cx.state_of::<RuleObject>(self.element) {
            state.set(cx, list.to_vec());
            return;
        }
        if let Some(node) = self.node(cx) {
            let outer = cx.world.is_styling.replace(true);
            let text = write_declarations(list);
            mutation::set_attr(cx, node, "style", &text);
            // Custom properties can have values that read differently in a list.
            if list.iter().all(|known| !known.name.starts_with("--") || is_simple(known)) {
                *self.read.borrow_mut() = (text, list.into());
            }
            cx.world.is_styling.set(outer);
        }
    }
}

/// Whether a custom property is the same when it is read again.
fn is_simple(known: &DeclarationText) -> bool {
    let is_word = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
    let mut depth = 0;
    let is_balanced = known.value.chars().all(|c| {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ => {}
        }
        depth >= 0 && (is_word(c) || matches!(c, '(' | ')' | ' ' | ',' | '.' | '%' | '#' | '+'))
    });
    let is_trimmed = !known.value.is_empty() && known.value.trim().len() == known.value.len();
    is_balanced && depth == 0 && is_trimmed && known.name.chars().all(is_word)
}

/// Whether the document of an element is in quirks mode, where styles can leave
/// out some units.
fn is_quirky(document: &Document, node: NodeId) -> bool {
    document.kind(node).mode == Mode::Quirks
}

/// What the `style` attribute of an element says about a property.
pub fn inline_value(cx: &Cx, element: NodeId, property: &str) -> Option<String> {
    let document = cx.world.document.borrow();
    let text = document.element(element)?.style_attribute()?;
    let css = if is_quirky(&document, element) { without_quirks(text) } else { text.into() };
    let list = declaration_texts(&css);
    find(&list, property).map(|known| known.value)
}

/// Sets some properties in the `style` attribute of an element at once.
pub fn set_inline(cx: &mut Cx, element: Value, values: &[(String, String)]) -> JsResult<()> {
    let style = Declaration::new(element, None);
    let old = style.list(cx);
    let mut list = old.to_vec();
    for (name, value) in values {
        let new = DeclarationText { name: name.clone(), value: value.clone(), important: false };
        remove_declaration(&mut list, name);
        list.push(new);
    }
    if *list != *old {
        style.write(cx, &list);
    }
    Ok(())
}

fn name_argument(cx: &mut Cx) -> JsResult<String> {
    let name = cx.string(0)?;
    Ok(if name.starts_with("--") { name } else { current_name(&name.to_ascii_lowercase()).to_owned() })
}

/// <https://drafts.csswg.org/css-anchor-position/#om-position-try>
pub const POSITION_TRY_DESCRIPTORS: Interface = interface("CSSPositionTryDescriptors")
    .extends("CSSStyleDeclaration")
    .class(|| Rc::<Properties>::default());

/// <https://drafts.csswg.org/css-mixins-1/#cssfunctiondescriptors>
pub const FUNCTION_DESCRIPTORS: Interface = interface("CSSFunctionDescriptors")
    .extends("CSSStyleDeclaration")
    .class(|| Rc::<Properties>::default())
    .members(&[Attr(
        "result",
        |cx| {
            let value = cx.state::<Declaration>()?.value(cx, "result");
            cx.new_string(&value)
        },
        |cx| {
            let text = cx.string_not_null(0)?;
            cx.state::<Declaration>()?.set(cx, "result", &text, false)?;
            Ok(Value::Undefined)
        },
    )]);

macro_rules! descriptor {
    ($attribute:literal, $name:literal) => {
        Attr(
            $attribute,
            |cx| {
                let value = cx.state::<Declaration>()?.value(cx, $name);
                cx.new_string(&value)
            },
            |cx| {
                let text = cx.string_not_null(0)?;
                cx.state::<Declaration>()?.set(cx, $name, &text, false)?;
                Ok(Value::Undefined)
            },
        )
    };
}

/// <https://drafts.csswg.org/css-fonts/#om-fontface>, without those that are
/// also the names of properties.
pub const FONT_FACE_DESCRIPTORS: Interface = interface("CSSFontFaceDescriptors")
    .extends("CSSStyleDeclaration")
    .class(|| Rc::<Properties>::default())
    .members(&[
        descriptor!("src", "src"),
        descriptor!("unicodeRange", "unicode-range"),
        descriptor!("unicode-range", "unicode-range"),
        descriptor!("fontNamedInstance", "font-named-instance"),
        descriptor!("font-named-instance", "font-named-instance"),
        descriptor!("fontDisplay", "font-display"),
        descriptor!("font-display", "font-display"),
        descriptor!("ascentOverride", "ascent-override"),
        descriptor!("ascent-override", "ascent-override"),
        descriptor!("descentOverride", "descent-override"),
        descriptor!("descent-override", "descent-override"),
        descriptor!("lineGapOverride", "line-gap-override"),
        descriptor!("line-gap-override", "line-gap-override"),
        descriptor!("sizeAdjust", "size-adjust"),
        descriptor!("size-adjust", "size-adjust"),
    ]);

pub const STYLE_DECLARATION: Interface = interface("CSSStyleDeclaration")
    .aliases(&["CSSStyleProperties"])
    .class(|| Rc::<Properties>::default())
    .members(&[
        Attr(
            "cssText",
            |cx| {
                let state = cx.state::<Declaration>()?;
                let text = if state.computed.is_some() {
                    String::new()
                } else {
                    write_declarations(&state.list(cx))
                };
                cx.new_string(&text)
            },
            |cx| {
                let (state, text) = (cx.state::<Declaration>()?, cx.string(0)?);
                if state.computed.is_some() {
                    return cx.throw("NoModificationAllowedError", "Computed styles cannot be changed");
                }
                let list = match cx.state_of::<RuleObject>(state.element) {
                    Some(rule) => rule.read(&text),
                    None if state
                        .node(cx)
                        .is_some_and(|node| is_quirky(&cx.world.document.borrow(), node)) =>
                    {
                        declaration_texts(&without_quirks(&text))
                    }
                    None => declaration_texts(&text),
                };
                state.write(cx, &list);
                Ok(Value::Undefined)
            },
        ),
        Get("length", |cx| Ok(cx.state::<Declaration>()?.names(cx).len().into())),
        Method("item", 1, |cx| {
            let index = cx.ulong(0)?;
            let name = cx.state::<Declaration>()?.names(cx).into_iter().nth(index as usize);
            cx.new_string(&name.unwrap_or_default())
        }),
        Method("getPropertyValue", 1, |cx| {
            let name = name_argument(cx)?;
            let value = cx.state::<Declaration>()?.value(cx, &name);
            cx.new_string(&value)
        }),
        Method("getPropertyPriority", 1, |cx| {
            let (name, state) = (name_argument(cx)?, cx.state::<Declaration>()?);
            let is_important =
                state.computed.is_none() && find(&state.list(cx), &name).is_some_and(|d| d.important);
            cx.new_string(if is_important { "important" } else { "" })
        }),
        Method("setProperty", 2, |cx| {
            let (name, value) = (name_argument(cx)?, cx.string_not_null(1)?);
            let priority = if cx.has(2) { cx.string_not_null(2)? } else { String::new() };
            let is_important = priority.eq_ignore_ascii_case("important");
            if is_important || priority.is_empty() {
                cx.state::<Declaration>()?.set(cx, &name, &value, is_important)?;
            }
            Ok(Value::Undefined)
        }),
        Method("removeProperty", 1, |cx| {
            let (name, state) = (name_argument(cx)?, cx.state::<Declaration>()?);
            let old = state.value(cx, &name);
            state.set(cx, &name, "", false)?;
            cx.new_string(&old)
        }),
        Get("parentRule", |cx| {
            let owner = cx.state::<Declaration>()?.element;
            Ok(if cx.is(owner, "CSSRule") { owner } else { Value::Null })
        }),
        ArrayLike,
    ]);

/// The properties by their names, such as `style.backgroundColor`.
#[derive(Default)]
struct Properties {
    /// What the names that scripts used stand for, if that is anything.
    names: RefCell<FastMap<JsString, Option<Rc<str>>>>,
}

/// Scripts can make up any number of names.
const MOST_NAMES: usize = 1024;

impl Properties {
    fn named(&self, vm: &Vm, key: PropertyKey) -> Option<Rc<str>> {
        let key = vm.key_name(key);
        if let Some(known) = self.names.borrow().get(&key) {
            return known.clone();
        }
        let name: Option<Rc<str>> = property_for(&String::from(&key)).map(Into::into);
        let mut names = self.names.borrow_mut();
        if names.len() >= MOST_NAMES {
            names.clear();
        }
        names.insert(key, name.clone());
        name
    }
}

fn open(vm: &mut Vm, object: ObjectId) -> Option<(Cx<'_>, Rc<Declaration>)> {
    let world = world_of(vm)?;
    let mut cx = Cx::new(vm, &world);
    cx.this = object.into();
    let state = cx.state_of::<Declaration>(cx.this)?;
    Some((cx, state))
}

impl HostClass for Properties {
    fn get(&self, vm: &mut Vm, object: ObjectId, key: PropertyKey) -> JsResult<Option<(Value, Flags)>> {
        if vm.is_symbol(key) {
            return Ok(None);
        }
        let name = self.named(vm, key);
        let Some((mut cx, state)) = open(vm, object) else { return Ok(None) };
        if let PropertyKey::Index(index) = key {
            let name = state.names(&cx).into_iter().nth(index as usize);
            return Ok(name.map(|n| (cx.vm.new_string(&n), Flags::ALL)));
        }
        let Some(name) = name.filter(|_| !is_inherited(cx.vm, object, key)) else {
            return Ok(None);
        };
        let value = state.value(&cx, &name);
        Ok(Some((cx.new_string(&value)?, Flags::ALL)))
    }

    fn set(&self, vm: &mut Vm, object: ObjectId, key: PropertyKey, value: Value) -> JsResult<Option<bool>> {
        if vm.is_symbol(key) || is_inherited(vm, object, key) {
            return Ok(None);
        }
        let Some(name) = self.named(vm, key) else { return Ok(None) };
        let Some((mut cx, state)) = open(vm, object) else { return Ok(None) };
        let value = if value == Value::Null { String::new() } else { cx.text(value)? };
        crate::html::custom_elements::property_change(&mut cx, |cx| state.set(cx, &name, &value, false))?;
        Ok(Some(true))
    }

    fn keys(&self, vm: &mut Vm, object: ObjectId) -> JsResult<Vec<PropertyKey>> {
        let Some((cx, state)) = open(vm, object) else { return Ok(Vec::new()) };
        let count = state.names(&cx).len();
        Ok((0..count as u32).map(PropertyKey::Index).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attributes_stand_for_properties() {
        assert_eq!(property_for("backgroundColor").as_deref(), Some("background-color"));
        assert_eq!(property_for("cssFloat").as_deref(), Some("float"));
        assert_eq!(property_for("margin-top").as_deref(), Some("margin-top"));
        assert_eq!(property_for("setProperty"), None);
    }

    #[test]
    fn sides_come_from_their_shorthand() {
        let list = declaration_texts("margin: 1px 2px 3px; overflow: hidden");
        let value = |name| find(&list, name).map(|d| d.value);
        assert_eq!(value("margin-top").as_deref(), Some("1px"));
        assert_eq!(value("margin-bottom").as_deref(), Some("3px"));
        assert_eq!(value("margin-left").as_deref(), Some("2px"));
        assert_eq!(value("overflow-y").as_deref(), Some("hidden"));
        assert_eq!(value("padding-top"), None);
    }
}
