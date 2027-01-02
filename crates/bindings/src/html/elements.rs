//! The interfaces of elements:
//! <https://html.spec.whatwg.org/multipage/dom.html#elements-in-the-dom>

use super::overlays::{self, popover};
use super::trusted_types::{self, Kind};
use super::{activation, custom_elements, factories, files, focus, forms, handlers, navigable};
use crate::cssom::{declaration, sheets, view};
use crate::dom::{collection, element, mutation, node, shadow, token_list};
use crate::embedder::Rect;
use crate::webidl::Member::{self, Attr, Const, Get, Method, Reflect, Static};
use crate::webidl::Reflect::{
    Bool, Clamped, Double, EmptyStr, Enum, Long, NonNegative, NullableEnum, NullableStr, Positive, Str,
    ULong, Url,
};
use crate::webidl::{self, Cx, Interface, interface};
use spook_dom::forms::gauge::Gauge;
use spook_dom::{Document, Element, NodeData, NodeId};
use spook_js::{JsResult, Value};

/// <https://html.spec.whatwg.org/multipage/indices.html#element-interfaces>
pub fn interface_name(name: &str) -> &'static str {
    match name {
        "a" => "HTMLAnchorElement",
        "area" => "HTMLAreaElement",
        "audio" => "HTMLAudioElement",
        "base" => "HTMLBaseElement",
        "body" => "HTMLBodyElement",
        "br" => "HTMLBRElement",
        "button" => "HTMLButtonElement",
        "canvas" => "HTMLCanvasElement",
        "caption" => "HTMLTableCaptionElement",
        "col" | "colgroup" => "HTMLTableColElement",
        "data" => "HTMLDataElement",
        "datalist" => "HTMLDataListElement",
        "del" | "ins" => "HTMLModElement",
        "details" => "HTMLDetailsElement",
        "dialog" => "HTMLDialogElement",
        "dir" => "HTMLDirectoryElement",
        "div" => "HTMLDivElement",
        "dl" => "HTMLDListElement",
        "embed" => "HTMLEmbedElement",
        "fieldset" => "HTMLFieldSetElement",
        "font" => "HTMLFontElement",
        "form" => "HTMLFormElement",
        "frame" => "HTMLFrameElement",
        "frameset" => "HTMLFrameSetElement",
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => "HTMLHeadingElement",
        "head" => "HTMLHeadElement",
        "hr" => "HTMLHRElement",
        "html" => "HTMLHtmlElement",
        "iframe" => "HTMLIFrameElement",
        "img" => "HTMLImageElement",
        "input" => "HTMLInputElement",
        "label" => "HTMLLabelElement",
        "legend" => "HTMLLegendElement",
        "li" => "HTMLLIElement",
        "link" => "HTMLLinkElement",
        "listing" | "pre" | "xmp" => "HTMLPreElement",
        "map" => "HTMLMapElement",
        "marquee" => "HTMLMarqueeElement",
        "menu" => "HTMLMenuElement",
        "meta" => "HTMLMetaElement",
        "meter" => "HTMLMeterElement",
        "object" => "HTMLObjectElement",
        "ol" => "HTMLOListElement",
        "optgroup" => "HTMLOptGroupElement",
        "option" => "HTMLOptionElement",
        "output" => "HTMLOutputElement",
        "p" => "HTMLParagraphElement",
        "param" => "HTMLParamElement",
        "picture" => "HTMLPictureElement",
        "progress" => "HTMLProgressElement",
        "blockquote" | "q" => "HTMLQuoteElement",
        "script" => "HTMLScriptElement",
        "select" => "HTMLSelectElement",
        "selectedcontent" => "HTMLSelectedContentElement",
        "slot" => "HTMLSlotElement",
        "source" => "HTMLSourceElement",
        "span" => "HTMLSpanElement",
        "style" => "HTMLStyleElement",
        "table" => "HTMLTableElement",
        "tbody" | "tfoot" | "thead" => "HTMLTableSectionElement",
        "td" | "th" => "HTMLTableCellElement",
        "template" => "HTMLTemplateElement",
        "textarea" => "HTMLTextAreaElement",
        "time" => "HTMLTimeElement",
        "title" => "HTMLTitleElement",
        "tr" => "HTMLTableRowElement",
        "track" => "HTMLTrackElement",
        "ul" => "HTMLUListElement",
        "video" => "HTMLVideoElement",
        "abbr" | "acronym" | "address" | "article" | "aside" | "b" | "basefont" | "bdi" | "bdo" | "big"
        | "center" | "cite" | "code" | "dd" | "dfn" | "dt" | "em" | "figcaption" | "figure" | "footer"
        | "header" | "hgroup" | "i" | "kbd" | "main" | "mark" | "nav" | "nobr" | "noembed" | "noframes"
        | "noscript" | "plaintext" | "rb" | "rp" | "rt" | "rtc" | "ruby" | "s" | "samp" | "search"
        | "section" | "small" | "strike" | "strong" | "sub" | "summary" | "sup" | "tt" | "u" | "var"
        | "wbr" => "HTMLElement",
        _ => "HTMLUnknownElement",
    }
}

/// Members that HTML, SVG and MathML elements have.
pub const COMMON: &[Member] = &[
    Get("dataset", super::dataset::dataset),
    Attr(
        "nonce",
        |cx| {
            let node = cx.this_node()?;
            let nonce = cx.world.document.borrow().element(node).map(|e| e.nonce().to_owned());
            cx.new_string(&nonce.unwrap_or_default())
        },
        |cx| {
            let (node, nonce) = (cx.this_node()?, cx.string(0)?);
            if let Some(element) = cx.world.document.borrow_mut().element_mut(node) {
                element.extra_mut().nonce = Some(nonce);
            }
            Ok(Value::Undefined)
        },
    ),
    Reflect("autofocus", "autofocus", Bool),
    Attr("tabIndex", focus::tab_index, |cx| {
        let (node, index) = (cx.this_node()?, cx.long(0)?);
        mutation::set_attr(cx, node, "tabindex", &index.to_string());
        Ok(Value::Undefined)
    }),
    Method("focus", 0, focus::focus),
    Method("blur", 0, focus::blur),
    Attr("style", declaration::inline_style, |cx| {
        let (node, text) = (cx.this_node()?, cx.string(0)?);
        mutation::set_attr(cx, node, "style", &text);
        Ok(Value::Undefined)
    }),
    Get("attributeStyleMap", crate::cssom::typed::inline_style_map),
];

pub const fn html(name: &'static str, members: &'static [Member]) -> Interface {
    interface(name).extends("HTMLElement").constructor(0, custom_elements::construct).members(members)
}

pub const HTML_ELEMENT: Interface = interface("HTMLElement")
    .extends("Element")
    .constructor(0, custom_elements::construct)
    .members(&[
        Reflect("title", "title", Str),
        Reflect("lang", "lang", Str),
        Reflect("htmlCustomElementRegistry", "customelementregistry", Str),
        Attr(
            "translate",
            |cx| {
                let node = cx.this_node()?;
                let document = cx.world.document.borrow();
                let value = std::iter::once(node)
                    .chain(document.ancestors(node))
                    .filter_map(|n| document.element(n)?.attr("translate"))
                    .find_map(|v| match v.to_ascii_lowercase().as_str() {
                        "" | "yes" => Some(true),
                        "no" => Some(false),
                        _ => None,
                    });
                Ok(value.unwrap_or(true).into())
            },
            |cx| set_word(cx, "translate", ["no", "yes"]),
        ),
        Reflect("dir", "dir", Enum(&["ltr", "rtl", "auto"], "", "")),
        Attr(
            "hidden",
            |cx| {
                let value = element::with(cx, |e| e.attr("hidden").map(str::to_ascii_lowercase))?;
                if value.as_deref() == Some("until-found") {
                    return cx.new_string("until-found");
                }
                Ok(value.is_some().into())
            },
            |cx| {
                let node = cx.this_node()?;
                let value = cx.arg(0);
                let text = if let Value::String(_) = value { cx.text(value)? } else { String::new() };
                if text.eq_ignore_ascii_case("until-found") {
                    mutation::set_attr(cx, node, "hidden", "until-found");
                } else if cx.vm.to_boolean(value) {
                    mutation::set_attr(cx, node, "hidden", "");
                } else {
                    mutation::remove_attr(cx, node, "hidden");
                }
                Ok(Value::Undefined)
            },
        ),
        Reflect("inert", "inert", Bool),
        Method("click", 0, |cx| {
            let node = cx.this_node()?;
            activation::click(cx, node);
            Ok(Value::Undefined)
        }),
        Reflect("accessKey", "accesskey", Str),
        Get("accessKeyLabel", |cx| {
            let label = element::with(cx, |element| element.access_key_label())?;
            cx.new_string(&label)
        }),
        Attr(
            "draggable",
            |cx| {
                Ok(element::with(cx, |e| match e.attr("draggable") {
                    Some(v) if v.eq_ignore_ascii_case("true") => true,
                    Some(v) if v.eq_ignore_ascii_case("false") => false,
                    _ => e.name == "img" || (e.name == "a" && e.link().is_some()),
                })?
                .into())
            },
            |cx| set_word(cx, "draggable", ["false", "true"]),
        ),
        Attr("spellcheck", spellcheck, |cx| set_word(cx, "spellcheck", ["false", "true"])),
        Attr("autocorrect", autocorrect, |cx| set_word(cx, "autocorrect", ["off", "on"])),
        Attr(
            "writingSuggestions",
            |cx| {
                let mut node = cx.this_node()?;
                let enabled = {
                    let document = cx.world.document.borrow();
                    loop {
                        let Some(element) = document.element(node) else { break true };
                        // Only a missing attribute inherits; even invalid values enable suggestions.
                        if let Some(value) = element.attr("writingsuggestions") {
                            break !value.eq_ignore_ascii_case("false");
                        }
                        let Some(parent) = document.parent(node) else { break true };
                        node = parent;
                    }
                };
                cx.new_string(if enabled { "true" } else { "false" })
            },
            |cx| {
                let (node, value) = (cx.this_node()?, cx.string(0)?);
                mutation::set_attr(cx, node, "writingsuggestions", &value);
                Ok(Value::Undefined)
            },
        ),
        Attr("autocapitalize", autocapitalize, |cx| super::reflect::set(cx, "autocapitalize", Str)),
        Attr("innerText", inner_text, |cx| {
            let (node, text) = (cx.this_node()?, cx.string_not_null(0)?);
            let fragment = lines(cx, node, &text);
            mutation::replace_all(cx, node, Some(fragment));
            Ok(Value::Undefined)
        }),
        Attr("outerText", inner_text, |cx| {
            let (node, text) = (cx.this_node()?, cx.string_not_null(0)?);
            let parent = cx.world.document.borrow().parent(node);
            let Some(parent) = parent else {
                return cx.throw("NoModificationAllowedError", "The element has no parent");
            };
            let (previous, next) = {
                let document = cx.world.document.borrow();
                (document.previous_sibling(node), document.next_sibling(node))
            };
            let fragment = lines(cx, node, &text);
            if text.is_empty() {
                let empty = mutation::create_in(cx, node, NodeData::Text(String::new()));
                cx.world.document.borrow_mut().append(fragment, empty);
            }
            mutation::replace(cx, parent, fragment, node)?;
            let last = next.and_then(|next| cx.world.document.borrow().previous_sibling(next));
            for start in [last, previous].into_iter().flatten() {
                merge_with_next(cx, start)?;
            }
            Ok(Value::Undefined)
        }),
        Method("attachInternals", 0, custom_elements::attach_internals),
        Attr("popover", popover::get, |cx| super::reflect::set(cx, "popover", NullableStr)),
        Method("showPopover", 0, popover::show_method),
        Method("hidePopover", 0, popover::hide_method),
        Method("togglePopover", 0, popover::toggle_method),
        Attr(
            "contentEditable",
            |cx| {
                let value = element::with(cx, |e| e.attr("contenteditable").map(str::to_ascii_lowercase))?;
                cx.new_string(match value.as_deref() {
                    Some("" | "true") => "true",
                    Some("false") => "false",
                    Some("plaintext-only") => "plaintext-only",
                    _ => "inherit",
                })
            },
            |cx| {
                let (node, value) = (cx.this_node()?, cx.string(0)?.to_ascii_lowercase());
                match value.as_str() {
                    "inherit" => mutation::remove_attr(cx, node, "contenteditable"),
                    "true" | "false" | "plaintext-only" => {
                        mutation::set_attr(cx, node, "contenteditable", &value);
                    }
                    _ => return cx.throw("SyntaxError", "There is no such value"),
                }
                Ok(Value::Undefined)
            },
        ),
        Get("isContentEditable", |cx| {
            let node = cx.this_node()?;
            Ok(is_editable(&cx.world.document.borrow(), node).into())
        }),
        Reflect(
            "enterKeyHint",
            "enterkeyhint",
            Enum(&["enter", "done", "go", "next", "previous", "search", "send"], "", ""),
        ),
        Reflect(
            "inputMode",
            "inputmode",
            Enum(&["none", "text", "tel", "url", "email", "numeric", "decimal", "search"], "", ""),
        ),
    ])
    .mixins(&[COMMON, handlers::GLOBAL_HANDLERS, view::HTML_GEOMETRY]);

pub fn is_editable(document: &Document, node: NodeId) -> bool {
    let set = std::iter::once(node)
        .chain(document.ancestors(node))
        .find_map(|n| document.element(n)?.attr("contenteditable"));
    set.is_some_and(|v| !v.eq_ignore_ascii_case("false"))
}

/// What the form of a control says for all of them.
/// <https://html.spec.whatwg.org/multipage/forms.html#category-autocapitalize>
fn attr_of_form<'a>(document: &'a Document, node: NodeId, name: &str) -> Option<&'a str> {
    let inherits = matches!(
        document.element(node)?.name.as_str(),
        "button" | "fieldset" | "input" | "output" | "select" | "textarea"
    );
    if inherits { document.element(forms::owner(document, node)?)?.attr(name) } else { None }
}

/// <https://html.spec.whatwg.org/multipage/interaction.html#dom-autocapitalize>
fn autocapitalize(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    let word = {
        let document = cx.world.document.borrow();
        let own = document.element(node).and_then(|e| e.attr("autocapitalize")).filter(|v| !v.is_empty());
        let value = own.or_else(|| attr_of_form(&document, node, "autocapitalize")).unwrap_or("");
        match value.to_ascii_lowercase().as_str() {
            "" => "",
            "off" | "none" => "none",
            "words" => "words",
            "characters" => "characters",
            _ => "sentences",
        }
    };
    cx.new_string(word)
}

/// <https://html.spec.whatwg.org/multipage/interaction.html#autocorrection>
fn autocorrect(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    let document = cx.world.document.borrow();
    let element = document.element(node).unwrap();
    if element.is_html("input") && matches!(element.input_type(), "password" | "email" | "url") {
        return Ok(Value::FALSE);
    }
    let value = element.attr("autocorrect").or_else(|| attr_of_form(&document, node, "autocorrect"));
    Ok(value.is_none_or(|v| !v.eq_ignore_ascii_case("off")).into())
}

/// The reflected preference is separate from eligibility for checking text.
/// <https://html.spec.whatwg.org/multipage/interaction.html#dom-spellcheck>
fn spellcheck(cx: &mut Cx) -> JsResult {
    let mut node = cx.this_node()?;
    let document = cx.world.document.borrow();
    while let Some(element) = document.element(node) {
        match element.attr("spellcheck") {
            Some(v) if v.is_empty() || v.eq_ignore_ascii_case("true") => return Ok(Value::TRUE),
            Some(v) if v.eq_ignore_ascii_case("false") => return Ok(Value::FALSE),
            _ => {}
        }
        if element.is_html("input") {
            return Ok(matches!(element.input_type(), "text" | "search").into());
        }
        if element.is_html("textarea") || document.is_editing_host(node) {
            return Ok(Value::TRUE);
        }
        let Some(parent) = document.parent(node) else { break };
        node = parent;
    }
    Ok(Value::TRUE)
}

fn set_word(cx: &mut Cx, attribute: &str, words: [&str; 2]) -> JsResult {
    let node = cx.this_node()?;
    let word = words[usize::from(cx.bool(0))];
    mutation::set_attr(cx, node, attribute, word);
    Ok(Value::Undefined)
}

/// Takes the text right after a text into it.
/// <https://html.spec.whatwg.org/multipage/dom.html#merge-with-the-next-text-node>
fn merge_with_next(cx: &mut Cx, node: NodeId) -> JsResult<()> {
    let next = {
        let document = cx.world.document.borrow();
        let is_text = |node: &NodeId| matches!(document.data(*node), Some(NodeData::Text(_)));
        Some(node).filter(is_text).and_then(|node| document.next_sibling(node)).filter(is_text)
    };
    let Some(next) = next else { return Ok(()) };
    let own = mutation::character_data(cx, node).unwrap_or_default();
    let text = mutation::character_data(cx, next).unwrap_or_default();
    mutation::replace_data(cx, node, crate::dom::text::length(&own), 0, &text)?;
    mutation::remove(cx, next, true);
    Ok(())
}

/// Text with a `<br>` for each line break.
fn lines(cx: &mut Cx, like: NodeId, text: &str) -> NodeId {
    let fragment = mutation::create_in(cx, like, NodeData::Fragment);
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    for (index, line) in text.split('\n').enumerate() {
        if index > 0 {
            let br = mutation::create_in(cx, like, NodeData::Element(Element::new("br", Vec::new())));
            cx.world.document.borrow_mut().append(fragment, br);
        }
        if !line.is_empty() {
            let node = mutation::create_in(cx, like, NodeData::Text(line.to_owned()));
            cx.world.document.borrow_mut().append(fragment, node);
        }
    }
    fragment
}

/// Changes the case of text as `text-transform` says. `before` is the text in
/// front of it.
fn transformed(text: String, transform: &str, before: &str) -> String {
    if transform.contains("uppercase") {
        return text.to_uppercase();
    }
    if transform.contains("lowercase") {
        return text.to_lowercase();
    }
    if !transform.contains("capitalize") {
        return text;
    }
    let mut in_word = before.ends_with(char::is_alphanumeric);
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if in_word {
            out.push(c)
        } else {
            out.extend(c.to_uppercase())
        }
        // An apostrophe does not end a word.
        in_word = c.is_alphanumeric() || (in_word && matches!(c, '\'' | '’'));
    }
    out
}

/// Text as it is read, without the white space that does not show.
#[derive(Default)]
struct Reading {
    text: String,
    /// Line breaks that are only needed if text follows.
    breaks: usize,
    /// Whether something is on this line already that spaces can follow.
    has_begun: bool,
    /// Whether the text ends with a space that goes away at the end of a line.
    is_loose: bool,
}

impl Reading {
    fn end_line(&mut self) {
        if std::mem::take(&mut self.is_loose) {
            self.text.pop();
        }
        self.has_begun = false;
    }

    /// Something other than text, before or after which spaces stay.
    fn pass_box(&mut self, has_begun: bool) {
        (self.has_begun, self.is_loose) = (has_begun, false);
    }

    /// `collapse` is the value of `white-space-collapse`.
    fn add(&mut self, text: &str, collapse: &str, transform: &str) {
        let mut words = String::with_capacity(text.len());
        let (keeps_spaces, keeps_breaks) = match collapse {
            "preserve" | "break-spaces" => (true, true),
            "preserve-breaks" => (false, true),
            "preserve-spaces" => (true, false),
            _ => (false, false),
        };
        for c in text.chars() {
            let is_kept = if c == '\n' { keeps_breaks } else { keeps_spaces };
            if !c.is_ascii_whitespace() {
                words.push(c);
                self.pass_box(true);
            } else if is_kept {
                if c == '\n' && std::mem::take(&mut self.is_loose) && words.pop().is_none() {
                    self.text.pop();
                }
                words.push(c);
                self.pass_box(c != '\n');
            } else if keeps_spaces {
                words.push(' ');
                self.pass_box(true);
            } else if self.has_begun && !self.is_loose {
                words.push(' ');
                self.is_loose = true;
            }
        }
        if words.is_empty() {
            return;
        }
        let breaks = std::mem::take(&mut self.breaks);
        if !self.text.is_empty() {
            self.text.extend(std::iter::repeat_n('\n', breaks));
        }
        let words = transformed(words, transform, &self.text);
        self.text.push_str(&words);
    }
}

/// <https://html.spec.whatwg.org/multipage/dom.html#the-innertext-idl-attribute>
fn inner_text(cx: &mut Cx) -> JsResult {
    let root = cx.this_node()?;
    let style = |cx: &Cx, node, property: &str| cx.view_of(node).computed_value(node, None, property);
    if !super::is_shown(cx, root) || style(cx, root, "display").as_deref().is_none_or(|d| d == "none") {
        let text = cx.world.document.borrow().text_content(root);
        return cx.new_string(&text);
    }
    let is_skipped = |cx: &Cx, node| {
        let style = cx.view_of(node).layout_style(node);
        style.is_some_and(|style| style.skips_content() || style.is_far())
    };
    let around: Vec<NodeId> = cx.world.document.borrow().flat_ancestors(root).collect();
    if around.into_iter().any(|node| is_skipped(cx, node)) {
        return cx.new_string("");
    }
    enum Work {
        Enter(NodeId),
        Break(usize),
        /// The end of a box that is in a line.
        Leave,
    }
    let mut out = Reading::default();
    let children = |cx: &Cx, node| -> Vec<Work> {
        let own = cx.view_of(node).layout_style(node);
        let document = cx.world.document.borrow();
        let shows = |child: &NodeId| !own.as_ref().is_some_and(|own| own.folds_away(&document, *child));
        let children: Vec<_> = document.children(node).filter(shows).map(Work::Enter).collect();
        children.into_iter().rev().collect()
    };
    let mut work = children(cx, root);
    while let Some(next) = work.pop() {
        let node = match next {
            Work::Enter(node) => node,
            Work::Break(count) => {
                out.end_line();
                out.breaks = out.breaks.max(count);
                continue;
            }
            Work::Leave => {
                out.end_line();
                out.pass_box(true);
                continue;
            }
        };
        let text = cx.world.document.borrow().text(node).map(str::to_owned);
        if let Some(text) = text {
            let parent = cx.world.document.borrow().parent_element(node).unwrap_or(root);
            if style(cx, parent, "visibility").is_some_and(|v| v != "visible")
                || cx.view_of(parent).hides(parent)
            {
                continue;
            }
            // Between cells and items, white space alone never shows.
            if text.bytes().all(|b| b.is_ascii_whitespace())
                && style(cx, parent, "display").is_some_and(|display| {
                    display != "table-cell"
                        && display != "table-caption"
                        && ["table", "inline-table", "flex", "inline-flex", "grid", "inline-grid"]
                            .iter()
                            .any(|kind| display.starts_with(kind))
                })
            {
                continue;
            }
            let collapse = style(cx, parent, "white-space-collapse").unwrap_or_default();
            let transform = style(cx, parent, "text-transform").unwrap_or_default();
            out.add(&text, &collapse, &transform);
            continue;
        }
        let name = super::html_name(cx, node);
        let Some(display) = style(cx, node, "display").filter(|d| d != "none") else { continue };
        if name == "br" {
            out.end_line();
            let breaks = std::mem::take(&mut out.breaks);
            let breaks = if out.text.is_empty() { 0 } else { breaks };
            out.text.extend(std::iter::repeat_n('\n', breaks + 1));
            continue;
        }
        let around = match display.as_str() {
            _ if name == "p" => 2,
            "block" | "flex" | "grid" | "table" | "list-item" | "table-caption" | "flow-root"
            | "table-row" => 1,
            _ => 0,
        };
        if around > 0 {
            out.end_line();
            out.breaks = out.breaks.max(around);
            work.push(Work::Break(around));
        } else if display.starts_with("inline-") {
            out.pass_box(false);
            work.push(Work::Leave);
        }
        if display == "table-cell" {
            out.end_line();
            if !out.text.is_empty() && !out.text.ends_with('\n') && out.breaks == 0 {
                out.text.push('\t');
            }
        }
        if !is_skipped(cx, node) {
            work.extend(children(cx, node));
        }
    }
    out.end_line();
    cx.new_string(&out.text)
}

pub const UNKNOWN: Interface = interface("HTMLUnknownElement").extends("HTMLElement");

// Links.

/// <https://html.spec.whatwg.org/multipage/links.html#htmlhyperlinkelementutils>
const LINK_ADDRESS: &[Member] = &[
    Attr("href", |cx| super::reflect::get(cx, "href", Url), |cx| super::reflect::set(cx, "href", Url)),
    Method("toString", 0, |cx| super::reflect::get(cx, "href", Url)),
];

/// <https://html.spec.whatwg.org/multipage/links.html#hyperlinkelementutils>
pub const LINK_PARTS: &[Member] = &[
    Get("origin", |cx| link_part(cx, "origin")),
    Attr("protocol", |cx| link_part(cx, "protocol"), |cx| set_link_part(cx, "protocol")),
    Attr("username", |cx| link_part(cx, "username"), |cx| set_link_part(cx, "username")),
    Attr("password", |cx| link_part(cx, "password"), |cx| set_link_part(cx, "password")),
    Attr("host", |cx| link_part(cx, "host"), |cx| set_link_part(cx, "host")),
    Attr("hostname", |cx| link_part(cx, "hostname"), |cx| set_link_part(cx, "hostname")),
    Attr("port", |cx| link_part(cx, "port"), |cx| set_link_part(cx, "port")),
    Attr("pathname", |cx| link_part(cx, "pathname"), |cx| set_link_part(cx, "pathname")),
    Attr("search", |cx| link_part(cx, "search"), |cx| set_link_part(cx, "search")),
    Attr("hash", |cx| link_part(cx, "hash"), |cx| set_link_part(cx, "hash")),
];

fn link_url(cx: &mut Cx) -> JsResult<(NodeId, Option<url::Url>)> {
    let node = cx.this_node()?;
    let address = crate::svg::animated::address(cx, node);
    let url = address.and_then(|href| cx.world.resolve(node, &href));
    Ok((node, url))
}

fn link_part(cx: &mut Cx, part: &str) -> JsResult {
    let (_, url) = link_url(cx)?;
    let text = match &url {
        Some(url) => crate::url_api::part(url, part),
        None if part == "protocol" => ":".to_owned(),
        None => String::new(),
    };
    cx.new_string(&text)
}

fn set_link_part(cx: &mut Cx, part: &str) -> JsResult {
    let ((node, url), value) = (link_url(cx)?, cx.string(0)?);
    if let Some(mut url) = url {
        crate::url_api::set_part(&mut url, part, &value);
        crate::svg::animated::set_address(cx, node, url.as_str());
    }
    Ok(Value::Undefined)
}

const REFERRER_POLICIES: &[&str] = &[
    "",
    "no-referrer",
    "no-referrer-when-downgrade",
    "same-origin",
    "origin",
    "strict-origin",
    "origin-when-cross-origin",
    "strict-origin-when-cross-origin",
    "unsafe-url",
];
pub const REFERRER_POLICY: Member =
    Reflect("referrerPolicy", "referrerpolicy", Enum(REFERRER_POLICIES, "", ""));
pub const CROSS_ORIGIN: Member =
    Reflect("crossOrigin", "crossorigin", NullableEnum(&["anonymous", "use-credentials"], "anonymous"));

/// <https://html.spec.whatwg.org/multipage/urls-and-fetching.html#blocking-attributes>
const BLOCKING: Member = Attr(
    "blocking",
    |cx| token_list::for_attribute(cx, "blocking", "blocking"),
    |cx| {
        let (node, value) = (cx.this_node()?, cx.string(0)?);
        mutation::set_attr(cx, node, "blocking", &value);
        Ok(Value::Undefined)
    },
);

pub const REL_LIST: Member = Attr(
    "relList",
    |cx| token_list::for_attribute(cx, "relList", "rel"),
    |cx| {
        let (node, value) = (cx.this_node()?, cx.string(0)?);
        mutation::set_attr(cx, node, "rel", &value);
        Ok(Value::Undefined)
    },
);

pub const ANCHOR: Interface = html(
    "HTMLAnchorElement",
    &[
        Reflect("target", "target", Str),
        Reflect("download", "download", Str),
        Reflect("ping", "ping", Str),
        Reflect("rel", "rel", Str),
        REL_LIST,
        Reflect("hreflang", "hreflang", Str),
        Reflect("type", "type", Str),
        Attr(
            "text",
            |cx| {
                let node = cx.this_node()?;
                let text = cx.world.document.borrow().text_content(node);
                cx.new_string(&text)
            },
            |cx| {
                let (node, text) = (cx.this_node()?, cx.string(0)?);
                mutation::set_text_content(cx, node, &text);
                Ok(Value::Undefined)
            },
        ),
        REFERRER_POLICY,
        Reflect("coords", "coords", Str),
        Reflect("charset", "charset", Str),
        Reflect("name", "name", Str),
        Reflect("rev", "rev", Str),
        Reflect("shape", "shape", Str),
    ],
)
.mixins(&[LINK_ADDRESS, LINK_PARTS]);

pub const AREA: Interface = html(
    "HTMLAreaElement",
    &[
        Reflect("alt", "alt", Str),
        Reflect("coords", "coords", Str),
        Reflect("shape", "shape", Str),
        Reflect("target", "target", Str),
        Reflect("download", "download", Str),
        Reflect("ping", "ping", Str),
        Reflect("rel", "rel", Str),
        REL_LIST,
        Reflect("hreflang", "hreflang", Str),
        Reflect("type", "type", Str),
        REFERRER_POLICY,
        Reflect("noHref", "nohref", Bool),
    ],
)
.mixins(&[LINK_ADDRESS, LINK_PARTS]);

/// What `<link as>` can say that something is for:
/// <https://html.spec.whatwg.org/multipage/semantics.html#dom-link-as>
const DESTINATIONS: &[&str] = &[
    "fetch",
    "audio",
    "document",
    "embed",
    "font",
    "image",
    "manifest",
    "object",
    "report",
    "script",
    "sharedworker",
    "style",
    "track",
    "video",
    "worker",
    "xslt",
];

pub const LINK: Interface = html(
    "HTMLLinkElement",
    &[
        BLOCKING,
        Reflect("href", "href", Url),
        CROSS_ORIGIN,
        Reflect("rel", "rel", Str),
        Reflect("as", "as", Enum(DESTINATIONS, "", "")),
        REL_LIST,
        Reflect("media", "media", Str),
        Reflect("integrity", "integrity", Str),
        Reflect("hreflang", "hreflang", Str),
        Reflect("type", "type", Str),
        Reflect("imageSrcset", "imagesrcset", Str),
        Reflect("imageSizes", "imagesizes", Str),
        REFERRER_POLICY,
        Reflect("disabled", "disabled", Bool),
        Reflect("fetchPriority", "fetchpriority", Enum(&["high", "low", "auto"], "auto", "auto")),
        Reflect("charset", "charset", Str),
        Reflect("rev", "rev", Str),
        Reflect("target", "target", Str),
        Get("sheet", sheets::of_element),
    ],
);

pub const SOURCE: Interface = html(
    "HTMLSourceElement",
    &[
        Reflect("src", "src", Url),
        Reflect("type", "type", Str),
        Reflect("srcset", "srcset", Str),
        Reflect("sizes", "sizes", Str),
        Reflect("media", "media", Str),
        Reflect("width", "width", ULong(0)),
        Reflect("height", "height", ULong(0)),
    ],
);

pub const TRACK: Interface = html(
    "HTMLTrackElement",
    &[
        Const("NONE", 0.0),
        Const("LOADING", 1.0),
        Const("LOADED", 2.0),
        Const("ERROR", 3.0),
        Reflect(
            "kind",
            "kind",
            Enum(&["subtitles", "captions", "descriptions", "chapters", "metadata"], "subtitles", "metadata"),
        ),
        Reflect("src", "src", Url),
        Reflect("srclang", "srclang", Str),
        Reflect("label", "label", Str),
        Reflect("default", "default", Bool),
        Get("readyState", super::media::tracks::ready_state),
        Get("track", super::media::tracks::track_of),
    ],
);

fn picture(cx: &mut Cx) -> JsResult<Option<crate::embedder::Picture>> {
    let node = cx.this_node()?;
    let has = |name| mutation::attr(cx, node, name).is_some_and(|value| !value.is_empty());
    if !has("src") && !has("srcset") && !super::loads::has_choice(cx, node) {
        return Ok(None);
    }
    // Asking for it now would be too early.
    if cx.world.window_for(node).is_some_and(|window| window.loads.is_planned(node)) {
        return Ok(Some(crate::embedder::Picture::Loading));
    }
    Ok(super::loads::image_source(cx, node).map(|source| cx.view().picture(&source)))
}

/// An image's size as shown, as its attributes say, or its own.
fn image_size(cx: &mut Cx, axis: usize) -> JsResult {
    let node = cx.this_node()?;
    if !cx.view_of(node).measured_boxes(node).is_empty() {
        return Ok(crate::cssom::observers::content_size(cx, node)[axis].round().into());
    }
    let set =
        mutation::attr(cx, node, ["width", "height"][axis]).and_then(|v| super::reflect::parse_integer(&v));
    match set {
        Some(size) if size >= 0 => Ok((size as f64).into()),
        _ => natural_size(cx, axis),
    }
}

fn natural_size(cx: &mut Cx, axis: usize) -> JsResult {
    let node = cx.this_node()?;
    let state = picture(cx)?;
    let size = cx.world.window_for(node).and_then(|window| {
        if window.loads.is_planned(node) {
            return None;
        }
        let source = super::loads::image_source(cx, node)?;
        let density = super::loads::density(cx, node);
        match state {
            Some(crate::embedder::Picture::Loaded(..)) => window.view.picture_size(&source, density),
            Some(crate::embedder::Picture::Loading) => {
                window.view.partial_picture_size(node, &source, density)
            }
            _ => None,
        }
    });
    Ok(size.map_or(0.0, |size| size[axis]).into())
}

/// <https://drafts.csswg.org/cssom-view/#dom-htmlimageelement-x>
fn corner(cx: &mut Cx, read: fn(Rect) -> f64) -> JsResult {
    let node = cx.this_node()?;
    let place = super::is_shown(cx, node).then(|| cx.view_of(node).unscrolled_box(node)).flatten();
    Ok(place.map_or(0.0, read).into())
}

fn set_number(cx: &mut Cx, attribute: &'static str) -> JsResult {
    super::reflect::set(cx, attribute, ULong(0))
}

pub const IMAGE: Interface = html(
    "HTMLImageElement",
    &[
        Reflect("alt", "alt", Str),
        Reflect("src", "src", Url),
        Reflect("srcset", "srcset", Str),
        Reflect("sizes", "sizes", Str),
        CROSS_ORIGIN,
        Reflect("useMap", "usemap", Str),
        Reflect("isMap", "ismap", Bool),
        Attr("width", |cx| image_size(cx, 0), |cx| set_number(cx, "width")),
        Attr("height", |cx| image_size(cx, 1), |cx| set_number(cx, "height")),
        Get("x", |cx| corner(cx, |rect| rect.x)),
        Get("y", |cx| corner(cx, |rect| rect.y)),
        Get("naturalWidth", |cx| natural_size(cx, 0)),
        Get("naturalHeight", |cx| natural_size(cx, 1)),
        Get("complete", |cx| Ok((picture(cx)? != Some(crate::embedder::Picture::Loading)).into())),
        Get("currentSrc", |cx| {
            let node = cx.this_node()?;
            let address = match super::loads::image_source(cx, node) {
                Some(source) => source.url.into(),
                // As it is, if that is no address.
                None => super::loads::address(cx, node).unwrap_or_default(),
            };
            cx.new_string(&address)
        }),
        REFERRER_POLICY,
        Reflect("decoding", "decoding", Enum(&["sync", "async", "auto"], "auto", "auto")),
        Reflect("loading", "loading", Enum(&["lazy", "eager"], "eager", "eager")),
        Reflect("fetchPriority", "fetchpriority", Enum(&["high", "low", "auto"], "auto", "auto")),
        Member::Async("decode", 0, super::loads::decode),
        Reflect("name", "name", Str),
        Reflect("lowsrc", "lowsrc", Url),
        Reflect("align", "align", Str),
        Reflect("hspace", "hspace", ULong(0)),
        Reflect("vspace", "vspace", ULong(0)),
        Reflect("longDesc", "longdesc", Url),
        Reflect("border", "border", EmptyStr),
    ],
)
.factory("Image", factories::image);

pub const PICTURE: Interface = html("HTMLPictureElement", &[]);

pub const CANVAS: Interface = html(
    "HTMLCanvasElement",
    &[
        Attr(
            "width",
            |cx| super::reflect::get(cx, "width", ULong(300)),
            |cx| super::canvas::set_side(cx, "width"),
        ),
        Attr(
            "height",
            |cx| super::reflect::get(cx, "height", ULong(150)),
            |cx| super::canvas::set_side(cx, "height"),
        ),
        Method("getContext", 1, super::canvas::get_context),
        Method("toDataURL", 0, super::canvas::to_data_url),
        Method("toBlob", 1, super::canvas::to_blob),
        Method("captureStream", 0, super::canvas::capture_stream),
        Method("transferControlToOffscreen", 0, super::canvas::take_control),
    ],
);

pub const MAP: Interface = html(
    "HTMLMapElement",
    &[Reflect("name", "name", Str), Get("areas", |cx| descendants(cx, "areas", |e| e.is_html("area")))],
);

/// A live collection of elements below this one.
fn descendants(cx: &mut Cx, name: &'static str, filter: fn(&Element) -> bool) -> JsResult {
    cx.cached(name, |cx| {
        let node = cx.this_node()?;
        collection::live(cx, "HTMLCollection", node, false, move |document, n| {
            document.element(n).is_some_and(filter)
        })
    })
}

fn children_named(cx: &mut Cx, name: &'static str, filter: fn(&Element) -> bool) -> JsResult {
    cx.cached(name, |cx| {
        let node = cx.this_node()?;
        collection::live(cx, "HTMLCollection", node, true, move |document, n| {
            document.element(n).is_some_and(filter)
        })
    })
}

// Embedded content.

pub const IFRAME: Interface = html(
    "HTMLIFrameElement",
    &[
        Reflect("src", "src", Url),
        Attr(
            "srcdoc",
            |cx| super::reflect::get(cx, "srcdoc", Str),
            |cx| {
                let node = cx.this_node()?;
                let sink = "HTMLIFrameElement srcdoc";
                let markup = trusted_types::argument(cx, Some(node), Kind::Html, 0, sink)?;
                mutation::set_attr(cx, node, "srcdoc", &markup);
                Ok(Value::Undefined)
            },
        ),
        Reflect("name", "name", Str),
        Attr(
            "sandbox",
            |cx| token_list::for_attribute(cx, "sandbox", "sandbox"),
            |cx| {
                let (node, value) = (cx.this_node()?, cx.string(0)?);
                mutation::set_attr(cx, node, "sandbox", &value);
                Ok(Value::Undefined)
            },
        ),
        Reflect("allow", "allow", Str),
        Get("permissionsPolicy", super::permissions::of_element),
        Reflect("allowFullscreen", "allowfullscreen", Bool),
        Reflect("width", "width", Str),
        Reflect("height", "height", Str),
        REFERRER_POLICY,
        Reflect("loading", "loading", Enum(&["lazy", "eager"], "eager", "eager")),
        Get("contentDocument", navigable::content_document),
        Method("getSVGDocument", 0, navigable::content_document),
        Get("contentWindow", navigable::content_window),
        Reflect("align", "align", Str),
        Reflect("scrolling", "scrolling", Str),
        Reflect("frameBorder", "frameborder", Str),
        Reflect("longDesc", "longdesc", Url),
        Reflect("marginHeight", "marginheight", EmptyStr),
        Reflect("marginWidth", "marginwidth", EmptyStr),
    ],
);

pub const FRAME: Interface = html(
    "HTMLFrameElement",
    &[
        Reflect("name", "name", Str),
        Reflect("scrolling", "scrolling", Str),
        Reflect("src", "src", Url),
        Reflect("frameBorder", "frameborder", Str),
        Reflect("longDesc", "longdesc", Url),
        Reflect("noResize", "noresize", Bool),
        Get("contentDocument", navigable::content_document),
        Get("contentWindow", navigable::content_window),
        Reflect("marginHeight", "marginheight", EmptyStr),
        Reflect("marginWidth", "marginwidth", EmptyStr),
    ],
);

pub const FRAME_SET: Interface =
    html("HTMLFrameSetElement", &[Reflect("cols", "cols", Str), Reflect("rows", "rows", Str)])
        .mixins(&[handlers::WINDOW_HANDLERS]);

pub const EMBED: Interface = html(
    "HTMLEmbedElement",
    &[
        Reflect("src", "src", Url),
        Reflect("type", "type", Str),
        Reflect("width", "width", Str),
        Reflect("height", "height", Str),
        Reflect("align", "align", Str),
        Reflect("name", "name", Str),
        Method("getSVGDocument", 0, navigable::content_document),
    ],
);

pub const OBJECT: Interface = html(
    "HTMLObjectElement",
    &[
        Reflect("data", "data", Url),
        Reflect("type", "type", Str),
        Reflect("name", "name", Str),
        Get("form", forms::form),
        Reflect("width", "width", Str),
        Reflect("height", "height", Str),
        Get("contentDocument", navigable::content_document),
        Get("contentWindow", navigable::content_window),
        Reflect("align", "align", Str),
        Reflect("archive", "archive", Str),
        Reflect("code", "code", Str),
        Reflect("declare", "declare", Bool),
        Reflect("hspace", "hspace", ULong(0)),
        Reflect("standby", "standby", Str),
        Reflect("vspace", "vspace", ULong(0)),
        Reflect("codeBase", "codebase", Url),
        Reflect("codeType", "codetype", Str),
        Reflect("useMap", "usemap", Str),
        Reflect("border", "border", EmptyStr),
    ],
)
.mixins(&[forms::VALIDATION]);

pub const PARAM: Interface = html(
    "HTMLParamElement",
    &[
        Reflect("name", "name", Str),
        Reflect("value", "value", Str),
        Reflect("type", "type", Str),
        Reflect("valueType", "valuetype", Str),
    ],
);

// Document structure and text.

pub const HTML: Interface = html("HTMLHtmlElement", &[Reflect("version", "version", Str)]);
pub const HEAD: Interface = html("HTMLHeadElement", &[]);
pub const BODY: Interface = html(
    "HTMLBodyElement",
    &[
        Reflect("text", "text", EmptyStr),
        Reflect("link", "link", EmptyStr),
        Reflect("vLink", "vlink", EmptyStr),
        Reflect("aLink", "alink", EmptyStr),
        Reflect("bgColor", "bgcolor", EmptyStr),
        Reflect("background", "background", Str),
    ],
)
.mixins(&[handlers::WINDOW_HANDLERS]);

pub const TITLE: Interface = html("HTMLTitleElement", &[Attr("text", own_text, set_own_text)]);

/// An attribute for the text directly inside of an element.
fn set_own_text(cx: &mut Cx) -> JsResult {
    let (node, text) = (cx.this_node()?, cx.string(0)?);
    mutation::set_text_content(cx, node, &text);
    Ok(Value::Undefined)
}

fn own_text(cx: &mut Cx) -> JsResult {
    let node = cx.this_node()?;
    let text: String = {
        let document = cx.world.document.borrow();
        document.children(node).filter_map(|n| document.text(n)).collect()
    };
    cx.new_string(&text)
}

pub const BASE: Interface = html(
    "HTMLBaseElement",
    &[
        Attr(
            "href",
            |cx| {
                let node = cx.this_node()?;
                let href = mutation::attr(cx, node, "href").unwrap_or_default();
                let fallback = cx.world.info(node).fallback_base();
                let url = cx.world.resolve_against(node, &fallback, &href);
                cx.new_string(url.as_ref().map_or(&href, |url| url.as_str()))
            },
            |cx| super::reflect::set(cx, "href", Url),
        ),
        Reflect("target", "target", Str),
    ],
);

pub const META: Interface = html(
    "HTMLMetaElement",
    &[
        Reflect("name", "name", Str),
        Reflect("httpEquiv", "http-equiv", Str),
        Reflect("content", "content", Str),
        Reflect("media", "media", Str),
        Reflect("scheme", "scheme", Str),
    ],
);

pub const STYLE: Interface = html(
    "HTMLStyleElement",
    &[
        BLOCKING,
        Reflect("media", "media", Str),
        Reflect("type", "type", Str),
        Attr("disabled", sheets::is_disabled, sheets::set_disabled),
        Get("sheet", sheets::of_element),
    ],
);

const ALIGN: Member = Reflect("align", "align", Str);

pub const HEADING: Interface = html("HTMLHeadingElement", &[ALIGN]);
pub const PARAGRAPH: Interface = html("HTMLParagraphElement", &[ALIGN]);
pub const DIV: Interface = html("HTMLDivElement", &[ALIGN]);
pub const SPAN: Interface = html("HTMLSpanElement", &[]);
pub const PRE: Interface = html("HTMLPreElement", &[Reflect("width", "width", Long(0))]);
pub const BR: Interface = html("HTMLBRElement", &[Reflect("clear", "clear", Str)]);
pub const QUOTE: Interface = html("HTMLQuoteElement", &[Reflect("cite", "cite", Url)]);
pub const MOD: Interface =
    html("HTMLModElement", &[Reflect("cite", "cite", Url), Reflect("dateTime", "datetime", Str)]);
pub const DATA: Interface = html("HTMLDataElement", &[Reflect("value", "value", Str)]);
pub const TIME: Interface = html(
    "HTMLTimeElement",
    &[Attr(
        "dateTime",
        |cx| {
            let node = cx.this_node()?;
            let value = mutation::attr(cx, node, "datetime");
            let value = value.unwrap_or_else(|| cx.world.document.borrow().text_content(node));
            cx.new_string(&value)
        },
        |cx| super::reflect::set(cx, "datetime", Str),
    )],
);
pub const HR: Interface = html(
    "HTMLHRElement",
    &[
        ALIGN,
        Reflect("color", "color", Str),
        Reflect("noShade", "noshade", Bool),
        Reflect("size", "size", Str),
        Reflect("width", "width", Str),
    ],
);
pub const FONT: Interface = html(
    "HTMLFontElement",
    &[Reflect("color", "color", EmptyStr), Reflect("face", "face", Str), Reflect("size", "size", Str)],
);
/// How many times a `<marquee>` goes on, or -1 if it never ends:
/// <https://html.spec.whatwg.org/multipage/obsolete.html#dom-marquee-loop>
fn loop_count(cx: &mut Cx) -> JsResult<i32> {
    let node = cx.this_node()?;
    let count = mutation::attr(cx, node, "loop").and_then(|value| super::reflect::parse_integer(&value));
    Ok(count.and_then(|n| i32::try_from(n).ok()).filter(|n| *n > 0).unwrap_or(-1))
}

fn loops(cx: &mut Cx) -> JsResult {
    Ok(loop_count(cx)?.into())
}

fn set_loops(cx: &mut Cx) -> JsResult {
    let (node, new) = (cx.this_node()?, cx.long(0)?);
    if (new > 0 || new == -1) && new != loop_count(cx)? {
        mutation::set_attr(cx, node, "loop", &new.to_string());
    }
    Ok(Value::Undefined)
}

pub const MARQUEE: Interface = html(
    "HTMLMarqueeElement",
    &[
        Reflect("behavior", "behavior", Enum(&["scroll", "slide", "alternate"], "scroll", "scroll")),
        Reflect("bgColor", "bgcolor", Str),
        Reflect("direction", "direction", Enum(&["up", "right", "down", "left"], "left", "left")),
        Reflect("height", "height", Str),
        Reflect("hspace", "hspace", ULong(0)),
        Reflect("trueSpeed", "truespeed", Bool),
        Reflect("scrollAmount", "scrollamount", ULong(6)),
        Reflect("scrollDelay", "scrolldelay", ULong(85)),
        Attr("loop", loops, set_loops),
        Reflect("vspace", "vspace", ULong(0)),
        Reflect("width", "width", Str),
        Method("start", 0, |_| Ok(Value::Undefined)),
        Method("stop", 0, |_| Ok(Value::Undefined)),
    ],
);

// Lists.

pub const OLIST: Interface = html(
    "HTMLOListElement",
    &[
        Reflect("reversed", "reversed", Bool),
        Reflect("start", "start", Long(1)),
        Reflect("type", "type", Str),
        Reflect("compact", "compact", Bool),
    ],
);
pub const ULIST: Interface =
    html("HTMLUListElement", &[Reflect("compact", "compact", Bool), Reflect("type", "type", Str)]);
pub const LI: Interface =
    html("HTMLLIElement", &[Reflect("value", "value", Long(0)), Reflect("type", "type", Str)]);
pub const DLIST: Interface = html("HTMLDListElement", &[Reflect("compact", "compact", Bool)]);
pub const MENU: Interface = html("HTMLMenuElement", &[Reflect("compact", "compact", Bool)]);
pub const DIRECTORY: Interface = html("HTMLDirectoryElement", &[Reflect("compact", "compact", Bool)]);

// Interactive elements.

pub const DETAILS: Interface =
    html("HTMLDetailsElement", &[Reflect("name", "name", Str), Reflect("open", "open", Bool)]);

pub fn details_toggled(cx: &mut Cx, node: NodeId, was: bool, is: bool) {
    if was == is {
        return;
    }
    tell_open(cx, node, is);
    if is {
        for other in details_group(cx, node) {
            mutation::remove_attr(cx, other, "open");
        }
    }
}

fn tell_open(cx: &mut Cx, node: NodeId, is_open: bool) {
    if let Some(element) = cx.world.document.borrow_mut().element_mut(node) {
        element.extra_mut().told_open = is_open;
    }
    overlays::queue_toggle(cx, node, overlays::Kind::Details, is_open, None);
}

/// The parser added elements, some of which may be `<details>`.
pub fn find_details(cx: &mut Cx, new: &[NodeId]) {
    let all: Vec<NodeId> = {
        let tree = cx.world.document.borrow();
        let is_details = |node: &NodeId| tree.element(*node).is_some_and(|e| e.is_html("details"));
        new.iter().copied().filter(is_details).collect()
    };
    // The first one with a name stays open, as the others came after it.
    cx.world.overlays.arriving.borrow_mut().extend(&all);
    all.into_iter().for_each(|node| details_connected(cx, node));
}

/// A `<details>` joined others with the same name. It closes if one of them is
/// open.
pub fn details_connected(cx: &mut Cx, node: NodeId) {
    cx.world.overlays.arriving.borrow_mut().remove(&node);
    // The parser may have made it open.
    let is_news = cx
        .world
        .document
        .borrow()
        .element(node)
        .is_some_and(|e| e.attr("open").is_some() && !e.extra.as_ref().is_some_and(|e| e.told_open));
    if is_news {
        tell_open(cx, node, true);
    }
    if mutation::attr(cx, node, "open").is_some() && is_another_open(cx, node) {
        mutation::remove_attr(cx, node, "open");
    }
}

/// Whether another one with the same name is open. All of a group are only
/// looked at if the one that was open last is not anymore, as many can come at
/// once.
fn is_another_open(cx: &Cx, node: NodeId) -> bool {
    let Some(name) = mutation::attr(cx, node, "name").filter(|name| !name.is_empty()) else {
        return false;
    };
    let overlays = &cx.world.overlays;
    let root = cx.world.document.borrow().root_of(node);
    let key = (root, name);
    let known = overlays.open_details.borrow().get(&key).copied();
    if let Some(known) = known.filter(|known| ![node, root].contains(known)) {
        let document = cx.world.document.borrow();
        let is_open = document.element(known).is_some_and(|e| {
            e.is_html("details") && e.attr("name") == Some(key.1.as_str()) && e.attr("open").is_some()
        });
        if is_open && document.root_of(known) == root && !overlays.arriving.borrow().contains(&known) {
            return true;
        }
    }
    overlays.group_lookups.set(overlays.group_lookups.get() + 1);
    let found = details_group(cx, node).first().copied();
    overlays.open_details.borrow_mut().insert(key, found.unwrap_or(node));
    found.is_some()
}

/// The parser made a document without a window, where nothing is ever connected.
pub fn details_parsed(cx: &mut Cx, document: NodeId) {
    let open: Vec<NodeId> = {
        let tree = cx.world.document.borrow();
        let is_open =
            |n: &NodeId| tree.element(*n).is_some_and(|e| e.is_html("details") && e.attr("open").is_some());
        tree.descendants(document).filter(is_open).collect()
    };
    open.into_iter().for_each(|node| tell_open(cx, node, true));
}

/// Others with the same name that are open:
/// <https://html.spec.whatwg.org/multipage/interactive-elements.html#details-name-group>
fn details_group(cx: &Cx, node: NodeId) -> Vec<NodeId> {
    let Some(name) = mutation::attr(cx, node, "name").filter(|name| !name.is_empty()) else {
        return Vec::new();
    };
    let document = cx.world.document.borrow();
    let is_one = |n: &NodeId| {
        document.element(*n).is_some_and(|e| {
            e.is_html("details") && e.attr("name") == Some(&name) && e.attr("open").is_some()
        })
    };
    let arriving = cx.world.overlays.arriving.borrow();
    let is_other = |n: &NodeId| *n != node && !arriving.contains(n);
    let named = document.elements_named(document.root_of(node), &name);
    named.into_iter().filter(|n| is_one(n) && is_other(n)).collect()
}

// Scripting.

pub const SCRIPT: Interface = html(
    "HTMLScriptElement",
    &[
        BLOCKING,
        Static("supports", 1, |cx| {
            let kind = cx.string(0)?;
            Ok(matches!(kind.as_str(), "classic" | "module" | "importmap" | "speculationrules").into())
        }),
        Attr(
            "src",
            |cx| super::reflect::get(cx, "src", Url),
            |cx| {
                let node = cx.this_node()?;
                let sink = "HTMLScriptElement src";
                let url = trusted_types::argument(cx, Some(node), Kind::ScriptUrl, 0, sink)?;
                mutation::set_attr(cx, node, "src", &url);
                Ok(Value::Undefined)
            },
        ),
        Reflect("type", "type", Str),
        Reflect("noModule", "nomodule", Bool),
        Attr(
            "async",
            |cx| {
                let node = cx.this_node()?;
                let (set, parsed) = element::with(cx, |e| {
                    (
                        e.attr("async").is_some(),
                        e.extra.as_ref().is_some_and(|e| e.parser_inserted || e.already_started),
                    )
                })?;
                Ok((set || !(parsed || cx.window().scripts.in_order.borrow().contains(&node))).into())
            },
            |cx| {
                let node = cx.this_node()?;
                cx.window().scripts.in_order.borrow_mut().insert(node);
                super::reflect::set(cx, "async", Bool)
            },
        ),
        Reflect("defer", "defer", Bool),
        CROSS_ORIGIN,
        Attr("text", own_text, |cx| trusted_types::set_script_text(cx, "text")),
        Attr("innerText", inner_text, |cx| trusted_types::set_script_text(cx, "innerText")),
        Attr("textContent", node::text_content, |cx| trusted_types::set_script_text(cx, "textContent")),
        Reflect("integrity", "integrity", Str),
        REFERRER_POLICY,
        Reflect("fetchPriority", "fetchpriority", Enum(&["high", "low", "auto"], "auto", "auto")),
        Reflect("charset", "charset", Str),
        Reflect("event", "event", Str),
        Reflect("htmlFor", "for", Str),
    ],
);

pub const TEMPLATE: Interface = html(
    "HTMLTemplateElement",
    &[
        Get("content", |cx| {
            let content = element::with(cx, |e| e.extra.as_ref().and_then(|e| e.content))?;
            cx.wrap_opt(content)
        }),
        Reflect("shadowRootMode", "shadowrootmode", Enum(&["open", "closed"], "", "")),
        Reflect("shadowRootDelegatesFocus", "shadowrootdelegatesfocus", Bool),
        Reflect(
            "shadowRootSlotAssignment",
            "shadowrootslotassignment",
            Enum(&["named", "manual"], "named", "named"),
        ),
        Reflect("shadowRootClonable", "shadowrootclonable", Bool),
        Reflect("shadowRootSerializable", "shadowrootserializable", Bool),
        Reflect("shadowRootCustomElementRegistry", "shadowrootcustomelementregistry", Str),
    ],
);

pub const SLOT: Interface = html(
    "HTMLSlotElement",
    &[
        Reflect("name", "name", Str),
        Method("assignedNodes", 0, |cx| shadow::assigned(cx, false)),
        Method("assignedElements", 0, |cx| shadow::assigned(cx, true)),
        Method("assign", 0, shadow::assign),
    ],
);

// Tables.

pub const TABLE: Interface = html(
    "HTMLTableElement",
    &[
        Attr("caption", |cx| part(cx, "caption"), |cx| set_part(cx, "caption")),
        Method("createCaption", 0, |cx| create_part(cx, "caption")),
        Method("deleteCaption", 0, |cx| delete_part(cx, "caption")),
        Attr("tHead", |cx| part(cx, "thead"), |cx| set_part(cx, "thead")),
        Method("createTHead", 0, |cx| create_part(cx, "thead")),
        Method("deleteTHead", 0, |cx| delete_part(cx, "thead")),
        Attr("tFoot", |cx| part(cx, "tfoot"), |cx| set_part(cx, "tfoot")),
        Method("createTFoot", 0, |cx| create_part(cx, "tfoot")),
        Method("deleteTFoot", 0, |cx| delete_part(cx, "tfoot")),
        Get("tBodies", |cx| children_named(cx, "tBodies", |e| e.is_html("tbody"))),
        Method("createTBody", 0, |cx| {
            let node = cx.this_node()?;
            let after = {
                let document = cx.world.document.borrow();
                let last = named_children(&document, node, "tbody").pop();
                last.and_then(|n| document.next_sibling(n))
            };
            let body = new_element(cx, node, "tbody");
            mutation::insert(cx, node, body, after, true);
            cx.wrap(body)
        }),
        Get("rows", |cx| {
            cx.cached("rows", |cx| {
                let table = cx.this_node()?;
                collection::live_rows(cx, table)
            })
        }),
        Method("insertRow", 0, |cx| {
            let table = cx.this_node()?;
            let index = if cx.has(0) { cx.long(0)? } else { -1 };
            let rows = rows(cx, table);
            if index < -1 || index > rows.len() as i32 {
                return cx.throw("IndexSizeError", "There is no such row");
            }
            let row = new_element(cx, table, "tr");
            let at = usize::try_from(index).ok().and_then(|index| rows.get(index).copied());
            let (parent, before) = {
                let document = cx.world.document.borrow();
                match (at, rows.last()) {
                    (Some(at), _) => (document.parent(at), Some(at)),
                    (None, Some(last)) => (document.parent(*last), None),
                    (None, None) => (named_children(&document, table, "tbody").pop(), None),
                }
            };
            let parent = parent.unwrap_or_else(|| {
                let body = new_element(cx, table, "tbody");
                mutation::insert(cx, table, body, None, true);
                body
            });
            mutation::insert(cx, parent, row, before, true);
            cx.wrap(row)
        }),
        Method("deleteRow", 1, |cx| {
            let (table, index) = (cx.this_node()?, cx.long(0)?);
            let rows = rows(cx, table);
            delete_at(cx, &rows, index)
        }),
        ALIGN,
        Reflect("border", "border", Str),
        Reflect("frame", "frame", Str),
        Reflect("rules", "rules", Str),
        Reflect("summary", "summary", Str),
        Reflect("width", "width", Str),
        Reflect("bgColor", "bgcolor", EmptyStr),
        Reflect("cellPadding", "cellpadding", EmptyStr),
        Reflect("cellSpacing", "cellspacing", EmptyStr),
    ],
);

fn named_children(document: &Document, node: NodeId, name: &str) -> Vec<NodeId> {
    document.children(node).filter(|n| document.element(*n).is_some_and(|e| e.is_html(name))).collect()
}

const SECTIONS: [&str; 3] = ["thead", "tbody", "tfoot"];

/// A table's rows, with those in the head first and those in the foot last:
/// <https://html.spec.whatwg.org/multipage/tables.html#dom-table-rows>
pub fn rows_of(document: &Document, table: NodeId) -> Vec<NodeId> {
    let mut parts = [const { Vec::new() }; 3];
    for child in document.children(table) {
        let Some(element) = document.element(child) else { continue };
        if element.is_html("tr") {
            parts[1].push(child);
        } else if let Some(at) = SECTIONS.iter().position(|name| element.is_html(name)) {
            parts[at].extend(named_children(document, child, "tr"));
        }
    }
    parts.concat()
}

fn rows(cx: &Cx, table: NodeId) -> Vec<NodeId> {
    rows_of(&cx.world.document.borrow(), table)
}

/// The place of something in a list, as scripts see it.
fn place_in(list: Option<Vec<NodeId>>, node: NodeId) -> JsResult {
    let index = list.and_then(|list| list.iter().position(|n| *n == node));
    Ok(index.map_or(-1.0, |index| index as f64).into())
}

fn new_element(cx: &mut Cx, like: NodeId, name: &str) -> NodeId {
    mutation::create_in(cx, like, NodeData::Element(Element::new(name, Vec::new())))
}

fn part(cx: &mut Cx, name: &str) -> JsResult {
    let node = cx.this_node()?;
    let found = named_children(&cx.world.document.borrow(), node, name).first().copied();
    cx.wrap_opt(found)
}

fn delete_part(cx: &mut Cx, name: &str) -> JsResult {
    let node = cx.this_node()?;
    let found = named_children(&cx.world.document.borrow(), node, name).first().copied();
    if let Some(found) = found {
        mutation::remove(cx, found, true);
    }
    Ok(Value::Undefined)
}

fn create_part(cx: &mut Cx, name: &str) -> JsResult {
    let known = part(cx, name)?;
    if known != Value::Null {
        return Ok(known);
    }
    let node = cx.this_node()?;
    let new = new_element(cx, node, name);
    insert_part(cx, node, new, name);
    cx.wrap(new)
}

fn insert_part(cx: &mut Cx, table: NodeId, new: NodeId, name: &str) {
    let before = {
        let document = cx.world.document.borrow();
        match name {
            "caption" => document.first_child(table),
            "thead" => document.children(table).find(|n| {
                document.element(*n).is_some_and(|e| !e.is_html("caption") && !e.is_html("colgroup"))
            }),
            _ => None,
        }
    };
    mutation::insert(cx, table, new, before, true);
}

fn set_part(cx: &mut Cx, name: &str) -> JsResult {
    let kind = if name == "caption" { "HTMLTableCaptionElement" } else { "HTMLTableSectionElement" };
    if !cx.arg(0).is_nullish() && !cx.is(cx.arg(0), kind) {
        return cx.type_error(&format!("This is no {kind}"));
    }
    let (table, new) = (cx.this_node()?, cx.nullable_node(0)?);
    if new.is_some_and(|n| super::html_name(cx, n) != name) {
        return cx.throw("HierarchyRequestError", "This element is not such a part");
    }
    delete_part(cx, name)?;
    if let Some(new) = new {
        mutation::ensure_valid(cx, table, new, mutation::Insertion::Before(None))?;
        insert_part(cx, table, new, name);
    }
    Ok(Value::Undefined)
}

fn delete_at(cx: &mut Cx, list: &[NodeId], index: i32) -> JsResult {
    if index < -1 || index >= list.len() as i32 {
        return cx.throw("IndexSizeError", "There is no such row or cell");
    }
    let node = usize::try_from(index).map_or(list.last(), |index| list.get(index));
    if let Some(node) = node {
        mutation::remove(cx, *node, true);
    }
    Ok(Value::Undefined)
}

pub const TABLE_SECTION: Interface = html(
    "HTMLTableSectionElement",
    &[
        Get("rows", |cx| children_named(cx, "rows", |e| e.is_html("tr"))),
        Method("insertRow", 0, |cx| insert_child(cx, &["tr"])),
        Method("deleteRow", 1, |cx| delete_child(cx, &["tr"])),
        ALIGN,
        Reflect("ch", "char", Str),
        Reflect("chOff", "charoff", Str),
        Reflect("vAlign", "valign", Str),
    ],
);

fn cells(cx: &Cx, node: NodeId, names: &[&str]) -> Vec<NodeId> {
    let document = cx.world.document.borrow();
    let is_one = |e: &Element| names.iter().any(|name| e.is_html(name));
    document.children(node).filter(|n| document.element(*n).is_some_and(is_one)).collect()
}

fn insert_child(cx: &mut Cx, names: &[&str]) -> JsResult {
    let node = cx.this_node()?;
    let index = if cx.has(0) { cx.long(0)? } else { -1 };
    let list = cells(cx, node, names);
    if index < -1 || index > list.len() as i32 {
        return cx.throw("IndexSizeError", "There is no such place");
    }
    let new = new_element(cx, node, names[0]);
    let before = usize::try_from(index).ok().and_then(|index| list.get(index).copied());
    mutation::insert(cx, node, new, before, true);
    cx.wrap(new)
}

fn delete_child(cx: &mut Cx, names: &[&str]) -> JsResult {
    let (node, index) = (cx.this_node()?, cx.long(0)?);
    let list = cells(cx, node, names);
    delete_at(cx, &list, index)
}

pub const TABLE_ROW: Interface = html(
    "HTMLTableRowElement",
    &[
        Get("rowIndex", |cx| {
            let node = cx.this_node()?;
            let document = cx.world.document.borrow();
            let is = |n: NodeId, names: &[&str]| {
                document.element(n).is_some_and(|e| names.iter().any(|name| e.is_html(name)))
            };
            let parent = document.parent(node);
            let around = parent.filter(|n| is(*n, &SECTIONS)).map_or(parent, |n| document.parent(n));
            place_in(around.filter(|n| is(*n, &["table"])).map(|table| rows_of(&document, table)), node)
        }),
        Get("sectionRowIndex", |cx| {
            let node = cx.this_node()?;
            let document = cx.world.document.borrow();
            let list = document.parent(node).and_then(|parent| {
                let element = document.element(parent)?;
                if element.is_html("table") {
                    return Some(rows_of(&document, parent));
                }
                let is_section = SECTIONS.iter().any(|name| element.is_html(name));
                is_section.then(|| named_children(&document, parent, "tr"))
            });
            place_in(list, node)
        }),
        Get("cells", |cx| children_named(cx, "cells", |e| e.is_html("td") || e.is_html("th"))),
        Method("insertCell", 0, |cx| insert_child(cx, &["td", "th"])),
        Method("deleteCell", 1, |cx| delete_child(cx, &["td", "th"])),
        ALIGN,
        Reflect("ch", "char", Str),
        Reflect("chOff", "charoff", Str),
        Reflect("vAlign", "valign", Str),
        Reflect("bgColor", "bgcolor", EmptyStr),
    ],
);

pub const TABLE_CELL: Interface = html(
    "HTMLTableCellElement",
    &[
        Reflect("colSpan", "colspan", Clamped(1, 1, 1000)),
        Reflect("rowSpan", "rowspan", Clamped(0, 1, 65534)),
        Reflect("headers", "headers", Str),
        Get("cellIndex", |cx| {
            let node = cx.this_node()?;
            let row = {
                let document = cx.world.document.borrow();
                document.parent(node).filter(|n| document.element(*n).is_some_and(|e| e.is_html("tr")))
            };
            place_in(row.map(|row| cells(cx, row, &["td", "th"])), node)
        }),
        Reflect("scope", "scope", Enum(&["row", "col", "rowgroup", "colgroup"], "", "")),
        Reflect("abbr", "abbr", Str),
        ALIGN,
        Reflect("axis", "axis", Str),
        Reflect("height", "height", Str),
        Reflect("width", "width", Str),
        Reflect("ch", "char", Str),
        Reflect("chOff", "charoff", Str),
        Reflect("noWrap", "nowrap", Bool),
        Reflect("vAlign", "valign", Str),
        Reflect("bgColor", "bgcolor", EmptyStr),
    ],
);

pub const TABLE_COL: Interface = html(
    "HTMLTableColElement",
    &[
        Reflect("span", "span", Clamped(1, 1, 1000)),
        ALIGN,
        Reflect("ch", "char", Str),
        Reflect("chOff", "charoff", Str),
        Reflect("vAlign", "valign", Str),
        Reflect("width", "width", Str),
    ],
);

pub const TABLE_CAPTION: Interface = html("HTMLTableCaptionElement", &[ALIGN]);

// Forms.

const FORM_ACTION: Member =
    Attr("formAction", |cx| forms::action(cx, "formaction"), |cx| super::reflect::set(cx, "formaction", Url));
const ENCODINGS: &[&str] = &["application/x-www-form-urlencoded", "multipart/form-data", "text/plain"];
const URL_ENCODED: &str = "application/x-www-form-urlencoded";

const SUBMITTER: &[Member] = &[
    FORM_ACTION,
    Reflect("formEnctype", "formenctype", Enum(ENCODINGS, "", URL_ENCODED)),
    Reflect("formMethod", "formmethod", Enum(&["get", "post", "dialog"], "", "get")),
    Reflect("formNoValidate", "formnovalidate", Bool),
    Reflect("formTarget", "formtarget", Str),
];

/// <https://html.spec.whatwg.org/multipage/popover.html#popovertargetattributes>
const POPOVER_TARGET: &[Member] = &[
    Reflect("popoverTargetElement", "popovertarget", webidl::Reflect::Element),
    Reflect(
        "popoverTargetAction",
        "popovertargetaction",
        Enum(&["toggle", "show", "hide"], "toggle", "toggle"),
    ),
];

pub const FORM: Interface = html(
    "HTMLFormElement",
    &[
        Reflect("acceptCharset", "accept-charset", Str),
        Attr("action", |cx| forms::action(cx, "action"), |cx| super::reflect::set(cx, "action", Url)),
        Reflect("autocomplete", "autocomplete", Enum(&["on", "off"], "on", "on")),
        Reflect("enctype", "enctype", Enum(ENCODINGS, URL_ENCODED, URL_ENCODED)),
        Reflect("encoding", "enctype", Enum(ENCODINGS, URL_ENCODED, URL_ENCODED)),
        Reflect("method", "method", Enum(&["get", "post", "dialog"], "get", "get")),
        Reflect("name", "name", Str),
        Reflect("noValidate", "novalidate", Bool),
        Reflect("target", "target", Str),
        Reflect("rel", "rel", Str),
        REL_LIST,
        Get("elements", forms::elements),
        Get("length", |cx| {
            let node = cx.this_node()?;
            Ok((forms::listed(&cx.world.document.borrow(), node).len() as f64).into())
        }),
        Method("submit", 0, |cx| {
            let node = cx.this_node()?;
            forms::submit(cx, node, None);
            Ok(Value::Undefined)
        }),
        Method("requestSubmit", 0, forms::request_submit),
        Method("reset", 0, forms::reset_method),
        Method("checkValidity", 0, |cx| {
            let node = cx.this_node()?;
            Ok(forms::check_form(cx, node, false).into())
        }),
        Method("reportValidity", 0, |cx| {
            let node = cx.this_node()?;
            Ok(forms::check_form(cx, node, true).into())
        }),
        Member::ArrayLike,
    ],
)
.class(|| std::rc::Rc::new(forms::FormObject));

pub const FIELD_SET: Interface = html(
    "HTMLFieldSetElement",
    &[
        Reflect("disabled", "disabled", Bool),
        Get("form", forms::form),
        Reflect("name", "name", Str),
        Get("type", |cx| cx.new_string("fieldset")),
        Get("elements", |cx| descendants(cx, "elements", forms::is_listed)),
    ],
)
.mixins(&[forms::VALIDATION]);

pub const LEGEND: Interface = html(
    "HTMLLegendElement",
    &[
        ALIGN,
        Get("form", |cx| {
            let node = cx.this_node()?;
            let form = {
                let document = cx.world.document.borrow();
                let parent = document
                    .parent(node)
                    .filter(|p| document.element(*p).is_some_and(|e| e.is_html("fieldset")));
                parent.and_then(|p| forms::owner(&document, p))
            };
            cx.wrap_opt(form)
        }),
    ],
);

pub const LABEL: Interface = html(
    "HTMLLabelElement",
    &[
        Get("form", |cx| {
            let node = cx.this_node()?;
            let form = {
                let document = cx.world.document.borrow();
                forms::labeled(&document, node).and_then(|n| forms::owner(&document, n))
            };
            cx.wrap_opt(form)
        }),
        Reflect("htmlFor", "for", Str),
        Get("control", |cx| {
            let node = cx.this_node()?;
            let control = forms::labeled(&cx.world.document.borrow(), node);
            cx.wrap_opt(control)
        }),
    ],
);

const LABELS: Member = Get("labels", forms::labels);
const AUTOCOMPLETE: Member =
    Attr("autocomplete", forms::autocomplete, |cx| super::reflect::set(cx, "autocomplete", Str));
const FORM_OWNER: Member = Get("form", forms::form);
const DISABLED: Member = Reflect("disabled", "disabled", Bool);
const NAME: Member = Reflect("name", "name", Str);

pub const INPUT: Interface = html(
    "HTMLInputElement",
    &[
        Reflect("accept", "accept", Str),
        ALIGN,
        Reflect("alt", "alt", Str),
        AUTOCOMPLETE,
        Reflect("defaultChecked", "checked", Bool),
        Attr(
            "checked",
            |cx| Ok(element::with(cx, Element::is_checked)?.into()),
            |cx| {
                let (node, checked) = (cx.this_node()?, cx.bool(0));
                forms::set_checked(cx, node, checked);
                Ok(Value::Undefined)
            },
        ),
        Reflect("dirName", "dirname", Str),
        DISABLED,
        FORM_OWNER,
        Attr("files", files::files, files::set_files),
        Reflect("height", "height", ULong(0)),
        Attr(
            "indeterminate",
            |cx| Ok(element::with(cx, |e| e.extra.as_ref().is_some_and(|e| e.indeterminate))?.into()),
            |cx| {
                let (node, value) = (cx.this_node()?, cx.bool(0));
                if let Some(element) = cx.world.document.borrow_mut().element_mut(node) {
                    element.extra_mut().indeterminate = value;
                }
                Ok(Value::Undefined)
            },
        ),
        Get("list", |cx| {
            let node = cx.this_node()?;
            let found = {
                let document = cx.world.document.borrow();
                let id = document.element(node).and_then(|e| e.attr("list"));
                id.and_then(|id| document.element_by_id(document.root_of(node), id))
                    .filter(|n| document.element(*n).is_some_and(|e| e.is_html("datalist")))
            };
            cx.wrap_opt(found)
        }),
        Reflect("max", "max", Str),
        Reflect("maxLength", "maxlength", NonNegative(-1)),
        Reflect("min", "min", Str),
        Reflect("minLength", "minlength", NonNegative(-1)),
        Reflect("multiple", "multiple", Bool),
        NAME,
        Reflect("pattern", "pattern", Str),
        Reflect("placeholder", "placeholder", Str),
        Reflect("readOnly", "readonly", Bool),
        Reflect("required", "required", Bool),
        Reflect("size", "size", Positive(20)),
        Reflect("src", "src", Url),
        Reflect("step", "step", Str),
        Attr(
            "type",
            |cx| {
                let kind = element::with(cx, Element::input_type)?;
                cx.new_string(kind)
            },
            |cx| super::reflect::set(cx, "type", Str),
        ),
        Reflect("defaultValue", "value", Str),
        Attr("value", forms::input_value, forms::set_input_value),
        Attr("valueAsNumber", forms::value_as_number, forms::set_value_as_number),
        Attr("valueAsDate", forms::value_as_date, forms::set_value_as_date),
        Reflect("width", "width", ULong(0)),
        Method("stepUp", 0, |cx| forms::step(cx, 1.0)),
        Method("stepDown", 0, |cx| forms::step(cx, -1.0)),
        LABELS,
        Method("showPicker", 0, super::choices::show_input_picker),
        Reflect("useMap", "usemap", Str),
    ],
)
.mixins(&[SUBMITTER, forms::VALIDATION, forms::TEXT_SELECTION, POPOVER_TARGET]);

pub const TEXT_AREA: Interface = html(
    "HTMLTextAreaElement",
    &[
        AUTOCOMPLETE,
        Reflect("cols", "cols", Positive(20)),
        Reflect("dirName", "dirname", Str),
        DISABLED,
        FORM_OWNER,
        Reflect("maxLength", "maxlength", NonNegative(-1)),
        Reflect("minLength", "minlength", NonNegative(-1)),
        NAME,
        Reflect("placeholder", "placeholder", Str),
        Reflect("readOnly", "readonly", Bool),
        Reflect("required", "required", Bool),
        Reflect("rows", "rows", Positive(2)),
        Reflect("wrap", "wrap", Str),
        Get("type", |cx| cx.new_string("textarea")),
        Attr("defaultValue", own_text, set_own_text),
        Attr("value", forms::text_value, forms::set_text_value),
        Get("textLength", |cx| {
            let node = cx.this_node()?;
            let value = forms::value(&cx.world.document.borrow(), node);
            Ok(f64::from(crate::dom::text::length(&value)).into())
        }),
        LABELS,
    ],
)
.mixins(&[forms::VALIDATION, forms::TEXT_SELECTION]);

pub const BUTTON: Interface = html(
    "HTMLButtonElement",
    &[
        DISABLED,
        FORM_OWNER,
        NAME,
        Attr("type", forms::button_type, |cx| super::reflect::set(cx, "type", Str)),
        Reflect("value", "value", Str),
        Attr("command", overlays::command::command, |cx| super::reflect::set(cx, "command", Str)),
        Reflect("commandForElement", "commandfor", webidl::Reflect::Element),
        LABELS,
    ],
)
.mixins(&[SUBMITTER, forms::VALIDATION, POPOVER_TARGET]);

pub const SELECT: Interface = html(
    "HTMLSelectElement",
    &[
        AUTOCOMPLETE,
        DISABLED,
        FORM_OWNER,
        Reflect("multiple", "multiple", Bool),
        NAME,
        Reflect("required", "required", Bool),
        Reflect("size", "size", ULong(0)),
        Get("type", |cx| {
            let multiple = element::with(cx, |e| e.attr("multiple").is_some())?;
            cx.new_string(if multiple { "select-multiple" } else { "select-one" })
        }),
        Get("options", forms::options),
        Attr("length", forms::options_length, |cx| forms::on_options(cx, forms::set_options_length)),
        Method("item", 1, |cx| {
            let (node, index) = (cx.this_node()?, cx.ulong(0)?);
            let option = forms::option_list(&cx.world.document.borrow(), node).get(index as usize).copied();
            cx.wrap_opt(option)
        }),
        Method("namedItem", 1, |cx| {
            let (node, name) = (cx.this_node()?, cx.string(0)?);
            let option = {
                let document = cx.world.document.borrow();
                forms::option_list(&document, node).into_iter().find(|n| {
                    document
                        .element(*n)
                        .is_some_and(|e| e.attr("id") == Some(&name) || e.attr("name") == Some(&name))
                })
            };
            cx.wrap_opt(option.filter(|_| !name.is_empty()))
        }),
        Method("add", 1, |cx| forms::on_options(cx, forms::add_option)),
        Method("remove", 0, |cx| {
            if cx.arg_count() > 0 {
                return forms::on_options(cx, forms::remove_option);
            }
            let node = cx.this_node()?;
            mutation::remove(cx, node, true);
            Ok(Value::Undefined)
        }),
        Get("selectedOptions", |cx| {
            cx.cached("selectedOptions", |cx| {
                let select = cx.this_node()?;
                collection::live(cx, "HTMLCollection", select, false, move |document, n| {
                    document.is_selected(n) && document.select_of(n) == Some(select)
                })
            })
        }),
        Attr("selectedIndex", forms::selected_index, forms::set_selected_index),
        Attr("value", forms::select_value, forms::set_select_value),
        LABELS,
        Method("showPicker", 0, super::choices::show_picker),
        Member::ArrayLike,
    ],
)
.mixins(&[forms::VALIDATION])
.class(|| std::rc::Rc::new(forms::SelectObject));

pub const SELECTED_CONTENT: Interface = html("HTMLSelectedContentElement", &[]);

pub const DATA_LIST: Interface =
    html("HTMLDataListElement", &[Get("options", |cx| descendants(cx, "options", |e| e.is_html("option")))]);

pub const OPT_GROUP: Interface = html("HTMLOptGroupElement", &[DISABLED, Reflect("label", "label", Str)]);

pub const OPTION: Interface = html(
    "HTMLOptionElement",
    &[
        DISABLED,
        Get("form", |cx| {
            let node = cx.this_node()?;
            let form = {
                let document = cx.world.document.borrow();
                forms::select_of(&document, node).and_then(|n| forms::owner(&document, n))
            };
            cx.wrap_opt(form)
        }),
        Attr(
            "label",
            |cx| {
                let node = cx.this_node()?;
                let label = {
                    let document = cx.world.document.borrow();
                    document
                        .option_attribute(node, "label")
                        .map_or_else(|| document.option_text(node), str::to_owned)
                };
                cx.new_string(&label)
            },
            |cx| super::reflect::set(cx, "label", Str),
        ),
        Reflect("defaultSelected", "selected", Bool),
        Attr(
            "selected",
            |cx| {
                let node = cx.this_node()?;
                Ok(forms::is_selected(&cx.world.document.borrow(), node).into())
            },
            |cx| {
                let (node, selected) = (cx.this_node()?, cx.bool(0));
                {
                    let document = cx.world.document.borrow();
                    if let Some(select) = document.select_of(node) {
                        cx.world.input.choices.changed(&document, select);
                    }
                }
                forms::set_selected(cx, node, selected);
                Ok(Value::Undefined)
            },
        ),
        Attr(
            "value",
            |cx| {
                let node = cx.this_node()?;
                let value = forms::option_value(&cx.world.document.borrow(), node);
                cx.new_string(&value)
            },
            |cx| super::reflect::set(cx, "value", Str),
        ),
        Attr(
            "text",
            |cx| {
                let node = cx.this_node()?;
                let text = cx.world.document.borrow().option_text(node);
                cx.new_string(&text)
            },
            |cx| {
                let (node, text) = (cx.this_node()?, cx.string(0)?);
                mutation::set_text_content(cx, node, &text);
                Ok(Value::Undefined)
            },
        ),
        Get("index", |cx| {
            let node = cx.this_node()?;
            let document = cx.world.document.borrow();
            let list = forms::select_of(&document, node).map(|s| forms::option_list(&document, s));
            Ok((list.and_then(|l| l.iter().position(|n| *n == node)).unwrap_or(0) as f64).into())
        }),
    ],
)
.factory("Option", factories::option);

pub const OUTPUT: Interface = html(
    "HTMLOutputElement",
    &[
        Attr(
            "htmlFor",
            |cx| token_list::for_attribute(cx, "htmlFor", "for"),
            |cx| {
                let (node, value) = (cx.this_node()?, cx.string(0)?);
                mutation::set_attr(cx, node, "for", &value);
                Ok(Value::Undefined)
            },
        ),
        FORM_OWNER,
        NAME,
        Get("type", |cx| cx.new_string("output")),
        Attr("value", forms::text_value, forms::set_output_value),
        Attr("defaultValue", forms::output_default, forms::set_output_default),
        LABELS,
    ],
)
.mixins(&[forms::VALIDATION]);

/// The value of a `<progress>` or `<meter>` within its limits.
fn gauge(cx: &mut Cx, name: &str) -> JsResult<f64> {
    element::with(cx, |e| {
        let gauge = Gauge::new(e);
        match name {
            "min" => gauge.min,
            "max" => gauge.max,
            "low" => gauge.low,
            "high" => gauge.high,
            "optimum" => gauge.optimum,
            "position" => gauge.fraction().unwrap_or(-1.0),
            _ => gauge.value.unwrap_or(0.0),
        }
    })
}

macro_rules! gauge {
    ($($name:literal),*) => {
        &[$(Attr(
            $name,
            |cx| Ok(gauge(cx, $name)?.into()),
            |cx| super::reflect::set(cx, $name, Double(0.0)),
        ),)* LABELS]
    };
}

pub const PROGRESS: Interface = html("HTMLProgressElement", gauge!("value")).mixins(&[&[
    Attr("max", |cx| Ok(gauge(cx, "max")?.into()), set_progress_max),
    Get("position", |cx| Ok(gauge(cx, "position")?.into())),
]]);

/// Only takes positive numbers.
fn set_progress_max(cx: &mut Cx) -> JsResult {
    let (node, max) = (cx.this_node()?, cx.double(0)?);
    if max > 0.0 {
        let text = cx.text(max.into())?;
        mutation::set_attr(cx, node, "max", &text);
    }
    Ok(Value::Undefined)
}

pub const METER: Interface =
    html("HTMLMeterElement", gauge!("value", "min", "max", "low", "high", "optimum"));

// Other languages.

/// <https://w3c.github.io/mathml-core/#dom-mathmlanchorelement>
pub const MATHML_ANCHOR: Interface = interface("MathMLAnchorElement")
    .extends("MathMLElement")
    .members(&[
        Reflect("target", "target", Str),
        Reflect("download", "download", Str),
        Reflect("ping", "ping", Str),
        Reflect("rel", "rel", Str),
        REL_LIST,
        Reflect("hreflang", "hreflang", Str),
        Reflect("type", "type", Str),
        REFERRER_POLICY,
        // Unlike others, it does not turn into its address as text.
        Attr("href", |cx| super::reflect::get(cx, "href", Url), |cx| super::reflect::set(cx, "href", Url)),
    ])
    .mixins(&[LINK_PARTS]);

pub const MATHML_ELEMENT: Interface =
    interface("MathMLElement").extends("Element").mixins(&[COMMON, handlers::GLOBAL_HANDLERS]);
