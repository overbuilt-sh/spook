//! <https://html.spec.whatwg.org/multipage/sanitizer-api.html>
//!
//! The configuration of a sanitizer, and the checks the parser makes while it
//! reads markup. The interface itself is in the bindings, as it sits in
//! windows.

#[path = "sanitizer_defaults.rs"]
mod sanitizer_defaults;

use spook_dom::{Namespace, NodeId};
use std::cmp::Ordering;

use sanitizer_defaults::{
    DEFAULT_ATTRIBUTES, DEFAULT_FOREIGN_ELEMENTS, DEFAULT_HTML_ELEMENTS, EVENT_HANDLER_ATTRIBUTES,
};

/// A local name in a namespace, as the sanitizer config knows names.
/// A namespace that is not given is the null namespace.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Name {
    pub name: String,
    pub namespace: Option<String>,
}

impl Name {
    pub fn new(name: impl Into<String>, namespace: Option<&str>) -> Self {
        Self { name: name.into(), namespace: namespace.map(str::to_owned) }
    }

    fn matches(&self, name: &str, namespace: Option<&str>) -> bool {
        self.name == name && self.namespace.as_deref() == namespace
    }

    fn is(&self, other: &Name) -> bool {
        self.name == other.name && self.namespace == other.namespace
    }
}

/// Namespace first, then the name by code unit: `compare sanitizer items`.
impl Ord for Name {
    fn cmp(&self, other: &Self) -> Ordering {
        self.namespace.cmp(&other.namespace).then_with(|| self.name.cmp(&other.name))
    }
}

impl PartialOrd for Name {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Name {
    pub fn is_data_attribute(&self) -> bool {
        is_data_attribute(&self.name, self.namespace.as_deref())
    }
}

fn is_data_attribute(name: &str, namespace: Option<&str>) -> bool {
    if namespace.is_some() {
        return false;
    }
    let Some(rest) = name.strip_prefix("data-") else { return false };
    if rest.is_empty() || rest.chars().any(|c| c.is_ascii_uppercase()) {
        return false;
    }
    rest.chars().all(is_attribute_name_char)
}

/// <https://html.spec.whatwg.org/multipage/syntax.html#attributes-2>
fn is_attribute_name_char(c: char) -> bool {
    let code = c as u32;
    c != '\u{0}'
        && !c.is_ascii_whitespace()
        && !matches!(c, '\u{1}'..='\u{1f}' | '/' | '>' | '=' | '\u{7f}')
        && !(0xfdd0..=0xfdef).contains(&code)
        && code & 0xffff != 0xffff
        && code & 0xffff != 0xfffe
}

/// An element in the allow-list, with the attributes that only it allows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ElementRule {
    pub name: Name,
    pub attributes: Option<Vec<Name>>,
    pub remove_attributes: Option<Vec<Name>>,
}

impl Ord for ElementRule {
    fn cmp(&self, other: &Self) -> Ordering {
        self.name.cmp(&other.name)
    }
}

impl PartialOrd for ElementRule {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// <https://html.spec.whatwg.org/multipage/sanitizer-api.html#sanitizerconfig>
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Config {
    pub elements: Option<Vec<ElementRule>>,
    pub remove_elements: Option<Vec<Name>>,
    pub replace_with_children: Option<Vec<Name>>,
    pub processing_instructions: Option<Vec<String>>,
    pub remove_processing_instructions: Option<Vec<String>>,
    pub attributes: Option<Vec<Name>>,
    pub remove_attributes: Option<Vec<Name>>,
    pub comments: bool,
    pub data_attributes: Option<bool>,
    pub javascript_urls: bool,
}

/// What the parser does with an element.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Keep,
    Remove,
    ReplaceWithChildren,
}

fn html() -> Option<&'static str> {
    Some(Namespace::HTML)
}

fn svg() -> Option<&'static str> {
    Some(Namespace::SVG)
}

fn mathml() -> Option<&'static str> {
    Some(Namespace::MATHML)
}

impl Config {
    /// <https://html.spec.whatwg.org/multipage/sanitizer-api.html#built-in-safe-default-configuration>
    pub fn default_config() -> Self {
        let mut elements = Vec::with_capacity(DEFAULT_HTML_ELEMENTS.len() + DEFAULT_FOREIGN_ELEMENTS.len());
        for (name, attributes) in DEFAULT_HTML_ELEMENTS {
            elements.push(ElementRule {
                name: Name::new(*name, html()),
                attributes: Some(attributes.iter().map(|a| Name::new(*a, None)).collect()),
                remove_attributes: None,
            });
        }
        for (name, namespace, attributes) in DEFAULT_FOREIGN_ELEMENTS {
            let namespace = if *namespace == "MathML" { mathml() } else { svg() };
            elements.push(ElementRule {
                name: Name::new(*name, namespace),
                attributes: Some(attributes.iter().map(|a| Name::new(*a, None)).collect()),
                remove_attributes: None,
            });
        }
        elements.sort();
        let mut attributes: Vec<Name> = DEFAULT_ATTRIBUTES.iter().map(|a| Name::new(*a, None)).collect();
        attributes.sort();
        Self {
            elements: Some(elements),
            remove_elements: None,
            replace_with_children: None,
            processing_instructions: Some(Vec::new()),
            remove_processing_instructions: None,
            attributes: Some(attributes),
            remove_attributes: None,
            comments: false,
            data_attributes: Some(false),
            javascript_urls: false,
        }
    }

    /// The configuration with every list in order, as `get()` returns it.
    pub fn sorted(&self) -> Self {
        let mut config = self.clone();
        if let Some(elements) = &mut config.elements {
            for rule in elements.iter_mut() {
                if let Some(list) = &mut rule.attributes {
                    list.sort();
                }
                if let Some(list) = &mut rule.remove_attributes {
                    list.sort();
                }
            }
            elements.sort();
        }
        for list in [
            &mut config.remove_elements,
            &mut config.replace_with_children,
            &mut config.attributes,
            &mut config.remove_attributes,
        ]
        .into_iter()
        .flatten()
        {
            list.sort();
        }
        if let Some(list) = &mut config.processing_instructions {
            list.sort();
        }
        if let Some(list) = &mut config.remove_processing_instructions {
            list.sort();
        }
        config
    }

    /// <https://html.spec.whatwg.org/multipage/sanitizer-api.html#sanitizerconfig-valid>
    pub fn is_valid(&self) -> bool {
        if self.elements.is_some() == self.remove_elements.is_some() {
            return false;
        }
        if self.processing_instructions.is_some() == self.remove_processing_instructions.is_some() {
            return false;
        }
        if self.attributes.is_some() == self.remove_attributes.is_some() {
            return false;
        }
        if let Some(elements) = &self.elements {
            if has_duplicates_rule(elements) {
                return false;
            }
        } else if self.remove_elements.as_ref().is_some_and(|list| has_duplicates(list)) {
            return false;
        }
        if self.replace_with_children.as_ref().is_some_and(|list| has_duplicates(list)) {
            return false;
        }
        if let Some(list) = &self.processing_instructions {
            if has_duplicates_str(list) {
                return false;
            }
        } else if self.remove_processing_instructions.as_ref().is_some_and(|list| has_duplicates_str(list)) {
            return false;
        }
        if let Some(list) = &self.attributes {
            if has_duplicates(list) {
                return false;
            }
        } else if self.remove_attributes.as_ref().is_some_and(|list| has_duplicates(list)) {
            return false;
        }
        if let Some(replace) = &self.replace_with_children {
            for name in replace {
                if is_non_replaceable(name) {
                    return false;
                }
                let against = match (&self.elements, &self.remove_elements) {
                    (Some(elements), _) => elements.iter().any(|rule| same_name(&rule.name, name)),
                    (None, Some(list)) => list.iter().any(|item| same_name(item, name)),
                    _ => false,
                };
                if against {
                    return false;
                }
            }
        }
        if let Some(attributes) = &self.attributes {
            if self.data_attributes.is_none() {
                return false;
            }
            if let Some(elements) = &self.elements {
                for rule in elements {
                    if rule.attributes.as_ref().is_some_and(|list| has_duplicates(list)) {
                        return false;
                    }
                    if rule.remove_attributes.as_ref().is_some_and(|list| has_duplicates(list)) {
                        return false;
                    }
                    let local = rule.attributes.as_deref().unwrap_or(&[]);
                    if local.iter().any(|a| attributes.iter().any(|other| same_name(a, other))) {
                        return false;
                    }
                    let removed = rule.remove_attributes.as_deref().unwrap_or(&[]);
                    if removed.iter().any(|a| !attributes.iter().any(|other| same_name(a, other))) {
                        return false;
                    }
                    if self.data_attributes == Some(true) && local.iter().any(Name::is_data_attribute) {
                        return false;
                    }
                }
            }
            if self.data_attributes == Some(true) && attributes.iter().any(Name::is_data_attribute) {
                return false;
            }
        } else {
            if self.data_attributes.is_some() {
                return false;
            }
            if let Some(elements) = &self.elements {
                for rule in elements {
                    if rule.attributes.is_some() && rule.remove_attributes.is_some() {
                        return false;
                    }
                    let local = rule.attributes.as_deref().unwrap_or(&[]);
                    let removed = rule.remove_attributes.as_deref().unwrap_or(&[]);
                    if has_duplicates(local) || has_duplicates(removed) {
                        return false;
                    }
                    let global = self.remove_attributes.as_deref().unwrap_or(&[]);
                    if global.iter().any(|a| local.iter().any(|other| same_name(a, other))) {
                        return false;
                    }
                    if global.iter().any(|a| removed.iter().any(|other| same_name(a, other))) {
                        return false;
                    }
                }
            }
        }
        true
    }

    /// <https://html.spec.whatwg.org/multipage/sanitizer-api.html#remove-unsafe>
    pub fn remove_unsafe(&mut self) -> bool {
        let mut result = false;
        for (name, namespace) in [
            ("base", html()),
            ("embed", html()),
            ("frame", html()),
            ("iframe", html()),
            ("object", html()),
            ("script", html()),
            ("script", svg()),
            ("use", svg()),
        ] {
            if self.remove_element(&Name::new(name, namespace)) {
                result = true;
            }
        }
        for name in EVENT_HANDLER_ATTRIBUTES {
            if self.remove_attribute(&Name::new(*name, None)) {
                result = true;
            }
        }
        if self.javascript_urls {
            result = true;
            self.javascript_urls = false;
        }
        result
    }

    fn remove_from_list(list: &mut Option<Vec<Name>>, name: &Name) -> bool {
        let Some(items) = list else { return false };
        let before = items.len();
        items.retain(|item| !same_name(item, name));
        items.len() != before
    }

    /// <https://html.spec.whatwg.org/multipage/sanitizer-api.html#remove-an-element-from-a-configuration>
    pub fn remove_element(&mut self, name: &Name) -> bool {
        let mut modified = Self::remove_from_list(&mut self.replace_with_children, name);
        if let Some(elements) = &mut self.elements {
            let before = elements.len();
            elements.retain(|rule| !same_name(&rule.name, name));
            if elements.len() != before {
                return true;
            }
            return modified;
        }
        let Some(list) = &mut self.remove_elements else { return modified };
        if list.iter().any(|item| same_name(item, name)) {
            return modified;
        }
        list.push(name.clone());
        modified = true;
        modified
    }

    /// <https://html.spec.whatwg.org/multipage/sanitizer-api.html#remove-an-attribute-from-a-configuration>
    pub fn remove_attribute(&mut self, attribute: &Name) -> bool {
        if let Some(attributes) = &mut self.attributes {
            let mut modified = false;
            let before = attributes.len();
            attributes.retain(|item| !same_name(item, attribute));
            modified |= attributes.len() != before;
            if let Some(elements) = &mut self.elements {
                for rule in elements {
                    if let Some(list) = &mut rule.attributes {
                        let before = list.len();
                        list.retain(|item| !same_name(item, attribute));
                        modified |= list.len() != before;
                    }
                    if let Some(list) = &mut rule.remove_attributes {
                        let before = list.len();
                        list.retain(|item| !same_name(item, attribute));
                        modified |= list.len() != before;
                    }
                }
            }
            return modified;
        }
        if self
            .remove_attributes
            .as_ref()
            .is_some_and(|list| list.iter().any(|item| same_name(item, attribute)))
        {
            return false;
        }
        if let Some(elements) = &mut self.elements {
            for rule in elements {
                if let Some(list) = &mut rule.attributes {
                    list.retain(|item| !same_name(item, attribute));
                }
                if let Some(list) = &mut rule.remove_attributes {
                    list.retain(|item| !same_name(item, attribute));
                }
            }
        }
        let list = self.remove_attributes.get_or_insert_default();
        list.push(attribute.clone());
        true
    }

    /// <https://html.spec.whatwg.org/multipage/sanitizer-api.html#dom-sanitizer-allowattribute>
    pub fn allow_attribute(&mut self, attribute: &Name) -> bool {
        if let Some(attributes) = &mut self.attributes {
            if self.data_attributes == Some(true) && attribute.is_data_attribute() {
                return false;
            }
            if attributes.iter().any(|item| same_name(item, attribute)) {
                return false;
            }
            if let Some(elements) = &mut self.elements {
                for rule in elements {
                    if let Some(list) = &mut rule.attributes {
                        list.retain(|item| !same_name(item, attribute));
                    }
                }
            }
            attributes.push(attribute.clone());
            return true;
        }
        let Some(list) = &mut self.remove_attributes else { return false };
        let before = list.len();
        list.retain(|item| !same_name(item, attribute));
        list.len() != before
    }

    /// <https://html.spec.whatwg.org/multipage/sanitizer-api.html#dom-sanitizer-allowelement>
    pub fn allow_element(&mut self, mut element: ElementRule) -> bool {
        let mut modified = Self::remove_from_list(&mut self.replace_with_children, &element.name);
        if self.elements.is_some() {
            if let Some(attributes) = &self.attributes {
                if let Some(local) = &mut element.attributes {
                    let keep = |item: &Name| {
                        !attributes.iter().any(|a| same_name(a, item))
                            && !(self.data_attributes == Some(true) && item.is_data_attribute())
                    };
                    local.retain(keep);
                    dedupe(local);
                }
                if let Some(removed) = &mut element.remove_attributes {
                    removed.retain(|item| attributes.iter().any(|a| same_name(a, item)));
                    dedupe(removed);
                }
            } else {
                if element.attributes.is_some() {
                    let removed = element.remove_attributes.take().unwrap_or_default();
                    if let Some(local) = &mut element.attributes {
                        local.retain(|item| !removed.iter().any(|a| same_name(a, item)));
                        if let Some(global) = &self.remove_attributes {
                            local.retain(|item| !global.iter().any(|a| same_name(a, item)));
                        }
                        dedupe(local);
                    }
                }
                if let Some(removed) = &mut element.remove_attributes {
                    if let Some(global) = &self.remove_attributes {
                        removed.retain(|item| !global.iter().any(|a| same_name(a, item)));
                    }
                    dedupe(removed);
                }
            }
            let elements = self.elements.get_or_insert_default();
            match elements.iter().position(|rule| same_name(&rule.name, &element.name)) {
                None => {
                    elements.push(element);
                    true
                }
                Some(at) => {
                    if elements.get(at).is_some_and(|current| *current == element) {
                        return modified;
                    }
                    elements.remove(at);
                    elements.push(element);
                    modified = true;
                    modified
                }
            }
        } else {
            if element.attributes.is_some()
                || element.remove_attributes.as_ref().is_some_and(|list| !list.is_empty())
            {
                return false;
            }
            let Some(elements) = &mut self.remove_elements else { return modified };
            let Some(at) = elements.iter().position(|item| same_name(item, &element.name)) else {
                return modified;
            };
            elements.remove(at);
            true
        }
    }

    /// <https://html.spec.whatwg.org/multipage/sanitizer-api.html#dom-sanitizer-replaceelementwithchildren>
    pub fn replace_element_with_children(&mut self, name: &Name) -> bool {
        if is_non_replaceable(name) {
            return false;
        }
        let mut modified = false;
        if let Some(elements) = &mut self.elements {
            let before = elements.len();
            elements.retain(|rule| !same_name(&rule.name, name));
            modified |= elements.len() != before;
        }
        if let Some(list) = &mut self.remove_elements {
            let before = list.len();
            list.retain(|item| !same_name(item, name));
            modified |= list.len() != before;
        }
        let list = self.replace_with_children.get_or_insert_default();
        if !list.iter().any(|item| same_name(item, name)) {
            list.push(name.clone());
            modified = true;
        }
        modified
    }

    pub fn set_comments(&mut self, allow: bool) -> bool {
        if self.comments == allow {
            return false;
        }
        self.comments = allow;
        true
    }

    pub fn set_javascript_urls(&mut self, allow: bool) -> bool {
        if self.javascript_urls == allow {
            return false;
        }
        self.javascript_urls = allow;
        true
    }

    /// <https://html.spec.whatwg.org/multipage/sanitizer-api.html#dom-sanitizer-setdataattributes>
    pub fn set_data_attributes(&mut self, allow: bool) -> bool {
        if self.attributes.is_none() || self.data_attributes == Some(allow) {
            return false;
        }
        if allow {
            if let Some(elements) = &mut self.elements {
                for rule in elements {
                    if let Some(list) = &mut rule.attributes {
                        list.retain(|item| !item.is_data_attribute());
                    }
                }
            }
            if let Some(attributes) = &mut self.attributes {
                attributes.retain(|item| !item.is_data_attribute());
            }
        }
        self.data_attributes = Some(allow);
        true
    }

    pub fn allow_processing_instruction(&mut self, target: &str) -> bool {
        if let Some(list) = &mut self.processing_instructions {
            if list.iter().any(|item| item == target) {
                return false;
            }
            list.push(target.to_owned());
            return true;
        }
        let Some(list) = &mut self.remove_processing_instructions else { return false };
        let before = list.len();
        list.retain(|item| item != target);
        list.len() != before
    }

    pub fn remove_processing_instruction(&mut self, target: &str) -> bool {
        if let Some(list) = &mut self.processing_instructions {
            let before = list.len();
            list.retain(|item| item != target);
            return list.len() != before;
        }
        let Some(list) = &mut self.remove_processing_instructions else { return false };
        if list.iter().any(|item| item == target) {
            return false;
        }
        list.push(target.to_owned());
        true
    }

    // What the parser asks.

    /// <https://html.spec.whatwg.org/multipage/sanitizer-api.html#get-the-sanitizer-action-for-an-element-name>
    pub fn action(&self, name: &str, namespace: Option<&str>) -> Action {
        if self
            .replace_with_children
            .as_ref()
            .is_some_and(|list| list.iter().any(|item| item.matches(name, namespace)))
        {
            return Action::ReplaceWithChildren;
        }
        if let Some(elements) = &self.elements {
            let found = elements.iter().any(|rule| rule.name.matches(name, namespace));
            return if found { Action::Keep } else { Action::Remove };
        }
        if self
            .remove_elements
            .as_ref()
            .is_some_and(|list| list.iter().any(|item| item.matches(name, namespace)))
        {
            return Action::Remove;
        }
        Action::Keep
    }

    /// <https://html.spec.whatwg.org/multipage/sanitizer-api.html#sanitizer-config-allows-an-attribute>
    #[allow(clippy::too_many_arguments)]
    pub fn allows_attribute(
        &self,
        local: &str,
        namespace: Option<&str>,
        value: &str,
        element_local: &str,
        element_namespace: Option<&str>,
    ) -> bool {
        let rule = self.elements.as_ref().and_then(|elements| {
            elements.iter().find(|rule| rule.name.matches(element_local, element_namespace))
        });
        let in_list = |list: &[Name]| list.iter().any(|item| item.matches(local, namespace));
        if rule.and_then(|rule| rule.remove_attributes.as_deref()).is_some_and(in_list) {
            return false;
        }
        if let Some(attributes) = &self.attributes {
            let in_global = in_list(attributes);
            let in_local = rule.and_then(|rule| rule.attributes.as_deref()).is_some_and(in_list);
            let is_data =
                namespace.is_none() && local.starts_with("data-") && self.data_attributes == Some(true);
            if !in_global && !in_local && !is_data {
                return false;
            }
        } else {
            if let Some(local_list) = rule.and_then(|rule| rule.attributes.as_deref())
                && !in_list(local_list)
            {
                return false;
            }
            if self.remove_attributes.as_deref().is_some_and(in_list) {
                return false;
            }
        }
        if self.javascript_urls {
            return true;
        }
        if is_navigating_url_attribute(element_local, element_namespace, local, namespace)
            && contains_javascript_url(value)
        {
            return false;
        }
        if element_namespace == Some(Namespace::MATHML)
            && local == "href"
            && (namespace.is_none() || namespace == Some(Namespace::XLINK))
            && contains_javascript_url(value)
        {
            return false;
        }
        if is_animating_url_attribute(element_local, element_namespace, local)
            && (value == "href" || value == "xlink:href")
        {
            return false;
        }
        true
    }

    pub fn allows_comments(&self) -> bool {
        self.comments
    }

    /// <https://html.spec.whatwg.org/multipage/sanitizer-api.html#sanitizer-config-allows-a-processing-instruction-target>
    pub fn allows_processing_instruction(&self, target: &str) -> bool {
        if let Some(list) = &self.processing_instructions {
            return list.iter().any(|item| item == target);
        }
        if let Some(list) = &self.remove_processing_instructions {
            return !list.iter().any(|item| item == target);
        }
        true
    }
}

fn same_name(a: &Name, b: &Name) -> bool {
    a.is(b)
}

fn has_duplicates(list: &[Name]) -> bool {
    for (i, a) in list.iter().enumerate() {
        if list.iter().skip(i + 1).any(|b| same_name(a, b)) {
            return true;
        }
    }
    false
}

fn has_duplicates_rule(list: &[ElementRule]) -> bool {
    for (i, a) in list.iter().enumerate() {
        if list.iter().skip(i + 1).any(|b| same_name(&a.name, &b.name)) {
            return true;
        }
    }
    false
}

fn has_duplicates_str(list: &[String]) -> bool {
    for (i, a) in list.iter().enumerate() {
        if list.iter().skip(i + 1).any(|b| a == b) {
            return true;
        }
    }
    false
}

fn dedupe(list: &mut Vec<Name>) {
    let mut kept: Vec<Name> = Vec::with_capacity(list.len());
    for item in list.drain(..) {
        if !kept.iter().any(|other| same_name(other, &item)) {
            kept.push(item);
        }
    }
    *list = kept;
}

fn is_non_replaceable(name: &Name) -> bool {
    matches!(
        (name.name.as_str(), name.namespace.as_deref()),
        ("html", Some(Namespace::HTML)) | ("svg", Some(Namespace::SVG)) | ("math", Some(Namespace::MATHML))
    )
}

fn is_navigating_url_attribute(
    element: &str,
    element_namespace: Option<&str>,
    attr: &str,
    namespace: Option<&str>,
) -> bool {
    if namespace.is_some()
        && !(element_namespace == Some(Namespace::SVG) && namespace == Some(Namespace::XLINK))
    {
        return false;
    }
    match element_namespace {
        Some(Namespace::HTML) => {
            namespace.is_none()
                && matches!(
                    (element, attr),
                    ("a" | "area", "href") | ("form", "action") | ("input" | "button", "formaction")
                )
        }
        Some(Namespace::SVG) => {
            element == "a" && attr == "href" && (namespace.is_none() || namespace == Some(Namespace::XLINK))
        }
        _ => false,
    }
}

fn is_animating_url_attribute(element: &str, element_namespace: Option<&str>, attr: &str) -> bool {
    element_namespace == Some(Namespace::SVG)
        && attr == "attributeName"
        && matches!(element, "animate" | "animateTransform" | "set")
}

/// Whether the basic URL parser would find the scheme `javascript` in a value.
fn contains_javascript_url(value: &str) -> bool {
    let trimmed = value.trim_matches(|c: char| c <= ' ');
    let mut index = 0usize;
    let mut same = true;
    for c in trimmed.chars().filter(|c| !matches!(c, '\t' | '\n' | '\r')) {
        if c == ':' {
            return same && index == 10;
        }
        if index == 0 {
            if !c.is_ascii_alphabetic() {
                return false;
            }
        } else if !(c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')) {
            return false;
        }
        if b"javascript".get(index).copied() != Some(c.to_ascii_lowercase() as u8) {
            same = false;
        }
        index = index.saturating_add(1);
        if index > 64 {
            return false;
        }
    }
    false
}

/// Removes what the sanitizer does not allow from an already parsed tree,
/// including template contents and shadow trees. The parser applies the same
/// rules while it reads, and this catches what later parsing steps made.
pub fn sanitize_tree(document: &mut spook_dom::Document, root: NodeId, config: &Config) {
    enum Task {
        Children(NodeId),
        Node(NodeId),
    }
    let mut work = vec![Task::Children(root)];
    let mut budget = document.len().saturating_mul(4).saturating_add(1024);
    while let Some(task) = work.pop() {
        if budget == 0 {
            break;
        }
        budget -= 1;
        match task {
            Task::Children(parent) => {
                let children: Vec<NodeId> = document.children(parent).collect();
                work.extend(children.into_iter().rev().map(Task::Node));
            }
            Task::Node(node) => {
                enum Kind {
                    Remove,
                    Keep,
                    ReplaceWithChildren,
                }
                let kind = match document.data(node) {
                    Some(spook_dom::NodeData::Comment(_)) => {
                        if config.allows_comments() {
                            Kind::Keep
                        } else {
                            Kind::Remove
                        }
                    }
                    Some(spook_dom::NodeData::ProcessingInstruction { target, .. }) => {
                        if config.allows_processing_instruction(target) { Kind::Keep } else { Kind::Remove }
                    }
                    Some(spook_dom::NodeData::Element(element)) => {
                        let name = element.name.clone();
                        let namespace = element.namespace.uri().map(str::to_owned);
                        let element_namespace = namespace.as_deref();
                        let action = config.action(&name, element_namespace);
                        if let Some(element) = document.element_mut(node) {
                            element.attributes.retain(|attribute| {
                                let (local, attr_namespace) = match &attribute.namespace {
                                    Some(namespace) => (attribute.local_name(), Some(namespace.as_ref())),
                                    None => (attribute.name.as_str(), None),
                                };
                                config.allows_attribute(
                                    local,
                                    attr_namespace,
                                    &attribute.value,
                                    &name,
                                    element_namespace,
                                )
                            });
                        }
                        match action {
                            Action::Keep => Kind::Keep,
                            Action::Remove => Kind::Remove,
                            Action::ReplaceWithChildren => Kind::ReplaceWithChildren,
                        }
                    }
                    _ => Kind::Keep,
                };
                match kind {
                    Kind::Remove => document.remove(node),
                    Kind::ReplaceWithChildren => {
                        if let Some(parent) = document.parent(node) {
                            let promoted: Vec<NodeId> = document.children(node).collect();
                            for child in promoted.iter() {
                                document.insert_before(parent, *child, Some(node));
                            }
                            document.remove(node);
                            work.extend(promoted.into_iter().rev().map(Task::Node));
                        }
                    }
                    Kind::Keep => {
                        let (content, shadow) = match document.element(node) {
                            Some(element) => (
                                element.extra.as_ref().and_then(|e| e.content),
                                element.extra.as_ref().and_then(|e| e.shadow_root),
                            ),
                            None => (None, None),
                        };
                        work.push(Task::Children(node));
                        if let Some(content) = content {
                            work.push(Task::Children(content));
                        }
                        if let Some(shadow) = shadow {
                            work.push(Task::Children(shadow));
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_config_is_valid() {
        let config = Config::default_config();
        assert!(config.is_valid());
        assert_eq!(config.action("div", html()), Action::Keep);
        assert_eq!(config.action("script", html()), Action::Remove);
        assert_eq!(config.action("animate", svg()), Action::Remove);
    }

    #[test]
    fn safe_configurations_remove_unsafe_things() {
        let mut config = Config::default_config();
        config.allow_element(ElementRule {
            name: Name::new("script", html()),
            attributes: None,
            remove_attributes: Some(Vec::new()),
        });
        config.allow_attribute(&Name::new("onclick", None));
        config.set_javascript_urls(true);
        config.remove_unsafe();
        assert_eq!(config.action("script", html()), Action::Remove);
        assert!(!config.javascript_urls);
        assert!(!config.allows_attribute("onclick", None, "x", "a", html()));
        assert!(!config.allows_attribute("href", None, " javascript:alert(1)", "a", html()));
    }

    #[test]
    fn javascript_urls_are_normalized_like_urls() {
        for url in
            ["javascript:alert(1)", "JaVaScRiPt:x", " \njavascript:x", "java\tscript:x", "java\nscript:x"]
        {
            assert!(contains_javascript_url(url), "{url:?}");
        }
        for url in ["https://example.com/", "java", "one", "data:text/html,javascript:"] {
            assert!(!contains_javascript_url(url), "{url:?}");
        }
    }

    #[test]
    fn moving_an_element_between_lists() {
        let mut config = Config::default_config();
        assert!(config.remove_element(&Name::new("p", html())));
        assert_eq!(config.action("p", html()), Action::Remove);
        assert!(config.allow_element(ElementRule {
            name: Name::new("p", html()),
            attributes: None,
            remove_attributes: Some(Vec::new()),
        }));
        assert_eq!(config.action("p", html()), Action::Keep);
        assert!(config.replace_element_with_children(&Name::new("p", html())));
        assert_eq!(config.action("p", html()), Action::ReplaceWithChildren);
        assert!(!config.replace_element_with_children(&Name::new("html", html())));
    }
}
