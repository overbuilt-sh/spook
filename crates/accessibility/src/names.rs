//! What things are called: <https://w3c.github.io/accname/#mapping_additional_nd_te>

use crate::native::shows_several;
use crate::reader::{MAX_DEPTH, Showing};
use crate::{Naming, Reader, Role};
use spook_css::{ComputedStyle, Display};
use spook_dom::{Element, Namespace, NodeId};
use spook_layout::{Part, push_transformed};
use std::collections::HashSet;

/// How the search for a name came to something.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Way {
    /// Its own name is wanted.
    Start,
    /// Something names it with an attribute or is a `<label>` and the like.
    Reference,
    /// It is in something whose content is a name.
    Inside,
}

#[derive(Default)]
pub(crate) struct Walk {
    /// Each element counts only once.
    seen: HashSet<NodeId>,
    in_reference: bool,
    /// Whether this is in something hidden that an attribute asks for.
    sees_hidden: bool,
    depth: usize,
    /// The buttons that something has for itself, which have their own names.
    actions: HashSet<NodeId>,
}

/// The text with single spaces only, and none around it.
pub(crate) fn flat(text: &str) -> String {
    text.split(|c: char| c.is_ascii_whitespace())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn is_blank(text: &str) -> bool {
    text.bytes().all(|byte| byte.is_ascii_whitespace())
}

impl Reader<'_> {
    pub fn name(&self, node: NodeId) -> String {
        if self.element(node).is_none() {
            let around = self.source.document.flat_parent(node);
            return around.map(|around| flat(&self.written(node, around))).unwrap_or_default();
        }
        if self.role(node) == Role::None {
            return String::new();
        }
        // ARIA forbids authors to name some things, but who does so wants it
        // heard, and tests expect that.
        let actions = self.linked(node, "aria-actions").into_iter().collect();
        flat(&self.read(node, Way::Start, &mut Walk { actions, ..Walk::default() }))
    }

    /// What the elements say that an attribute names.
    pub(crate) fn referred(&self, node: NodeId, attribute: &str) -> String {
        self.references(node, attribute, &mut Walk::default())
    }

    /// The name that `aria-labelledby` gives.
    pub(crate) fn labelled_by(&self, node: NodeId) -> String {
        self.referred(node, "aria-labelledby")
    }

    fn references(&self, node: NodeId, attribute: &str, walk: &mut Walk) -> String {
        let mut found = Vec::new();
        for target in self.linked(node, attribute) {
            let before = (walk.in_reference, walk.sees_hidden);
            (walk.in_reference, walk.sees_hidden) = (true, self.is_hidden(target));
            found.push(flat(&self.read(target, Way::Reference, walk)));
            (walk.in_reference, walk.sees_hidden) = before;
        }
        found.retain(|text| !text.is_empty());
        found.join(" ")
    }

    /// <https://w3c.github.io/accname/#computation-steps>
    pub(crate) fn read(&self, node: NodeId, way: Way, walk: &mut Walk) -> String {
        let Some(element) = self.element(node) else { return String::new() };
        let is_code = ["script", "style", "template"].iter().any(|name| element.name == *name);
        let is_action = way != Way::Start && walk.actions.contains(&node);
        if is_code || is_action || walk.depth > MAX_DEPTH || (way != Way::Start && !walk.seen.insert(node)) {
            return String::new();
        }
        walk.depth += 1;
        let text = self.read_element(node, element, way, walk);
        walk.depth -= 1;
        text
    }

    fn read_element(&self, node: NodeId, element: &Element, way: Way, walk: &mut Walk) -> String {
        if !walk.sees_hidden && way != Way::Start {
            match self.showing(node) {
                Showing::Yes => {}
                Showing::Invisible => return self.content(node, false, walk),
                Showing::No => return String::new(),
            }
        }
        if !walk.in_reference {
            let text = self.references(node, "aria-labelledby", walk);
            if !text.is_empty() {
                return text;
            }
        }
        let role = self.role(node);
        if way == Way::Inside
            && let Some(value) = self.embedded(node, role, walk)
        {
            return value;
        }
        if !element.is_html("slot") && self.words(node, "aria-label").is_some() {
            return self.attribute(node, "aria-label").unwrap_or_default();
        }
        if way == Way::Reference
            && let Some(value) = self.embedded(node, role, walk).filter(|value| !is_blank(value))
        {
            return value;
        }
        let native = self.native_name(node, element, walk);
        // Authors say with an empty text that there is nothing to tell.
        let is_silent = role == Role::None
            || element.attr("alt").is_some_and(str::is_empty)
                && (element.is_html("area") || element.is_html("input") && element.input_type() == "image");
        if let Some(text) = native.filter(|text| !is_blank(text) || is_silent) {
            return text;
        }
        // What is in the cells of a table is read anyway.
        let is_cell = ["td", "th", "tr"].iter().any(|name| element.is_html(name));
        let text = match role.naming() {
            Naming::Content if way == Way::Start && is_cell && element.attr("role").is_none() => {
                String::new()
            }
            Naming::Content => self.content(node, true, walk),
            _ if way != Way::Start => self.content(node, true, walk),
            Naming::Heading => self.heading(node, walk).unwrap_or_default(),
            _ => String::new(),
        };
        if !is_blank(&text) {
            return text;
        }
        let last = || self.last_name(node, element);
        // Spaces between words are still that.
        self.attribute(node, "title").filter(|title| !is_blank(title)).or_else(last).unwrap_or(text)
    }

    /// What a language has for names: <https://w3c.github.io/html-aam/#accname-computation>
    fn native_name(&self, node: NodeId, element: &Element, walk: &mut Walk) -> Option<String> {
        if element.namespace == Namespace::Svg {
            let title = self.svg_child(node, "title").map(|title| self.source.document.text_content(title));
            let is_old = |name: &str, namespace: Option<&str>| {
                name.ends_with("title") && namespace == Some(Namespace::XLINK)
            };
            let mut attributes = element.attributes.iter();
            let old =
                || attributes.find(|a| is_old(&a.name, a.namespace.as_deref())).map(|a| a.value.clone());
            return title.filter(|title| !is_blank(title)).or_else(old);
        }
        if element.namespace != Namespace::Html {
            return None;
        }
        let mut part = |name: &str| {
            let mut parts = self.source.document.children(node).filter(|child| self.is_html(*child, name));
            let shown = parts.find(|part| walk.sees_hidden || self.showing(*part) == Showing::Yes)?;
            Some(self.read(shown, Way::Reference, walk))
        };
        match element.name.as_str() {
            "img" | "area" => {
                let alt = element.attr("alt").map(str::to_owned);
                alt.or_else(|| self.words(node, "title")).or_else(|| self.figure_caption(node, walk))
            }
            "fieldset" => part("legend"),
            "table" => part("caption"),
            "optgroup" => {
                let first = self.source.document.children(node).find(|child| self.element(*child).is_some());
                let legend =
                    first.filter(|first| self.is_html(*first, "legend")).and_then(|_| part("legend"));
                legend.or_else(|| element.attr("label").map(str::to_owned))
            }
            "option" => element.attr("label").filter(|label| !label.is_empty()).map(str::to_owned),
            "input" | "button" | "meter" | "output" | "progress" | "select" | "textarea" => {
                walk.seen.insert(node);
                let mut found = Vec::new();
                for label in self.labels(node) {
                    if !self.is_hidden(*label) {
                        found.push(flat(&self.read(*label, Way::Reference, walk)));
                    }
                }
                found.retain(|text| !text.is_empty());
                if !found.is_empty() {
                    return Some(found.join(" "));
                }
                let is_button = element.name == "input" && self.role(node) == Role::Button;
                match element.input_type() {
                    "image" if is_button => element.attr("alt").map(str::to_owned),
                    "reset" if is_button => Some(element.attr("value").unwrap_or("Reset").to_owned()),
                    "submit" if is_button => Some(element.attr("value").unwrap_or("Submit").to_owned()),
                    "button" if is_button => element.attr("value").map(str::to_owned),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// The caption of a figure that has nothing but one picture.
    fn figure_caption(&self, picture: NodeId, walk: &mut Walk) -> Option<String> {
        let document = self.source.document;
        let figure = document.ancestors(picture).find(|around| self.is_html(*around, "figure"))?;
        let caption = self.child_named(figure, "figcaption")?;
        let is_other = |node: NodeId| match document.text(node) {
            Some(text) => !is_blank(text),
            None => {
                self.element(node).is_some_and(|_| document.first_child(node).is_none()) && node != picture
            }
        };
        let mut others =
            document.descendants(figure).filter(|n| !document.is_inclusive_descendant(*n, caption));
        (!others.any(is_other)).then(|| self.read(caption, Way::Reference, walk))
    }

    /// What helps if there is no other name.
    fn last_name(&self, node: NodeId, element: &Element) -> Option<String> {
        if element.is_html("input") && element.input_type() == "image" {
            return Some("Submit".to_owned());
        }
        let hint = element
            .attr("placeholder")
            .filter(|_| element.is_text_control() && !is_blank(element.attr("placeholder").unwrap_or("")));
        hint.map(str::to_owned).or_else(|| self.words(node, "aria-placeholder"))
    }

    /// The first heading in something.
    fn heading(&self, node: NodeId, walk: &mut Walk) -> Option<String> {
        let mut next = self.children(node);
        next.reverse();
        while let Some(node) = next.pop() {
            if self.element(node).is_none() || self.showing(node) == Showing::No {
                continue;
            }
            if self.role(node) == Role::Heading {
                return Some(self.read(node, Way::Reference, walk));
            }
            next.extend(self.children(node).into_iter().rev());
        }
        None
    }

    /// The value of a control in the middle of a name.
    fn embedded(&self, node: NodeId, role: Role, walk: &mut Walk) -> Option<String> {
        match role {
            Role::TextBox | Role::SearchBox | Role::ComboBox | Role::ListBox => {}
            Role::Slider | Role::SpinButton | Role::ScrollBar | Role::ProgressBar | Role::Meter => {
                let said = self.words(node, "aria-valuetext").or_else(|| self.words(node, "aria-valuenow"));
                return Some(said.unwrap_or_else(|| self.source.host.value(node)));
            }
            _ => return None,
        }
        let element = self.element(node)?;
        if element.is_text_control() {
            return Some(self.source.host.value(node));
        }
        let chosen = self.chosen(node);
        if !chosen.is_empty() {
            let mut read = |option: NodeId| flat(&self.read(option, Way::Reference, walk));
            return Some(chosen.into_iter().map(&mut read).collect::<Vec<_>>().join(" "));
        }
        // Without a choice, a list is not what it holds.
        Some(if role == Role::ListBox || element.is_html("select") {
            String::new()
        } else {
            self.content(node, true, walk)
        })
    }

    /// The options that are chosen in a list.
    pub(crate) fn chosen(&self, node: NodeId) -> Vec<NodeId> {
        if let Some(select) = self.element(node).filter(|element| element.is_html("select")) {
            let chosen = self.source.document.selected_options(node);
            return if shows_several(select) { chosen } else { chosen.into_iter().take(1).collect() };
        }
        let is_chosen = |node: &NodeId| {
            self.attribute(*node, "aria-selected").is_some_and(|value| value.eq_ignore_ascii_case("true"))
        };
        self.source.document.descendants(node).filter(is_chosen).collect()
    }

    /// What is in an element, with what style sheets add. If that is not
    /// `whole`, only elements in it can be seen.
    fn content(&self, node: NodeId, whole: bool, walk: &mut Walk) -> String {
        if self.skips_content(node) && !walk.sees_hidden {
            return String::new();
        }
        let mut text = String::new();
        if whole {
            self.add_part(node, Part::Marker, &mut text);
            self.add_part(node, Part::Before, &mut text);
        }
        for child in self.children(node) {
            if self.folds_away(node, child) && !walk.sees_hidden {
                continue;
            }
            if self.element(child).is_none() {
                if whole {
                    text.push_str(&self.written(child, node));
                }
                continue;
            }
            let is_apart = self.stands_apart(child);
            let inside = self.read(child, Way::Inside, walk);
            if is_apart {
                text.push(' ');
            }
            text.push_str(&inside);
            if is_apart {
                text.push(' ');
            }
        }
        if whole {
            self.add_part(node, Part::After, &mut text);
        }
        text
    }

    fn add_part(&self, node: NodeId, part: Part, text: &mut String) {
        let Some(style) = self.source.styles.get(&node) else { return };
        let has_parts = style.parts.is_some() || style.display == Display::ListItem;
        let Some(spoken) = has_parts.then(|| self.spoken().get(&(node, part))).flatten() else { return };
        let own = style.parts.as_deref().and_then(|parts| match part {
            Part::Marker => parts.marker.as_deref(),
            Part::Before => parts.before.as_deref(),
            Part::After => parts.after.as_deref(),
        });
        // Words that are only for the ear have nothing to do with those beside
        // them.
        let is_other = own.and_then(|own| own.generated.content.as_deref()?.alternative.as_ref()).is_some();
        let is_apart = is_other || own.is_some_and(|own| part != Part::Marker && !is_inline(own.display));
        if own.is_some_and(|own| !own.visible) {
            return;
        }
        if is_apart {
            text.push(' ');
        }
        transform(spoken, own.filter(|_| part != Part::Marker), text);
        if is_apart {
            text.push(' ');
        }
    }

    /// Whether something is on a line of its own, or at least looks like it.
    pub(crate) fn stands_apart(&self, node: NodeId) -> bool {
        self.is_html(node, "br")
            || self.source.styles.get(&node).is_some_and(|style| !is_inline(style.display))
    }

    /// A text as it shows.
    pub(crate) fn written(&self, node: NodeId, around: NodeId) -> String {
        let mut text = String::new();
        let style = self.source.styles.get(&around);
        transform(self.source.document.text(node).unwrap_or(""), style.map(|style| &**style), &mut text);
        text
    }
}

fn is_inline(display: Display) -> bool {
    matches!(display, Display::Inline | Display::Contents | Display::None | Display::InlineMath)
}

/// Adds a text in the letters that its style asks for. The size of kana is only
/// for the eye, and would make other words of them.
fn transform(text: &str, style: Option<&ComputedStyle>, into: &mut String) {
    let Some(mut transform) = style.map(|style| style.text.transform).filter(|t| t.case.is_some()) else {
        return into.push_str(text);
    };
    (transform.full_width, transform.full_size_kana) = (false, false);
    let mut in_word = false;
    for c in text.chars() {
        push_transformed(into, c, transform, in_word);
        in_word = c.is_alphanumeric() || (in_word && matches!(c, '\'' | '’'));
    }
}
