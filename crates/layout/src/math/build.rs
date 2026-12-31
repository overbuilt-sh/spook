//! What is in a formula, from its elements.

use super::{Form, Formula, Kind, Operator, Padding, Written, core};
use crate::boxes::{BoxContent, BoxNode, InlineItem, Item, contents};
use crate::table;
use spook_css::{ComputedStyle, Display};
use spook_dom::{Document, Element, Namespace, NodeId};
use std::cell::{Cell, OnceCell};
use std::rc::Rc;

fn is_token(name: &str) -> bool {
    matches!(name, "mi" | "mn" | "mo" | "mtext" | "ms" | "annotation" | "annotation-xml")
}

/// The content of a MathML element, or gives back its items if it is not laid
/// out as a formula.
#[inline(never)]
pub fn formula(
    document: &Document,
    id: NodeId,
    style: &Rc<ComputedStyle>,
    items: Vec<Item>,
) -> Result<BoxContent, Vec<Item>> {
    let Some(element) = document.element(id).filter(|element| element.namespace == Namespace::MathMl) else {
        return Err(items);
    };
    if style.display == Display::Cell && element.name == "mtd" {
        return Ok(cell(document, style, items));
    }
    if !style.display.is_math() {
        return Err(items);
    }
    let name = element.name.as_str();
    let content = if is_token(name) {
        token(document, element, style, items)
    } else {
        let items = table::wrap_parts(document, items, style, false);
        // What is in a space has no boxes.
        let (children, asides) =
            if name == "mspace" { Default::default() } else { split(document, items, style) };
        let is_grouping = !matches!(
            name,
            "mfrac"
                | "msqrt"
                | "mroot"
                | "msub"
                | "msup"
                | "msubsup"
                | "munder"
                | "mover"
                | "munderover"
                | "mmultiscripts"
                | "mspace"
        );
        let mut formula = schema(document, element, style, children, is_grouping);
        formula.asides = asides;
        formula
    };
    Ok(BoxContent::Math(content.into()))
}

/// The boxes in a formula, and those that are positioned absolutely. Text that
/// is not in an element for it does not show.
fn split(
    document: &Document,
    items: Vec<Item>,
    style: &Rc<ComputedStyle>,
) -> (Vec<Rc<BoxNode>>, Vec<Rc<BoxNode>>) {
    let (mut children, mut asides) = (Vec::new(), Vec::new());
    // An inline element is a box with everything in it.
    let (mut inside, mut depth) = (Vec::new(), 0);
    for item in items {
        depth += usize::from(matches!(item, Item::Inline(InlineItem::Open { .. })));
        if depth > 0 {
            let closes = matches!(item, Item::Inline(InlineItem::Close { .. }));
            inside.push(item);
            depth -= usize::from(closes);
            if depth == 0 {
                let own = anonymous(style, Display::Block);
                let content = contents(document, std::mem::take(&mut inside), &own);
                children.push(BoxNode::new(None, own, content).into());
            }
            continue;
        }
        match item {
            Item::Block(node) | Item::Part(node) => children.push(node),
            Item::Inline(InlineItem::Atomic(node) | InlineItem::Float(node)) => children.push(node),
            Item::Inline(InlineItem::OutOfFlow(node)) => asides.push(node),
            Item::Inline(_) | Item::Ruby(_) => {}
        }
    }
    (children, asides)
}

fn anonymous(style: &Rc<ComputedStyle>, display: Display) -> Rc<ComputedStyle> {
    let mut own = ComputedStyle::inheriting(style);
    own.display = display;
    own.into()
}

/// Puts boxes next to each other in one of their own.
fn wrapped(style: &Rc<ComputedStyle>, children: Vec<Rc<BoxNode>>, is_root: bool) -> Rc<BoxNode> {
    set_forms(&children);
    let content = BoxContent::Math(row(children, is_root).into());
    BoxNode::new(None, anonymous(style, Display::Math), content).into()
}

fn row(children: Vec<Rc<BoxNode>>, is_root: bool) -> Formula {
    let is_space = |node: &BoxNode| node.formula().is_some_and(|formula| formula.is_space);
    let mut others = children.iter().filter(|child| !is_space(child));
    let only = others.next().filter(|_| others.next().is_none());
    Formula {
        core: only.and_then(|only| core(only).cloned()),
        is_space: children.iter().all(|child| is_space(child)),
        kind: Kind::Row { is_root },
        children,
        asides: Vec::new(),
    }
}

/// Tells operators in a row what their form is.
fn set_forms(children: &[Rc<BoxNode>]) {
    let is_space = |node: &Rc<BoxNode>| node.formula().is_some_and(|formula| formula.is_space);
    let solid: Vec<_> = children.iter().filter(|child| !is_space(child)).collect();
    for (index, child) in solid.iter().enumerate() {
        set_form(
            child,
            match index {
                _ if solid.len() == 1 => Form::Infix,
                0 => Form::Prefix,
                _ if index == solid.len() - 1 => Form::Postfix,
                _ => Form::Infix,
            },
        );
    }
}

fn set_form(node: &BoxNode, form: Form) {
    if let Some(core) = core(node).filter(|core| !core.is_form_given) {
        core.form.set(form);
    }
}

/// What is in a cell of a table is a row of its own.
fn cell(document: &Document, style: &Rc<ComputedStyle>, items: Vec<Item>) -> BoxContent {
    let has_boxes =
        items.iter().any(|item| matches!(item, Item::Block(_) | Item::Inline(InlineItem::Atomic(_))));
    if !has_boxes {
        return contents(document, items, style);
    }
    let (children, asides) = split(document, items, style);
    let mut blocks = vec![wrapped(style, children, true)];
    blocks.extend(asides);
    BoxContent::Blocks(blocks)
}

fn token(document: &Document, element: &Element, style: &Rc<ComputedStyle>, items: Vec<Item>) -> Formula {
    let mut text = String::new();
    let mut is_plain = true;
    for item in &items {
        match item {
            Item::Inline(InlineItem::Text { text: part, .. }) => text.push_str(part),
            _ => is_plain = false,
        }
    }
    let parts: Vec<_> = text.split_ascii_whitespace().collect();
    let mut text = parts.join(" ");
    let core =
        (element.name == "mo").then(|| Rc::new(operator(element, style, if is_plain { &text } else { "" })));
    let (kind, children) = if is_plain {
        // https://w3c.github.io/mathml-core/#layout-of-operators
        if core.is_some() && text == "-" {
            "−".clone_into(&mut text);
        }
        (Kind::Text(written(style, text)), Vec::new())
    } else {
        let own = anonymous(style, Display::Block);
        let inside = contents(document, items, &own);
        (Kind::Other, vec![BoxNode::new(None, own, inside).into()])
    };
    Formula { kind, children, asides: Vec::new(), core, is_space: element.name == "mtext" }
}

/// Text after `text-transform`.
fn written(style: &ComputedStyle, text: String) -> String {
    if style.text.transform == Default::default() {
        return text;
    }
    let (mut out, mut in_word) = (String::new(), false);
    for c in text.chars() {
        crate::push_transformed(&mut out, c, style.text.transform, in_word);
        in_word = c.is_alphanumeric();
    }
    out
}

fn attribute(element: &Element, name: &str) -> Written {
    element.attr(name).map(Into::into)
}

fn flag(element: &Element, name: &str) -> Option<bool> {
    match element.attr(name)?.trim_ascii() {
        value if value.eq_ignore_ascii_case("true") => Some(true),
        value if value.eq_ignore_ascii_case("false") => Some(false),
        _ => None,
    }
}

fn operator(element: &Element, style: &Rc<ComputedStyle>, sign: &str) -> Operator {
    let form = match element.attr("form").map(|form| form.trim_ascii().to_ascii_lowercase()).as_deref() {
        Some("infix") => Some(Form::Infix),
        Some("prefix") => Some(Form::Prefix),
        Some("postfix") => Some(Form::Postfix),
        _ => None,
    };
    Operator {
        sign: sign.to_owned(),
        form: Cell::new(form.unwrap_or(Form::Infix)),
        is_form_given: form.is_some(),
        stretchy: flag(element, "stretchy"),
        symmetric: flag(element, "symmetric"),
        large: flag(element, "largeop"),
        movable: flag(element, "movablelimits"),
        space: ["lspace", "rspace"].map(|name| attribute(element, name)),
        sizes: ["minsize", "maxsize"].map(|name| attribute(element, name)),
        style: style.clone(),
        known: OnceCell::new(),
    }
}

/// What the name of an element makes of its children. Without the right number
/// of them, they are just next to each other.
fn schema(
    document: &Document,
    element: &Element,
    style: &Rc<ComputedStyle>,
    children: Vec<Rc<BoxNode>>,
    is_grouping: bool,
) -> Formula {
    let name = element.name.as_str();
    let kind = match (name, children.len()) {
        ("mspace", _) => {
            return Formula {
                kind: Kind::Space { height: attribute(element, "height") },
                children: Vec::new(),
                asides: Vec::new(),
                core: None,
                is_space: true,
            };
        }
        ("mpadded", _) => {
            let inside = wrapped(style, children, false);
            let own = inside.formula();
            let (core, is_space) = own.map_or((None, false), |own| (own.core.clone(), own.is_space));
            let kind = Kind::Padded(Padding {
                above: attribute(element, "height"),
                below: attribute(element, "depth"),
                before: attribute(element, "lspace"),
                raise: attribute(element, "voffset"),
            });
            return Formula { kind, children: vec![inside], asides: Vec::new(), core, is_space };
        }
        ("msqrt", _) => {
            let children = vec![wrapped(style, children, false)];
            return Formula { kind: Kind::Root, children, asides: Vec::new(), core: None, is_space: false };
        }
        ("mroot", 2) => Some(Kind::Root),
        ("mfrac", 2) => Some(Kind::Fraction { bar: attribute(element, "linethickness") }),
        ("msub", 2) => Some(Kind::Scripts { pairs: vec![[Some(1), None]], before: 1, divider: None }),
        ("msup", 2) => Some(Kind::Scripts { pairs: vec![[None, Some(1)]], before: 1, divider: None }),
        ("msubsup", 3) => Some(Kind::Scripts { pairs: vec![[Some(1), Some(2)]], before: 1, divider: None }),
        ("mmultiscripts", _) => pairs(document, &children),
        ("munder", 2) | ("mover", 2) | ("munderover", 3) => {
            let is_accent = |name| flag(element, name) == Some(true);
            let scripts = match name {
                "munder" => [Some(1), None],
                "mover" => [None, Some(1)],
                _ => [Some(1), Some(2)],
            };
            Some(Kind::Limits { scripts, accents: [is_accent("accentunder"), is_accent("accent")] })
        }
        _ => None,
    };
    let Some(kind) = kind else {
        set_forms(&children);
        let mut row = row(children, name == "math");
        if !is_grouping {
            row.core = row.children.first().and_then(|first| core(first).cloned());
            row.is_space = false;
        }
        return row;
    };
    let is_root = matches!(kind, Kind::Root);
    let is_fraction = matches!(kind, Kind::Fraction { .. });
    let (base, scripts) = children.split_at(1);
    set_form(&base[0], Form::Infix);
    let other = if is_fraction || is_root { Form::Infix } else { Form::Postfix };
    scripts.iter().for_each(|script| set_form(script, other));
    let core = core(&base[0]).filter(|_| !is_root).cloned();
    Formula { kind, children, asides: Vec::new(), core, is_space: false }
}

/// The scripts of `<mmultiscripts>`, if there is one for each place.
fn pairs(document: &Document, children: &[Rc<BoxNode>]) -> Option<Kind> {
    let is_divider = |node: &Rc<BoxNode>| {
        let element = node.node.and_then(|id| document.element(id));
        element.is_some_and(|element| element.namespace == Namespace::MathMl && element.name == "mprescripts")
    };
    let divider = children.iter().position(is_divider);
    let end = divider.unwrap_or(children.len());
    let rest = children.get(end + 1..).unwrap_or(&[]);
    if end % 2 == 0 || rest.len() % 2 != 0 || rest.iter().any(is_divider) {
        return None;
    }
    let after = (1..end).step_by(2);
    let before = (end + 1..children.len()).step_by(2);
    let count = after.len();
    let pairs = after.chain(before).map(|first| [Some(first), Some(first + 1)]);
    Some(Kind::Scripts { pairs: pairs.collect(), before: count, divider })
}
