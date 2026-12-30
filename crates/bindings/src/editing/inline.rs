//! Commands for the look of text:
//! <https://w3c.github.io/editing/docs/execCommand/#inline-formatting-commands>

use super::Editor;
use spook_css::{Color, value_text};
use spook_dom::NodeId;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Look {
    Bold,
    Italic,
    Underline,
    Strike,
    Subscript,
    Superscript,
    Font,
    Size,
    Color,
    Highlight,
    Link,
    Unlink,
}

/// In the order in which they do not get in each other's way.
const RECORDED: [Look; 9] = [
    Look::Subscript,
    Look::Bold,
    Look::Font,
    Look::Size,
    Look::Color,
    Look::Highlight,
    Look::Italic,
    Look::Strike,
    Look::Underline,
];

const SWITCHES: [Look; 6] =
    [Look::Bold, Look::Italic, Look::Strike, Look::Subscript, Look::Superscript, Look::Underline];

/// Elements that `removeFormat` removes.
const FORMATS: &[&str] = &[
    "abbr", "acronym", "b", "bdi", "bdo", "big", "blink", "cite", "code", "dfn", "em", "font", "i", "ins",
    "kbd", "mark", "nobr", "q", "s", "samp", "small", "span", "strike", "strong", "sub", "sup", "tt", "u",
    "var",
];

/// The sizes that `<font>` has, and how many pixels they are.
const SIZES: [(&str, f64); 7] = [
    ("x-small", 10.0),
    ("small", 13.0),
    ("medium", 16.0),
    ("large", 18.0),
    ("x-large", 24.0),
    ("xx-large", 32.0),
    ("xxx-large", 48.0),
];

/// What a command would make of the next text, as nothing was selected.
#[derive(Clone, Debug, PartialEq)]
pub enum Override {
    State(Look, bool),
    Value(Look, Option<String>),
}

pub type Recorded = Vec<(NodeId, Look, Option<String>)>;

impl Look {
    fn property(self) -> Option<&'static str> {
        Some(match self {
            Self::Bold => "font-weight",
            Self::Italic => "font-style",
            Self::Font => "font-family",
            Self::Size => "font-size",
            Self::Color => "color",
            Self::Highlight => "background-color",
            _ => return None,
        })
    }

    /// The values for which it is on.
    fn activated(self) -> &'static [&'static str] {
        match self {
            Self::Bold => &["bold", "600", "700", "800", "900"],
            Self::Italic => &["italic", "oblique"],
            Self::Underline => &["underline"],
            Self::Strike => &["line-through"],
            Self::Subscript => &["subscript"],
            Self::Superscript => &["superscript"],
            _ => &[],
        }
    }

    pub fn is_switch(self) -> bool {
        !self.activated().is_empty()
    }

    fn is_on(self, value: Option<&str>) -> bool {
        value.is_some_and(|value| self.activated().contains(&value))
    }

    /// <https://w3c.github.io/editing/docs/execCommand/#equivalent-values>
    fn is_same(self, a: Option<&str>, b: Option<&str>) -> bool {
        let (Some(a), Some(b)) = (a, b) else { return a == b };
        match self {
            _ if a == b => true,
            Self::Bold => {
                let number = |value: &str| match value {
                    "bold" => "700".to_owned(),
                    "normal" => "400".to_owned(),
                    other => other.to_owned(),
                };
                number(a) == number(b)
            }
            Self::Color | Self::Highlight => Color::from_css(a) == Color::from_css(b),
            _ => false,
        }
    }

    /// <https://w3c.github.io/editing/docs/execCommand/#loosely-equivalent-values>
    fn is_alike(self, a: Option<&str>, b: Option<&str>) -> bool {
        let is_size = |word: Option<&str>, pixels: Option<&str>| {
            let known = SIZES.iter().find(|(name, _)| Some(*name) == word);
            known.zip(pixels.and_then(in_pixels)).is_some_and(|((_, size), pixels)| *size == pixels)
        };
        self.is_same(a, b) || self == Self::Size && (is_size(a, b) || is_size(b, a))
    }
}

fn in_pixels(value: &str) -> Option<f64> {
    value.strip_suffix("px")?.trim().parse().ok()
}

/// The size of `<font>` that is nearest to a computed size.
pub fn legacy_size(value: &str) -> String {
    let pixels = match SIZES.iter().find(|(name, _)| *name == value) {
        Some((_, pixels)) => *pixels,
        None => in_pixels(value).unwrap_or(16.0).round(),
    };
    let smaller = SIZES.windows(2).take_while(|pair| pixels >= f64::midpoint(pair[0].1, pair[1].1)).count();
    (smaller + 1).to_string()
}

/// The word for a size as `fontSize` gets it.
pub fn parse_size(value: &str) -> Option<&'static str> {
    let value = value.trim_ascii();
    let (sign, digits) = match value.as_bytes().first()? {
        b'+' => (1, &value[1..]),
        b'-' => (-1, &value[1..]),
        _ => (0, value),
    };
    let is_number =
        digits.parse::<f64>().is_ok() && digits.starts_with(|c: char| c.is_ascii_digit() || c == '.');
    if !is_number {
        return None;
    }
    let whole: String = digits.chars().take_while(char::is_ascii_digit).collect();
    let number = whole.parse::<i64>().unwrap_or(if whole.is_empty() { 0 } else { 7 }).min(1000);
    let number = if sign == 0 { number } else { 3 + sign * number };
    Some(SIZES[number.clamp(1, 7) as usize - 1].0)
}

impl Editor<'_, '_> {
    /// Whether an element does nothing but give its contents one style:
    /// <https://w3c.github.io/editing/docs/execCommand/#simple-modifiable-element>
    fn is_simple(&self, node: NodeId) -> bool {
        self.is_modifiable(node, true)
    }

    fn is_modifiable(&self, node: NodeId, is_simple: bool) -> bool {
        const LOOKS: &[&str] =
            &["b", "em", "i", "s", "span", "strike", "strong", "sub", "sup", "u", "a", "font"];
        if !self.is(node, LOOKS) {
            return false;
        }
        let (is_link, is_font) = (self.is(node, &["a"]), self.is(node, &["font"]));
        let names: Vec<String> = {
            let tree = self.tree();
            let Some(element) = tree.element(node) else { return false };
            element.attributes.iter().map(|attribute| attribute.name.clone()).collect()
        };
        let is_known = |name: &str| {
            name == "style"
                || is_link && name == "href"
                || is_font && matches!(name, "color" | "face" | "size")
        };
        if !is_simple {
            return names.iter().all(|name| is_known(name));
        }
        let [name] = names.as_slice() else { return names.is_empty() };
        if name != "style" {
            return is_known(name);
        }
        let styles = self.styles_of(node);
        let [style] = styles.as_slice() else { return styles.is_empty() };
        match style.name.as_str() {
            "font-weight" if self.is(node, &["b", "strong"]) => true,
            "font-style" if self.is(node, &["i", "em"]) => true,
            "text-decoration" | "text-decoration-line" => {
                self.is(node, &["a", "font", "s", "span", "strike", "u"])
                    && matches!(style.value.as_str(), "line-through" | "underline" | "overline" | "none")
            }
            _ => self.is(node, &["a", "font", "span"]),
        }
    }

    /// The value that a node has, wherever it comes from:
    /// <https://w3c.github.io/editing/docs/execCommand/#effective-command-value>
    pub fn effective(&self, node: NodeId, look: Look) -> Option<String> {
        let element = if self.is_element(node) { Some(node) } else { self.parent(node) };
        let element = element.filter(|node| self.is_element(*node))?;
        let around = || self.inclusive_ancestors(element).into_iter().filter(|node| self.is_element(*node));
        let decorated = |line: &str| {
            let has =
                |node: NodeId| self.style(node, "text-decoration-line").is_some_and(|v| v.contains(line));
            around().any(has).then(|| line.to_owned())
        };
        match look {
            Look::Link | Look::Unlink => {
                around().filter(|node| self.is(*node, &["a"])).find_map(|node| self.attribute(node, "href"))
            }
            Look::Highlight => {
                let is_clear = |node: NodeId| {
                    let color = self.style(node, "background-color");
                    color.and_then(|color| Color::from_css(&color)).is_none_or(|color| color.a == 0)
                };
                let all: Vec<NodeId> = around().collect();
                let shown = all.iter().copied().find(|node| !is_clear(*node)).or(all.last().copied())?;
                self.style(shown, "background-color")
            }
            Look::Subscript | Look::Superscript => {
                let (mut below, mut above) = (false, false);
                for node in around().take_while(|node| self.is_inline(*node)) {
                    below |= self.is(node, &["sub"]);
                    above |= self.is(node, &["sup"]);
                }
                match (below, above) {
                    (true, true) => Some("mixed".to_owned()),
                    (true, false) => Some("subscript".to_owned()),
                    (false, true) => Some("superscript".to_owned()),
                    (false, false) => None,
                }
            }
            Look::Strike => decorated("line-through"),
            Look::Underline => decorated("underline"),
            _ => self.style(element, look.property()?),
        }
    }

    /// The value that an element itself asks for:
    /// <https://w3c.github.io/editing/docs/execCommand/#specified-command-value>
    pub fn specified(&self, node: NodeId, look: Look) -> Option<String> {
        if !self.is_element(node)
            || look == Look::Highlight && self.style(node, "display").is_some_and(|d| d != "inline")
        {
            return None;
        }
        let word = |word: &str| Some(word.to_owned());
        let decoration = || {
            self.own_style(node, "text-decoration").or_else(|| self.own_style(node, "text-decoration-line"))
        };
        match look {
            Look::Link | Look::Unlink => {
                return self.is(node, &["a"]).then(|| self.attribute(node, "href")).flatten();
            }
            Look::Subscript | Look::Superscript => {
                return if self.is(node, &["sup"]) {
                    word("superscript")
                } else if self.is(node, &["sub"]) {
                    word("subscript")
                } else {
                    match self.own_style(node, "vertical-align").as_deref() {
                        Some("sub") => word("subscript"),
                        Some("super") => word("superscript"),
                        _ => None,
                    }
                };
            }
            Look::Strike | Look::Underline => {
                let line = look.activated()[0];
                let names: &[&str] = if look == Look::Strike { &["s", "strike"] } else { &["u"] };
                return match decoration() {
                    Some(set) => set.contains(line).then(|| line.to_owned()),
                    None => self.is(node, names).then(|| line.to_owned()),
                };
            }
            _ => {}
        }
        if let Some(value) = self.own_style(node, look.property()?) {
            return Some(value);
        }
        if self.is(node, &["font"]) {
            let attribute = |name: &str| self.attribute(node, name);
            let hint = match look {
                Look::Font => attribute("face"),
                Look::Color => attribute("color").and_then(|_| self.style(node, "color")),
                Look::Size => attribute("size").and_then(|size| parse_size(&size)).map(str::to_owned),
                _ => None,
            };
            if hint.is_some() {
                return hint;
            }
        }
        match look {
            Look::Bold if self.is(node, &["b", "strong"]) => word("bold"),
            Look::Italic if self.is(node, &["i", "em"]) => word("italic"),
            _ => None,
        }
    }

    /// <https://w3c.github.io/editing/docs/execCommand/#clear-the-value>
    pub fn clear_value(&mut self, element: NodeId, look: Look) -> Vec<NodeId> {
        if !self.is_editable(element) || self.specified(element, look).is_none() {
            return Vec::new();
        }
        // A link that goes nowhere is only kept for how it looks.
        let is_link = matches!(look, Look::Link | Look::Unlink);
        if self.is_simple(element) || is_link && self.is_only_link(element) {
            let children = self.children(element);
            if let Some(parent) = self.parent(element) {
                for child in &children {
                    self.carry(*child, parent, Some(element));
                }
                self.remove(element);
            }
            return children;
        }
        if matches!(look, Look::Strike | Look::Underline) {
            for property in ["text-decoration", "text-decoration-line"] {
                if let Some(set) = self.own_style(element, property) {
                    let line = look.activated()[0];
                    let rest: Vec<&str> = set.split(' ').filter(|word| *word != line).collect();
                    let rest = rest.join(" ");
                    self.set_style(
                        element,
                        property,
                        Some(&rest).filter(|r| !r.is_empty()).map(String::as_str),
                    );
                }
            }
        }
        if let Some(property) = look.property() {
            self.set_style(element, property, None);
        }
        if matches!(look, Look::Subscript | Look::Superscript) {
            self.set_style(element, "vertical-align", None);
        }
        let attribute = match look {
            Look::Color => Some("color"),
            Look::Font => Some("face"),
            Look::Size => Some("size"),
            _ => None,
        };
        if let Some(name) = attribute.filter(|_| self.is(element, &["font"])) {
            self.set_attribute(element, name, None);
        }
        if is_link {
            self.set_attribute(element, "href", None);
            let has_others = {
                let tree = self.tree();
                let element = tree.element(element);
                element.is_some_and(|e| e.attributes.iter().any(|a| !matches!(&*a.name, "style" | "class")))
            };
            return if has_others { Vec::new() } else { vec![self.rename(element, "span")] };
        }
        if self.specified(element, look).is_none() {
            return Vec::new();
        }
        vec![self.rename(element, "span")]
    }

    /// Whether nothing would be left of a link without its address.
    fn is_only_link(&self, element: NodeId) -> bool {
        const KNOWN: &[&str] = &["class", "download", "href", "hreflang", "ping", "rel", "target", "title"];
        let tree = self.tree();
        let element = tree.element(element);
        element.is_some_and(|e| e.attributes.iter().all(|a| KNOWN.contains(&a.name.as_str())))
    }

    /// Takes a value from what is around a node, and gives it to everything
    /// else in there:
    /// <https://w3c.github.io/editing/docs/execCommand/#push-down-values>
    fn push_down(&mut self, node: NodeId, look: Look, new: Option<&str>) {
        let is_alike = |editor: &Self, node| look.is_alike(editor.effective(node, look).as_deref(), new);
        if is_alike(self, node) {
            return;
        }
        self.split_simple(node, look);
        if is_alike(self, node) {
            return;
        }
        let Some(parent) = self.parent(node).filter(|parent| self.is_element(*parent)) else { return };
        let around = self.inclusive_ancestors(parent).into_iter();
        let mut around: Vec<NodeId> =
            around.take_while(|outer| self.is_editable(*outer) && !is_alike(self, *outer)).collect();
        let Some(top) = around.last().copied() else { return };
        let mut spread = self.specified(top, look);
        if spread.is_none() && new.is_some() {
            return;
        }
        if new.is_some() && !self.parent(top).is_some_and(|outer| is_alike(self, outer)) {
            return;
        }
        while let Some(outer) = around.pop() {
            let own = self.specified(outer, look);
            let children = self.children(outer);
            if own.is_some() {
                spread = own;
                self.clear_value(outer, look);
            }
            for child in children {
                let has_own = self.specified(child, look);
                let is_other = has_own.is_some() && !look.is_same(has_own.as_deref(), spread.as_deref());
                if child != node && !is_other && Some(child) != around.last().copied() {
                    self.force(child, look, spread.as_deref(), 0);
                }
            }
        }
    }

    /// Takes a node out of the elements around it that do nothing but give it
    /// another value. They stay around what else is in them.
    fn split_simple(&mut self, node: NodeId, look: Look) {
        let has_value = |outer: &NodeId| self.is_editable(*outer) && self.specified(*outer, look).is_some();
        let is_shift = matches!(look, Look::Subscript | Look::Superscript);
        // Nothing should be raised or lowered twice.
        if is_shift
            && self.inclusive_ancestors(node).iter().skip(1).filter(|outer| has_value(outer)).count() > 1
        {
            return;
        }
        let mut child = node;
        while let Some(outer) = self.parent(child).filter(|outer| self.is_editable(*outer)) {
            // One background can be on another one.
            if look == Look::Highlight && self.children(outer).len() != 1 {
                return;
            }
            if self.is_simple(outer) && self.specified(outer, look).is_some() {
                let above = self.parent(outer);
                self.split_parent(&[child]);
                if self.parent(child) != above {
                    return;
                }
            } else if self.is_inline(outer) && self.children(outer).len() == 1 {
                child = outer;
            } else {
                return;
            }
        }
    }

    /// Moves an element that has a value to the outside of those around it:
    /// <https://w3c.github.io/editing/docs/execCommand/#reorder-modifiable-descendants>
    fn reorder(&mut self, node: NodeId, look: Look, new: &str) {
        let mut candidate = node;
        while self.is_modifiable(candidate, false)
            && let [only] = self.children(candidate).as_slice()
            && self.is_modifiable(*only, false)
            && !(self.is_simple(candidate)
                && look.is_same(self.specified(candidate, look).as_deref(), Some(new)))
        {
            candidate = *only;
        }
        if candidate == node
            || !self.is_simple(candidate)
            || !look.is_same(self.specified(candidate, look).as_deref(), Some(new))
            || !look.is_alike(self.effective(candidate, look).as_deref(), Some(new))
        {
            return;
        }
        let (Some(inner), Some(outer)) = (self.parent(candidate), self.parent(node)) else { return };
        for child in self.children(candidate) {
            self.carry(child, inner, Some(candidate));
        }
        let after = self.next(node);
        self.insert(candidate, outer, after);
        self.carry(node, candidate, None);
    }

    /// Gives a node a value, with an element around it if need be:
    /// <https://w3c.github.io/editing/docs/execCommand/#force-the-value>
    fn force(&mut self, node: NodeId, look: Look, new: Option<&str>, depth: usize) {
        let (Some(new), Some(_)) = (new, self.parent(node)) else { return };
        // Nothing sensible is nested like this.
        if depth > 200 {
            return;
        }
        let is_done = |editor: &Self, node| look.is_alike(editor.effective(node, look).as_deref(), Some(new));
        let fits = self.is_allowed_in_name(node, "span");
        if fits {
            for beside in [self.previous(node), self.next(node)].into_iter().flatten() {
                self.reorder(beside, look, new);
            }
            let name = self.wrapper_name(look);
            let joins = |editor: &Self, node: NodeId| {
                editor.is_simple(node)
                    && (name.is_none_or(|name| editor.is(node, &[name])))
                    && look.is_same(editor.specified(node, look).as_deref(), Some(new))
                    && is_done(editor, node)
            };
            self.wrap(&[node], &joins, &mut |_| None);
        }
        if self.is_invisible(node) || is_done(self, node) {
            return;
        }
        if !fits {
            return self.force_children(node, look, new, depth);
        }
        if self.join_style(node, look, new) {
            return;
        }
        let wrapper = self.wrapper(node, look, new);
        let Some(parent) = self.parent(node) else { return };
        self.insert(wrapper, parent, Some(node));
        if !is_done(self, wrapper) {
            let property = look.property().or(match look {
                Look::Strike | Look::Underline => Some("text-decoration"),
                _ => None,
            });
            if let Some(property) = property {
                self.set_style(wrapper, property, Some(new));
            }
        }
        self.carry(node, wrapper, None);
        if self.is_element(node) && !is_done(self, node) {
            self.carry(node, parent, Some(wrapper));
            self.remove(wrapper);
            self.force_children(node, look, new, depth);
        }
    }

    /// Gives a value to the element around a node, if that is only there for
    /// how the node looks.
    fn join_style(&mut self, node: NodeId, look: Look, new: &str) -> bool {
        let Some(parent) = self.parent(node).filter(|parent| self.is_editable(*parent)) else {
            return false;
        };
        let is_alone = self.children(parent).iter().all(|child| *child == node || self.is_invisible(*child));
        if !is_alone || !self.is_text(node) && !self.is_inline(node) {
            return false;
        }
        let uses_css = self.state.uses_css.get();
        if !uses_css && look != Look::Highlight {
            let name = match look {
                Look::Color => "color",
                Look::Font => "face",
                Look::Size => "size",
                _ => return false,
            };
            if !self.is(parent, &["font"]) || self.own_style(parent, look.property().unwrap_or("")).is_some()
            {
                return false;
            }
            let value = match look {
                Look::Color => match Color::from_css(new).filter(|color| color.a == 255) {
                    Some(Color { r, g, b, .. }) => format!("#{r:02x}{g:02x}{b:02x}"),
                    None => return false,
                },
                Look::Size => match SIZES.iter().position(|(name, _)| *name == new) {
                    Some(at) => (at + 1).to_string(),
                    None => return false,
                },
                _ => new.to_owned(),
            };
            self.set_attribute(parent, name, Some(&value));
            return true;
        }
        if !self.is(parent, &["span", "font", "ins"]) || look == Look::Size && new == "xxx-large" {
            return false;
        }
        match look {
            Look::Underline | Look::Strike => {
                let mut lines = self.style(parent, "text-decoration-line").unwrap_or_default();
                if lines == "none" || lines.is_empty() {
                    new.clone_into(&mut lines);
                } else if look == Look::Underline {
                    lines = format!("{new} {lines}");
                } else {
                    lines = format!("{lines} {new}");
                }
                self.set_style(parent, "text-decoration", Some(&lines));
            }
            _ => match look.property() {
                Some(property) => self.set_style(parent, property, Some(new)),
                None => return false,
            },
        }
        look.is_alike(self.effective(node, look).as_deref(), Some(new))
    }

    fn force_children(&mut self, node: NodeId, look: Look, new: &str, depth: usize) {
        let children = self.children(node).into_iter().filter(|child| {
            let own = self.specified(*child, look);
            own.is_none() || look.is_same(own.as_deref(), Some(new))
        });
        for child in children.collect::<Vec<_>>() {
            self.force(child, look, Some(new), depth + 1);
        }
    }

    /// The name of the element that gives its contents a value, if that is
    /// always the same.
    fn wrapper_name(&self, look: Look) -> Option<&'static str> {
        let uses_css = self.state.uses_css.get();
        Some(match look {
            Look::Bold if !uses_css => "b",
            Look::Italic if !uses_css => "i",
            Look::Underline if !uses_css => "u",
            _ => return None,
        })
    }

    /// The element that gives its contents a value.
    fn wrapper(&mut self, node: NodeId, look: Look, new: &str) -> NodeId {
        let uses_css = self.state.uses_css.get();
        match (look, new) {
            (Look::Bold, "bold") if !uses_css => self.create("b"),
            (Look::Italic, "italic") if !uses_css => self.create("i"),
            (Look::Strike, "line-through") if !uses_css => self.create("strike"),
            (Look::Underline, "underline") if !uses_css => self.create("u"),
            (Look::Subscript | Look::Superscript, "subscript") => self.create("sub"),
            (Look::Subscript | Look::Superscript, "superscript") => self.create("sup"),
            (Look::Color, _) if !uses_css => {
                let color = Color::from_css(new).filter(|color| color.a == 255);
                let Some(color) = color else { return self.create("span") };
                let Color { r, g, b, .. } = color;
                self.font("color", &format!("#{r:02x}{g:02x}{b:02x}"))
            }
            (Look::Font, _) if !uses_css => self.font("face", new),
            (Look::Size, _) if !uses_css || new == "xxx-large" => {
                match SIZES.iter().position(|(name, _)| *name == new) {
                    Some(at) => self.font("size", &(at + 1).to_string()),
                    None => self.create("span"),
                }
            }
            (Look::Link | Look::Unlink, _) => {
                let around = self.inclusive_ancestors(node);
                for outer in around.into_iter().skip(1) {
                    if self.is(outer, &["a"]) && self.is_editable(outer) {
                        self.rename(outer, "span");
                    }
                }
                let link = self.create("a");
                self.set_attribute(link, "href", Some(new));
                link
            }
            _ => self.create("span"),
        }
    }

    fn font(&mut self, attribute: &str, value: &str) -> NodeId {
        let font = self.create("font");
        self.set_attribute(font, attribute, Some(value));
        font
    }

    /// Cuts texts where the selection starts and ends.
    fn split_ends(&mut self) {
        let is_inside = |editor: &Self, (node, offset): (NodeId, u32)| {
            editor.is_text(node) && editor.is_editable(node) && offset != 0 && offset != editor.length(node)
        };
        let (start, end) = self.ends();
        if is_inside(self, start) {
            let new = self.split_text(start.0, start.1);
            let (_, moved) = self.ends();
            let end = if end.0 == start.0 && end.1 > start.1 { (new, end.1 - start.1) } else { moved };
            self.place((new, 0), end);
        }
        let (start, end) = self.ends();
        if is_inside(self, end) {
            self.split_text(end.0, end.1);
            self.place(start, end);
        }
    }

    /// <https://w3c.github.io/editing/docs/execCommand/#set-the-selection's-value>
    pub fn set_value(&mut self, look: Look, new: Option<&str>) {
        if self.first_formattable().is_none() {
            if look.is_switch() {
                self.set_override(Override::State(look, look.is_on(new)));
            }
            match look {
                Look::Subscript => self.unset_state(Look::Superscript),
                Look::Superscript => self.unset_state(Look::Subscript),
                _ => {}
            }
            if new.is_none() {
                self.set_override(Override::Value(look, None));
            } else if !look.is_switch() {
                self.set_override(Override::Value(look, new.map(str::to_owned)));
            }
            return;
        }
        self.split_ends();
        for node in self.effectively_contained() {
            if self.is_element(node) && self.is_editable(node) {
                self.clear_value(node, look);
            }
        }
        // An element stays on the outside if the selection starts or ends in it
        // and nothing outside of it is selected. The other end may be beside it,
        // which is also where a new element leaves the start of a selection.
        let (start, end) = self.ends();
        let selected = self.effectively_contained();
        let around: Vec<NodeId> = {
            let tree = self.tree();
            let is_in = |inner: NodeId, outer: NodeId| tree.is_inclusive_descendant(inner, outer);
            let is_around = |node: NodeId| {
                self.is_element(node)
                    && (is_in(start.0, node) || is_in(end.0, node))
                    && selected.iter().all(|other| is_in(*other, node) || is_in(node, *other))
            };
            selected.iter().copied().filter(|node| is_around(*node)).collect()
        };
        for node in selected {
            if around.contains(&node) {
                continue;
            }
            if self.is_editable(node) {
                self.push_down(node, look, new);
                if self.is_allowed_in_name(node, "span") {
                    self.force(node, look, new, 0);
                }
            }
        }
    }

    // What queries tell.

    fn formattable_values(&self, look: Look) -> Vec<Option<String>> {
        let nodes = self.effectively_contained().into_iter().filter(|node| self.is_formattable(*node));
        nodes.map(|node| self.effective(node, look)).collect()
    }

    pub fn is_look_on(&self, look: Look) -> bool {
        let values = self.formattable_values(look);
        if values.is_empty() {
            return look.is_on(self.effective(self.ends().0.0, look).as_deref());
        }
        values.iter().all(|value| look.is_on(value.as_deref()))
    }

    pub fn is_look_mixed(&self, look: Look) -> bool {
        let values = self.formattable_values(look);
        if matches!(look, Look::Subscript | Look::Superscript)
            && values.iter().any(|value| value.as_deref() == Some("mixed"))
        {
            return true;
        }
        if look.is_switch() {
            let on = values.iter().filter(|value| look.is_on(value.as_deref())).count();
            return on != 0 && on != values.len();
        }
        values.iter().any(|value| !look.is_same(value.as_deref(), values[0].as_deref()))
    }

    pub fn look_value(&self, look: Look) -> String {
        let node = self.first_formattable().unwrap_or(self.ends().0.0);
        let value = self.effective(node, look).unwrap_or_default();
        if look == Look::Size { legacy_size(&value) } else { value }
    }

    // What nodes looked like before they were moved.

    fn nearest_specified(&self, node: NodeId, look: Look) -> Option<Option<String>> {
        let around = self.inclusive_ancestors(node).into_iter().filter(|node| self.is_element(*node));
        around.map(|node| self.specified(node, look)).find(Option::is_some)
    }

    /// <https://w3c.github.io/editing/docs/execCommand/#record-the-values>
    pub fn record_values(&self, nodes: &[NodeId]) -> Recorded {
        let all = nodes.iter().flat_map(|node| RECORDED.iter().map(move |look| (*node, *look)));
        all.map(|(node, look)| (node, look, self.nearest_specified(node, look).flatten())).collect()
    }

    /// <https://w3c.github.io/editing/docs/execCommand/#restore-the-values>
    pub fn restore_values(&mut self, values: &Recorded) {
        for (node, look, value) in values {
            let now = self.nearest_specified(*node, *look).flatten();
            if value.is_none() {
                if now.is_some() {
                    self.push_down(*node, *look, None);
                }
            } else if !look.is_same(now.as_deref(), value.as_deref()) {
                self.force(*node, *look, value.as_deref(), 0);
            }
        }
    }

    /// <https://w3c.github.io/editing/docs/execCommand/#record-current-overrides>
    pub fn record_overrides(&self) -> Vec<Override> {
        let overrides = self.overrides();
        let rank = |known: &Override| match known {
            Override::Value(Look::Link, _) => 0,
            Override::State(look, _) => 1 + SWITCHES.iter().position(|l| l == look).unwrap_or_default(),
            Override::Value(..) => 10,
        };
        let mut overrides = overrides;
        overrides.sort_by_key(rank);
        overrides
    }

    /// <https://w3c.github.io/editing/docs/execCommand/#record-current-states-and-values>
    pub fn record_looks(&self) -> Vec<Override> {
        let Some(node) = self.first_formattable() else { return Vec::new() };
        let mut found = vec![Override::Value(Look::Link, self.effective(node, Look::Link))];
        for look in SWITCHES {
            found.push(Override::State(look, look.is_on(self.effective(node, look).as_deref())));
        }
        for look in [Look::Font, Look::Color, Look::Highlight, Look::Size] {
            found.push(Override::Value(look, self.effective(node, look)));
        }
        found
    }

    /// <https://w3c.github.io/editing/docs/execCommand/#restore-states-and-values>
    pub fn restore_overrides(&mut self, overrides: &[Override]) {
        let Some(mut node) = self.first_formattable() else {
            overrides.iter().for_each(|known| self.set_override(known.clone()));
            return;
        };
        for known in overrides {
            let is_changed = match known {
                Override::State(look, state) => {
                    let differs = self.look_state(*look) != *state;
                    if differs {
                        self.switch(*look);
                    }
                    differs
                }
                Override::Value(_, None) => false,
                Override::Value(look @ Look::Link, Some(value)) => {
                    let now = self.value_override(*look).or_else(|| self.effective(node, *look));
                    let differs = now.as_deref() != Some(value);
                    if differs {
                        self.link(value);
                    }
                    differs
                }
                Override::Value(look @ Look::Size, Some(value)) => {
                    let now = self.value_override(*look).or_else(|| self.effective(node, *look));
                    let differs = !look.is_alike(now.as_deref(), Some(value));
                    if differs {
                        self.set_value(*look, parse_size(&legacy_size(value)));
                    }
                    differs
                }
                Override::Value(look, Some(value)) => {
                    let now = self.value_override(*look).unwrap_or_else(|| self.look_value(*look));
                    let differs = !look.is_same(Some(&now), Some(value));
                    if differs {
                        self.set_value(*look, Some(value));
                    }
                    differs
                }
            };
            if is_changed {
                node = self.first_formattable().unwrap_or(node);
            }
        }
    }

    // The commands.

    pub fn look_state(&self, look: Look) -> bool {
        self.state_override(look).unwrap_or_else(|| self.is_look_on(look))
    }

    pub fn switch(&mut self, look: Look) {
        let is_on = self.look_state(look);
        match look {
            Look::Bold => self.set_value(look, Some(if is_on { "normal" } else { "bold" })),
            Look::Italic => self.set_value(look, Some(if is_on { "normal" } else { "italic" })),
            Look::Subscript | Look::Superscript => {
                self.set_value(look, None);
                if !is_on {
                    self.set_value(look, look.activated().first().copied());
                }
            }
            _ => self.set_value(look, look.activated().first().copied().filter(|_| !is_on)),
        }
    }

    pub fn switches_at(&self, node: NodeId) -> Vec<Override> {
        let state = |look: Look| Override::State(look, look.is_on(self.effective(node, look).as_deref()));
        SWITCHES.into_iter().map(state).collect()
    }

    pub fn switch_look(&mut self, command: &str) {
        self.switch(match command {
            "bold" => Look::Bold,
            "italic" => Look::Italic,
            _ => Look::Underline,
        });
    }

    pub fn link(&mut self, value: &str) -> bool {
        if value.is_empty() {
            return false;
        }
        let mut links: Vec<NodeId> = Vec::new();
        for node in self.effectively_contained() {
            let around = self.inclusive_ancestors(node).into_iter().skip(1);
            let new = around.filter(|outer| self.is(*outer, &["a"]) && !links.contains(outer));
            let new: Vec<NodeId> = new.collect();
            links.extend(new);
        }
        for link in links {
            if self.is_editable(link) && self.attribute(link, "href").is_some() {
                self.set_attribute(link, "href", Some(value));
            }
        }
        let is_done = |node: &NodeId| {
            !self.is_formattable(*node) || self.effective(*node, Look::Link).as_deref() == Some(value)
        };
        if !self.effectively_contained().iter().all(is_done) {
            self.set_value(Look::Link, Some(value));
        }
        true
    }

    pub fn unlink(&mut self) {
        let (start, end) = self.ends();
        let mut links = self.contained(start, end);
        links.extend(self.inclusive_ancestors(start.0));
        links.extend(self.inclusive_ancestors(end.0));
        for link in links {
            if self.is(link, &["a"]) && self.attribute(link, "href").is_some() {
                self.clear_value(link, Look::Unlink);
            }
        }
    }

    pub fn set_color(&mut self, look: Look, value: &str) -> bool {
        let is_color =
            |value: &str| !value.eq_ignore_ascii_case("currentcolor") && Color::from_css(value).is_some();
        let value = if is_color(value) { value.to_owned() } else { format!("#{value}") };
        if !is_color(&value) || value_text("color", &value).is_none() {
            return false;
        }
        self.set_value(look, Some(&value));
        true
    }

    /// <https://w3c.github.io/editing/docs/execCommand/#the-removeformat-command>
    pub fn remove_format(&mut self) {
        let is_format = |editor: &Self, node| editor.is(node, FORMATS) && editor.is_editable(node);
        for node in self.effectively_contained() {
            if is_format(self, node)
                && let Some(parent) = self.parent(node)
            {
                for child in self.children(node) {
                    self.carry(child, parent, Some(node));
                }
                self.remove(node);
            }
        }
        self.split_ends();
        for node in self.effectively_contained() {
            if !self.is_editable(node) {
                continue;
            }
            while let Some(parent) = self
                .parent(node)
                .filter(|parent| is_format(self, *parent) && self.in_same_host(node, *parent))
            {
                self.split_parent(&[node]);
                if self.parent(node) == Some(parent) {
                    break;
                }
            }
        }
        for look in RECORDED {
            self.set_value(look, None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_are_those_of_font_elements() {
        assert_eq!(
            ["2em", "", "4", "+1", "-9", "99", "2.5"].map(parse_size),
            [None, None, Some("large"), Some("large"), Some("x-small"), Some("xxx-large"), Some("small")]
        );
        assert_eq!(["16px", "13px", "100px", "1px", "xx-large"].map(legacy_size), ["3", "2", "7", "1", "6"]);
    }
}
