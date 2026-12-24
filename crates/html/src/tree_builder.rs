//! <https://html.spec.whatwg.org/multipage/parsing.html#tree-construction>

use crate::foreign;
use crate::sanitizer::{Action, Config};
use crate::tokenizer::Doctype;
use crate::{ContentModel, Token, Tokenizer};
use spook_dom::{Attribute, Document, Element, Mode, Namespace, NodeData, NodeId, ShadowOptions};
use std::collections::HashMap;
use std::sync::Arc;

/// Elements nested deeper than this are added as siblings instead. It bounds
/// recursion in every later stage, whatever the page does.
pub const MAX_DEPTH: usize = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InsertionMode {
    Initial,
    BeforeHtml,
    BeforeHead,
    InHead,
    InHeadNoscript,
    AfterHead,
    InBody,
    Text,
    InTable,
    InTableText,
    InCaption,
    InColumnGroup,
    InTableBody,
    InRow,
    InCell,
    InTemplate,
    AfterBody,
    InFrameset,
    AfterFrameset,
    AfterAfterBody,
    AfterAfterFrameset,
}

/// Why the parser stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// The end tag of this `<script>` was read. Prepare it, and run the parser
    /// again once it may go on.
    Script(NodeId),
    /// More input has to come before it can go on.
    Starved,
    Done,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Options {
    /// Whether `<template shadowrootmode>` makes shadow roots.
    pub shadow_roots: bool,
    /// Whether scripts run, so that `<noscript>` is only text.
    pub scripting: bool,
    /// What markup is allowed, if it is sanitized while it is parsed.
    pub sanitizer: Option<Arc<Config>>,
}

/// An HTML parser that can be stopped at each script. It works on a document
/// that others may change in the meantime.
pub struct Parser {
    tokenizer: Tokenizer,
    builder: TreeBuilder,
    /// Where `document.write` adds text, for each script that is running.
    insertion_points: Vec<Option<usize>>,
}

impl Parser {
    /// Parses into `target`, a document node.
    pub fn new(html: &str, target: NodeId, options: Options) -> Self {
        Self {
            tokenizer: Tokenizer::new(html),
            builder: TreeBuilder::new(target, options),
            insertion_points: Vec::new(),
        }
    }

    /// Parses text that only arrives through [`Self::write`], until [`Self::close`].
    pub fn open(target: NodeId, options: Options) -> Self {
        let mut parser = Self::new("", target, options);
        parser.tokenizer.keep_open();
        parser
    }

    /// Waits for more text at the end of what is there.
    pub fn keep_open(&mut self) {
        self.tokenizer.keep_open();
    }

    /// Adds text at the end, which must not happen while a script runs.
    pub fn append(&mut self, text: &str) {
        self.tokenizer.append(text);
    }

    pub fn close(&mut self) {
        self.tokenizer.close();
    }

    pub fn run(&mut self, document: &mut Document) -> Step {
        while !self.builder.stopped {
            let Some(token) = self.tokenizer.next_token() else { return Step::Starved };
            self.builder.had_duplicates = self.tokenizer.had_duplicates;
            let is_end = token == Token::Eof;
            self.builder.process(document, token);
            if let Some(model) = self.builder.content_model.take() {
                self.tokenizer.set_content_model(model);
            }
            self.tokenizer.in_foreign_content = self.builder.is_in_foreign_content(document);
            if let Some(script) = self.builder.script.take() {
                return Step::Script(script);
            }
            if is_end {
                self.builder.stopped = true;
            }
        }
        Step::Done
    }

    /// Says that a script the parser stopped at starts, so that what it writes
    /// goes right after its end tag.
    pub fn enter_script(&mut self) {
        self.insertion_points.push(Some(self.tokenizer.position()));
    }

    pub fn leave_script(&mut self) {
        self.insertion_points.pop();
        self.tokenizer.set_limit(self.insertion_points.last().copied().flatten());
    }

    /// How many lines, and characters in the line that it starts in, come
    /// before the text of the last script.
    pub fn script_start(&self) -> (u32, u32) {
        self.tokenizer.script_start()
    }

    /// Whether `document.write` has somewhere to write to.
    pub fn has_insertion_point(&self) -> bool {
        self.insertion_points.last().is_some_and(Option::is_some)
    }

    /// Adds text at the insertion point, or at the end. The caller then runs
    /// the parser, which reads only as far as that text goes.
    pub fn write(&mut self, text: &str) {
        let Some(Some(at)) = self.insertion_points.last().copied() else {
            self.tokenizer.insert(usize::MAX, text);
            return;
        };
        let end = self.tokenizer.insert(at, text);
        for point in self.insertion_points.iter_mut().flatten().filter(|point| **point >= at) {
            *point += end - at;
        }
    }
}

/// Parses a complete HTML document. Never fails: every input has a tree.
pub fn parse(html: &str) -> Document {
    let mut document = Document::new();
    let target = document.root();
    parse_into(html, &mut document, target);
    document
}

/// Parses a complete document into an empty document node, without running scripts.
pub fn parse_into(html: &str, document: &mut Document, target: NodeId) {
    let options = Options { shadow_roots: true, scripting: false, ..Options::default() };
    parse_into_with(html, document, target, options);
}

/// Parses a complete document with the given options.
pub fn parse_into_with(html: &str, document: &mut Document, target: NodeId, options: Options) {
    let sanitizer = options.sanitizer.clone();
    {
        let mut parser = Parser::new(html, target, options);
        while parser.run(document) != Step::Done {}
    }
    if let Some(config) = sanitizer {
        crate::sanitizer::sanitize_tree(document, target, &config);
    }
}

/// Parses markup as it would be inside of `context`, and returns a fragment
/// with the result: <https://html.spec.whatwg.org/multipage/parsing.html#parsing-html-fragments>
pub fn parse_fragment(document: &mut Document, context: &Element, html: &str, options: Options) -> NodeId {
    let sanitizer = options.sanitizer.clone();
    let mut tokenizer = Tokenizer::new(html);
    if context.namespace == Namespace::Html {
        let model = match context.name.as_str() {
            // There is no start tag, so no end tag can match it.
            "title" | "textarea" => ContentModel::RcData(None),
            "style" | "xmp" | "iframe" | "noembed" | "noframes" | "script" | "plaintext" => {
                ContentModel::PlainText
            }
            "noscript" if options.scripting => ContentModel::PlainText,
            _ => ContentModel::Data,
        };
        tokenizer.set_content_model(model);
    }
    let target = document.create(NodeData::Fragment);
    let html = document.create_element("html", Vec::new());
    document.append(target, html);
    let mut builder = TreeBuilder::new(target, options);
    builder.open.push(html);
    builder.context = Some(context.clone());
    if context.is_html("template") {
        builder.template_modes.push(InsertionMode::InTemplate);
    }
    builder.reset_insertion_mode(document);
    let mut parser = Parser { tokenizer, builder, insertion_points: Vec::new() };
    parser.tokenizer.in_foreign_content = parser.builder.is_in_foreign_content(document);
    while parser.run(document) != Step::Done {}
    while let Some(child) = document.first_child(html) {
        document.append(target, child);
    }
    document.remove(html);
    if let Some(config) = sanitizer {
        crate::sanitizer::sanitize_tree(document, target, &config);
    }
    target
}

#[derive(Clone, Debug)]
enum Formatting {
    Marker,
    Element(NodeId, String, Vec<Attribute>),
}

struct TreeBuilder {
    /// The document node or fragment to build in.
    target: NodeId,
    options: Options,
    /// The stack of open elements.
    open: Vec<NodeId>,
    formatting: Vec<Formatting>,
    template_modes: Vec<InsertionMode>,
    mode: InsertionMode,
    original_mode: InsertionMode,
    head: Option<NodeId>,
    form: Option<NodeId>,
    /// The element a fragment is parsed for.
    context: Option<Element>,
    frameset_ok: bool,
    foster_parenting: bool,
    /// Whether the current tag had two attributes of the same name.
    had_duplicates: bool,
    pending_table_text: String,
    /// Set after `<pre>` and `<textarea>`, whose first newline is ignored.
    skip_newline: bool,
    stopped: bool,
    /// What the tokenizer should do next.
    content_model: Option<ContentModel>,
    /// A script that just ended.
    script: Option<NodeId>,
    /// Where the children of elements the sanitizer replaces go.
    redirects: HashMap<NodeId, (NodeId, Option<NodeId>)>,
}

/// A place for a new node: under a parent, before a sibling or last.
type Place = (NodeId, Option<NodeId>);

impl TreeBuilder {
    fn new(target: NodeId, options: Options) -> Self {
        Self {
            target,
            options,
            open: Vec::new(),
            formatting: Vec::new(),
            template_modes: Vec::new(),
            mode: InsertionMode::Initial,
            original_mode: InsertionMode::Initial,
            head: None,
            form: None,
            context: None,
            frameset_ok: true,
            foster_parenting: false,
            had_duplicates: false,
            pending_table_text: String::new(),
            skip_newline: false,
            stopped: false,
            content_model: None,
            script: None,
            redirects: HashMap::new(),
        }
    }

    // The stack of open elements.

    fn current(&self) -> NodeId {
        self.open.last().copied().unwrap_or(self.target)
    }

    /// The element's local name if it is from HTML, or else nothing.
    fn html_name<'d>(&self, document: &'d Document, id: NodeId) -> &'d str {
        document.element(id).filter(|e| e.namespace == Namespace::Html).map_or("", |e| e.name.as_str())
    }

    fn current_name<'d>(&self, document: &'d Document) -> &'d str {
        self.html_name(document, self.current())
    }

    fn has_open(&self, document: &Document, name: &str) -> bool {
        self.open.iter().any(|n| self.html_name(document, *n) == name)
    }

    /// Whether the parser is parsing template contents.
    fn is_in_template(&self, document: &Document) -> bool {
        self.context.as_ref().is_some_and(|c| c.is_html("template")) || self.has_open(document, "template")
    }

    fn pop(&mut self) {
        self.open.pop();
    }

    /// The nearest open element with one of these names, unless a boundary is
    /// in the way.
    fn position_in_scope(&self, document: &Document, names: &[&str], scope: Scope) -> Option<usize> {
        for index in (0..self.open.len()).rev() {
            let Some(element) = document.element(self.open[index]) else { continue };
            if element.namespace == Namespace::Html && names.contains(&element.name.as_str()) {
                return Some(index);
            }
            if scope.ends_at(element) {
                return None;
            }
        }
        None
    }

    fn in_scope(&self, document: &Document, names: &[&str], scope: Scope) -> bool {
        self.position_in_scope(document, names, scope).is_some()
    }

    fn node_in_scope(&self, document: &Document, node: NodeId) -> bool {
        for open in self.open.iter().rev() {
            if *open == node {
                return true;
            }
            if document.element(*open).is_some_and(|e| Scope::Default.ends_at(e)) {
                return false;
            }
        }
        false
    }

    /// Pops elements until one with one of these names was popped.
    fn pop_until(&mut self, document: &Document, names: &[&str]) {
        while let Some(popped) = self.open.pop() {
            if names.contains(&self.html_name(document, popped)) {
                return;
            }
        }
    }

    /// Pops elements until one with one of these names is the current one.
    fn pop_back_to(&mut self, document: &Document, names: &[&str]) {
        while self.open.len() > 1 && !names.contains(&self.current_name(document)) {
            self.open.pop();
        }
    }

    fn generate_implied_end_tags(&mut self, document: &Document, except: &str) {
        const IMPLIED: [&str; 10] = ["dd", "dt", "li", "optgroup", "option", "p", "rb", "rp", "rt", "rtc"];
        while IMPLIED.contains(&self.current_name(document)) && self.current_name(document) != except {
            self.pop();
        }
    }

    fn close_paragraph(&mut self, document: &Document) {
        if self.in_scope(document, &["p"], Scope::Button) {
            self.generate_implied_end_tags(document, "p");
            self.pop_until(document, &["p"]);
        }
    }

    // Adding nodes.

    fn is_table_part(name: &str) -> bool {
        matches!(name, "table" | "tbody" | "tfoot" | "thead" | "tr")
    }

    /// <https://html.spec.whatwg.org/multipage/parsing.html#appropriate-place-for-inserting-a-node>
    fn place(&self, document: &Document, around: Option<NodeId>) -> Place {
        let around = around.unwrap_or(self.current());
        let mut place = (around, None);
        if self.foster_parenting && Self::is_table_part(self.html_name(document, around)) {
            let last = |name| self.open.iter().rposition(|n| self.html_name(document, *n) == name);
            let (template, table) = (last("template"), last("table"));
            place = match (template, table) {
                (Some(template), table) if table.is_none_or(|table| table < template) => {
                    (self.open[template], None)
                }
                (_, None) => (self.open.first().copied().unwrap_or(self.target), None),
                (_, Some(table)) => match document.parent(self.open[table]) {
                    Some(parent) => (parent, Some(self.open[table])),
                    None => (table.checked_sub(1).map_or(self.target, |below| self.open[below]), None),
                },
            };
        }
        // What is inside a template goes into its content.
        let content = document.element(place.0).and_then(|e| e.extra.as_ref()?.content);
        let mut place = content.map_or(place, |content| (content, None));
        // What the sanitizer replaces with its children is not in the tree:
        // its children go where it would have gone.
        let mut steps = 0u8;
        while let Some(&(parent, before)) = self.redirects.get(&place.0) {
            place = (parent, before);
            steps += 1;
            if steps == 32 {
                place = (self.target, None);
                break;
            }
        }
        if let Some(before) = place.1
            && document.parent(before) != Some(place.0)
        {
            place.1 = None;
        }
        place
    }

    fn create(&self, document: &mut Document, mut element: Element) -> NodeId {
        let owner = document.owner(self.target);
        if element.is_html("template") {
            let content = document.create(NodeData::Fragment);
            document.set_owner(content, owner);
            element.extra_mut().content = Some(content);
        }
        if element.name == "script" && self.context.is_none() {
            let extra = element.extra_mut();
            extra.parser_inserted = true;
            extra.had_duplicates = self.had_duplicates;
        }
        let node = document.create(NodeData::Element(element));
        document.set_owner(node, owner);
        node
    }

    /// Filters the attributes of an element and decides what happens to it.
    fn sanitize_element(&mut self, element: &mut Element) -> Action {
        let Some(config) = self.options.sanitizer.clone() else { return Action::Keep };
        let name = element.name.clone();
        let namespace = element.namespace.uri().map(str::to_owned);
        let action = config.action(&name, namespace.as_deref());
        element.attributes.retain(|attribute| {
            let (local, attr_namespace) = match &attribute.namespace {
                Some(namespace) => (attribute.local_name(), Some(namespace.as_ref())),
                None => (attribute.name.as_str(), None),
            };
            config.allows_attribute(local, attr_namespace, &attribute.value, &name, namespace.as_deref())
        });
        action
    }

    fn insert_element(&mut self, document: &mut Document, mut element: Element) -> NodeId {
        let action = self.sanitize_element(&mut element);
        if self.open.len() >= MAX_DEPTH {
            self.open.pop();
        }
        let place = self.place(document, None);
        let node = self.create(document, element);
        match action {
            Action::Keep => {
                if let Some(form) = self.form
                    && document
                        .element(node)
                        .is_some_and(|e| is_form_associated(e) && e.attr("form").is_none())
                    && !self.is_in_template(document)
                    && document.root_of(place.0) == document.root_of(form)
                    && let Some(element) = document.element_mut(node)
                {
                    element.extra_mut().form = Some(form);
                }
                document.insert_before(place.0, node, place.1);
            }
            Action::Remove => {}
            Action::ReplaceWithChildren => {
                self.redirects.insert(node, place);
            }
        }
        self.open.push(node);
        node
    }

    fn insert(&mut self, document: &mut Document, name: &str, attributes: Vec<Attribute>) -> NodeId {
        self.insert_element(document, Element::new(name, attributes))
    }

    fn insert_data(&self, document: &mut Document, parent: NodeId, before: Option<NodeId>, data: NodeData) {
        let node = document.create(data);
        document.set_owner(node, document.owner(self.target));
        document.insert_before(parent, node, before);
    }

    fn token_allowed(&self, token: &Token) -> bool {
        let Some(config) = self.options.sanitizer.as_deref() else { return true };
        match token {
            Token::Comment(_) => config.allows_comments(),
            Token::ProcessingInstruction(target, _) => config.allows_processing_instruction(target),
            _ => true,
        }
    }

    /// Inserts a comment or processing instruction.
    fn insert_note(&self, document: &mut Document, token: Token) {
        if !self.token_allowed(&token) {
            return;
        }
        let (parent, before) = self.place(document, None);
        self.insert_data(document, parent, before, note(token));
    }

    fn insert_note_in(&self, document: &mut Document, parent: NodeId, token: Token) {
        if !self.token_allowed(&token) {
            return;
        }
        self.insert_data(document, parent, None, note(token));
    }

    fn insert_text(&self, document: &mut Document, text: &str) {
        if text.is_empty() {
            return;
        }
        let (parent, before) = self.place(document, None);
        if matches!(document.data(parent), Some(NodeData::Document(_))) {
            return;
        }
        let previous = match before {
            Some(before) => document.previous_sibling(before),
            None => document.last_child(parent),
        };
        if let Some(previous) = previous
            && matches!(document.data(previous), Some(NodeData::Text(_)))
            && let Some(NodeData::Text(existing)) = document.data_mut(previous)
        {
            existing.push_str(text);
            return;
        }
        self.insert_data(document, parent, before, NodeData::Text(text.to_owned()));
    }

    fn merge_attributes(&self, document: &mut Document, id: NodeId, attributes: Vec<Attribute>) {
        let Some(config) = self.options.sanitizer.clone() else {
            if let Some(element) = document.element_mut(id) {
                for attribute in attributes {
                    if element.attr(&attribute.name).is_none() {
                        element.attributes.push(attribute);
                    }
                }
            }
            return;
        };
        let Some((name, namespace)) =
            document.element(id).map(|e| (e.name.clone(), e.namespace.uri().map(str::to_owned)))
        else {
            return;
        };
        let attributes: Vec<Attribute> = attributes
            .into_iter()
            .filter(|attribute| {
                let (local, attr_namespace) = match &attribute.namespace {
                    Some(namespace) => (attribute.local_name(), Some(namespace.as_ref())),
                    None => (attribute.name.as_str(), None),
                };
                config.allows_attribute(local, attr_namespace, &attribute.value, &name, namespace.as_deref())
            })
            .collect();
        if let Some(element) = document.element_mut(id) {
            for attribute in attributes {
                if element.attr(&attribute.name).is_none() {
                    element.attributes.push(attribute);
                }
            }
        }
    }

    /// Reads what follows as text, up to the end tag.
    fn insert_raw(
        &mut self,
        document: &mut Document,
        name: &str,
        attributes: Vec<Attribute>,
        model: ContentModel,
    ) {
        self.insert(document, name, attributes);
        self.content_model = Some(model);
        self.original_mode = self.mode;
        self.mode = InsertionMode::Text;
    }

    // Active formatting elements.

    /// <https://html.spec.whatwg.org/multipage/parsing.html#push-onto-the-list-of-active-formatting-elements>
    fn push_formatting(&mut self, node: NodeId, name: &str, attributes: Vec<Attribute>) {
        let same = |entry: &Formatting| match entry {
            Formatting::Element(_, other, others) => {
                other == name
                    && others.len() == attributes.len()
                    && attributes.iter().all(|attribute| others.contains(attribute))
            }
            Formatting::Marker => false,
        };
        let start =
            self.formatting.iter().rposition(|e| matches!(e, Formatting::Marker)).map_or(0, |at| at + 1);
        let matching: Vec<usize> =
            (start..self.formatting.len()).filter(|at| same(&self.formatting[*at])).collect();
        if matching.len() >= 3 {
            self.formatting.remove(matching[0]);
        }
        self.formatting.push(Formatting::Element(node, name.to_owned(), attributes));
    }

    fn formatting_position(&self, node: NodeId) -> Option<usize> {
        self.formatting.iter().rposition(|e| matches!(e, Formatting::Element(n, ..) if *n == node))
    }

    /// The last formatting element with a name, after the last marker.
    fn formatting_named(&self, name: &str) -> Option<NodeId> {
        for entry in self.formatting.iter().rev() {
            match entry {
                Formatting::Marker => return None,
                Formatting::Element(node, other, _) if other == name => return Some(*node),
                Formatting::Element(..) => {}
            }
        }
        None
    }

    fn clear_formatting_to_marker(&mut self) {
        while let Some(entry) = self.formatting.pop() {
            if matches!(entry, Formatting::Marker) {
                return;
            }
        }
    }

    fn reconstruct_formatting(&mut self, document: &mut Document) {
        let is_settled = |entry: &Formatting| match entry {
            Formatting::Marker => true,
            Formatting::Element(node, ..) => self.open.contains(node),
        };
        let start = self.formatting.iter().rposition(is_settled).map_or(0, |at| at + 1);
        for index in start..self.formatting.len() {
            let Formatting::Element(_, name, attributes) = &self.formatting[index] else { continue };
            let (name, attributes) = (name.clone(), attributes.clone());
            let node = self.insert(document, &name, attributes.clone());
            self.formatting[index] = Formatting::Element(node, name, attributes);
        }
    }

    /// <https://html.spec.whatwg.org/multipage/parsing.html#adoption-agency-algorithm>
    fn adoption_agency(&mut self, document: &mut Document, subject: &str) {
        if self.current_name(document) == subject && self.formatting_position(self.current()).is_none() {
            self.pop();
            return;
        }
        for _ in 0..8 {
            let Some(formatting) = self.formatting_named(subject) else {
                return self.close_ordinary(document, subject);
            };
            let Some(position) = self.open.iter().position(|n| *n == formatting) else {
                self.formatting.retain(|e| !matches!(e, Formatting::Element(n, ..) if *n == formatting));
                return;
            };
            if !self.node_in_scope(document, formatting) {
                return;
            }
            // Scripts can change the document under the parser, so do not count on
            // the root element being below.
            let Some(ancestor) = position.checked_sub(1).map(|below| self.open[below]) else { return };
            let furthest = (position + 1..self.open.len())
                .find(|at| document.element(self.open[*at]).is_some_and(is_special));
            let Some(furthest_position) = furthest else {
                self.open.truncate(position);
                self.formatting.retain(|e| !matches!(e, Formatting::Element(n, ..) if *n == formatting));
                return;
            };
            let furthest = self.open[furthest_position];
            let mut bookmark = self.formatting_position(formatting).unwrap_or(0);
            let mut last = furthest;
            let mut index = furthest_position;
            let mut count = 0;
            loop {
                count += 1;
                index -= 1;
                let node = self.open[index];
                if node == formatting {
                    break;
                }
                let mut entry = self.formatting_position(node);
                if let Some(at) = entry
                    && count > 3
                {
                    self.formatting.remove(at);
                    if at < bookmark {
                        bookmark -= 1;
                    }
                    entry = None;
                }
                let Some(at) = entry else {
                    self.open.remove(index);
                    continue;
                };
                let Formatting::Element(_, name, attributes) = &self.formatting[at] else { continue };
                let (name, attributes) = (name.clone(), attributes.clone());
                let replacement = self.create(document, Element::new(name.clone(), attributes.clone()));
                self.formatting[at] = Formatting::Element(replacement, name, attributes);
                self.open[index] = replacement;
                if last == furthest {
                    bookmark = at + 1;
                }
                document.append(replacement, last);
                last = replacement;
            }
            let foster = std::mem::replace(&mut self.foster_parenting, true);
            let (parent, before) = self.place(document, Some(ancestor));
            self.foster_parenting = foster;
            document.insert_before(parent, last, before);

            let Some(at) = self.formatting_position(formatting) else { return };
            let Formatting::Element(_, name, attributes) = self.formatting[at].clone() else { return };
            let replacement = self.create(document, Element::new(name.clone(), attributes.clone()));
            while let Some(child) = document.first_child(furthest) {
                document.append(replacement, child);
            }
            document.append(furthest, replacement);
            self.formatting.remove(at);
            if at < bookmark {
                bookmark -= 1;
            }
            let bookmark = bookmark.min(self.formatting.len());
            self.formatting.insert(bookmark, Formatting::Element(replacement, name, attributes));
            self.open.retain(|n| *n != formatting);
            let after = self.open.iter().position(|n| *n == furthest).map_or(self.open.len(), |at| at + 1);
            self.open.insert(after, replacement);
        }
    }

    /// "Any other end tag": closes the nearest match, unless a special element
    /// is in the way.
    fn close_ordinary(&mut self, document: &Document, name: &str) {
        for index in (0..self.open.len()).rev() {
            let Some(element) = document.element(self.open[index]) else { continue };
            if element.is_html(name) {
                self.generate_implied_end_tags(document, name);
                self.open.truncate(index);
                return;
            }
            if is_special(element) {
                return;
            }
        }
    }

    // Insertion modes.

    /// <https://html.spec.whatwg.org/multipage/parsing.html#reset-the-insertion-mode-appropriately>
    fn reset_insertion_mode(&mut self, document: &Document) {
        for index in (0..self.open.len()).rev() {
            let last = index == 0;
            let name = match &self.context {
                Some(context) if last && context.namespace == Namespace::Html => context.name.as_str(),
                Some(_) if last => "",
                _ => self.html_name(document, self.open[index]),
            };
            self.mode = match name {
                "td" | "th" if !last => InsertionMode::InCell,
                "tr" => InsertionMode::InRow,
                "tbody" | "thead" | "tfoot" => InsertionMode::InTableBody,
                "caption" => InsertionMode::InCaption,
                "colgroup" => InsertionMode::InColumnGroup,
                "table" => InsertionMode::InTable,
                "template" => self.template_modes.last().copied().unwrap_or(InsertionMode::InBody),
                "head" if !last => InsertionMode::InHead,
                "body" => InsertionMode::InBody,
                "frameset" => InsertionMode::InFrameset,
                "html" if self.head.is_none() => InsertionMode::BeforeHead,
                "html" => InsertionMode::AfterHead,
                _ if last => InsertionMode::InBody,
                _ => continue,
            };
            return;
        }
    }

    fn is_in_foreign_content(&self, document: &Document) -> bool {
        self.adjusted_current(document).is_some_and(|e| e.namespace != Namespace::Html)
    }

    fn adjusted_current<'s>(&'s self, document: &'s Document) -> Option<&'s Element> {
        match &self.context {
            Some(context) if self.open.len() == 1 => Some(context),
            _ => document.element(*self.open.last()?),
        }
    }

    /// The tree construction dispatcher.
    fn process(&mut self, document: &mut Document, token: Token) {
        let mut token = token;
        if std::mem::take(&mut self.skip_newline)
            && let Token::Text(text) = &mut token
            && text.starts_with('\n')
        {
            text.remove(0);
        }
        if let Token::Text(text) = &token
            && text.is_empty()
        {
            return;
        }
        let is_foreign = self.adjusted_current(document).is_some_and(|current| {
            let starts = |names: &[&str]| matches!(&token, Token::StartTag { name, .. } if names.contains(&name.as_str()));
            let is_tag_or_text = matches!(token, Token::StartTag { .. } | Token::Text(_));
            !(current.namespace == Namespace::Html
                || token == Token::Eof
                || (foreign::is_mathml_text_point(current) && is_tag_or_text && !starts(&["mglyph", "malignmark"]))
                || (current.namespace == Namespace::MathMl
                    && current.name == "annotation-xml"
                    && starts(&["svg"]))
                || (foreign::is_html_point(current) && is_tag_or_text))
        });
        if is_foreign { self.foreign(document, token) } else { self.dispatch(document, self.mode, token) }
    }

    fn again(&mut self, document: &mut Document, token: Token) {
        self.dispatch(document, self.mode, token);
    }

    fn dispatch(&mut self, document: &mut Document, mode: InsertionMode, token: Token) {
        // Every mode treats leading whitespace differently from other text.
        if let Token::Text(text) = &token {
            let splits = !matches!(
                mode,
                InsertionMode::InBody
                    | InsertionMode::Text
                    | InsertionMode::InTemplate
                    | InsertionMode::InTable
                    | InsertionMode::InTableBody
                    | InsertionMode::InRow
                    | InsertionMode::InTableText
                    | InsertionMode::InCaption
                    | InsertionMode::InCell
            );
            let end = text.find(|c: char| !is_whitespace(c)).unwrap_or(text.len());
            if splits && end > 0 && end < text.len() {
                let (space, rest) = text.split_at(end);
                let (space, rest) = (Token::Text(space.to_owned()), Token::Text(rest.to_owned()));
                self.dispatch(document, mode, space);
                return self.again(document, rest);
            }
        }
        match mode {
            InsertionMode::Initial => self.initial(document, token),
            InsertionMode::BeforeHtml => self.before_html(document, token),
            InsertionMode::BeforeHead => self.before_head(document, token),
            InsertionMode::InHead => self.in_head(document, token),
            InsertionMode::InHeadNoscript => self.in_head_noscript(document, token),
            InsertionMode::AfterHead => self.after_head(document, token),
            InsertionMode::InBody => self.in_body(document, token),
            InsertionMode::Text => self.text(document, token),
            InsertionMode::InTable => self.in_table(document, token),
            InsertionMode::InTableText => self.in_table_text(document, token),
            InsertionMode::InCaption => self.in_caption(document, token),
            InsertionMode::InColumnGroup => self.in_column_group(document, token),
            InsertionMode::InTableBody => self.in_table_body(document, token),
            InsertionMode::InRow => self.in_row(document, token),
            InsertionMode::InCell => self.in_cell(document, token),
            InsertionMode::InTemplate => self.in_template(document, token),
            InsertionMode::AfterBody => self.after_body(document, token),
            InsertionMode::InFrameset => self.in_frameset(document, token),
            InsertionMode::AfterFrameset => self.after_frameset(document, token),
            InsertionMode::AfterAfterBody => self.after_after_body(document, token),
            InsertionMode::AfterAfterFrameset => self.after_after_frameset(document, token),
        }
    }

    fn initial(&mut self, document: &mut Document, token: Token) {
        match token {
            Token::Text(text) if is_blank(&text) => {}
            Token::Comment(_) | Token::ProcessingInstruction(..) => {
                self.insert_note_in(document, self.target, token)
            }
            Token::Doctype(doctype) => {
                document.set_mode(self.target, mode_for(&doctype));
                let data = NodeData::Doctype {
                    name: doctype.name,
                    public_id: doctype.public_id.unwrap_or_default(),
                    system_id: doctype.system_id.unwrap_or_default(),
                };
                self.insert_data(document, self.target, None, data);
                self.mode = InsertionMode::BeforeHtml;
            }
            token => {
                document.set_mode(self.target, Mode::Quirks);
                self.mode = InsertionMode::BeforeHtml;
                self.again(document, token);
            }
        }
    }

    fn before_html(&mut self, document: &mut Document, token: Token) {
        match token {
            Token::Doctype(_) => {}
            Token::Comment(_) | Token::ProcessingInstruction(..) => {
                self.insert_note_in(document, self.target, token)
            }
            Token::Text(text) if is_blank(&text) => {}
            Token::StartTag { name, attributes, .. } if name == "html" => {
                self.insert(document, "html", attributes);
                self.mode = InsertionMode::BeforeHead;
            }
            Token::EndTag(name) if !matches!(name.as_str(), "head" | "body" | "html" | "br") => {}
            token => {
                self.insert(document, "html", Vec::new());
                self.mode = InsertionMode::BeforeHead;
                self.again(document, token);
            }
        }
    }

    fn before_head(&mut self, document: &mut Document, token: Token) {
        match token {
            Token::Text(text) if is_blank(&text) => {}
            Token::Comment(_) | Token::ProcessingInstruction(..) => self.insert_note(document, token),
            Token::Doctype(_) => {}
            Token::StartTag { ref name, .. } if name == "html" => self.in_body(document, token),
            Token::StartTag { name, attributes, .. } if name == "head" => {
                self.head = Some(self.insert(document, "head", attributes));
                self.mode = InsertionMode::InHead;
            }
            Token::EndTag(name) if !matches!(name.as_str(), "head" | "body" | "html" | "br") => {}
            token => {
                self.head = Some(self.insert(document, "head", Vec::new()));
                self.mode = InsertionMode::InHead;
                self.again(document, token);
            }
        }
    }

    fn in_head(&mut self, document: &mut Document, token: Token) {
        match token {
            Token::Text(text) if is_blank(&text) => self.insert_text(document, &text),
            Token::Comment(_) | Token::ProcessingInstruction(..) => self.insert_note(document, token),
            Token::Doctype(_) => {}
            Token::StartTag { name, attributes, self_closing } => match name.as_str() {
                "html" => self.in_body(document, Token::StartTag { name, attributes, self_closing }),
                "base" | "basefont" | "bgsound" | "link" | "meta" => {
                    self.insert(document, &name, attributes);
                    self.pop();
                }
                "title" => {
                    self.insert_raw(document, "title", attributes, ContentModel::RcData(Some(name.clone())))
                }
                "noframes" | "style" => {
                    self.insert_raw(document, &name, attributes, ContentModel::RawText(name.clone()));
                }
                "noscript" if self.options.scripting => {
                    self.insert_raw(document, &name, attributes, ContentModel::RawText(name.clone()));
                }
                "noscript" => {
                    self.insert(document, &name, attributes);
                    self.mode = InsertionMode::InHeadNoscript;
                }
                "script" => self.insert_raw(document, "script", attributes, ContentModel::Script),
                "template" => {
                    self.insert_template(document, attributes);
                    self.formatting.push(Formatting::Marker);
                    self.frameset_ok = false;
                    self.mode = InsertionMode::InTemplate;
                    self.template_modes.push(InsertionMode::InTemplate);
                }
                "head" => {}
                _ => {
                    self.pop();
                    self.mode = InsertionMode::AfterHead;
                    self.again(document, Token::StartTag { name, attributes, self_closing });
                }
            },
            Token::EndTag(name) => match name.as_str() {
                "head" => {
                    self.pop();
                    self.mode = InsertionMode::AfterHead;
                }
                "template" => self.close_template(document),
                "body" | "html" | "br" => {
                    self.pop();
                    self.mode = InsertionMode::AfterHead;
                    self.again(document, Token::EndTag(name));
                }
                _ => {}
            },
            token => {
                self.pop();
                self.mode = InsertionMode::AfterHead;
                self.again(document, token);
            }
        }
    }

    fn insert_template(&mut self, document: &mut Document, attributes: Vec<Attribute>) {
        let mut element = Element::new("template", attributes);
        if self.sanitize_element(&mut element) != Action::Keep {
            self.insert_element(document, element);
            return;
        }
        let mode = element.attr("shadowrootmode").unwrap_or("");
        let is_open = mode.eq_ignore_ascii_case("open");
        let host = self.current();
        let can_host = document
            .element(host)
            .is_some_and(|e| e.can_host_shadow() && e.extra.as_ref().is_none_or(|e| e.shadow_root.is_none()));
        if !(self.options.shadow_roots
            && can_host
            && self.open.len() > 1
            && !self.redirects.contains_key(&host))
            || !(is_open || mode.eq_ignore_ascii_case("closed"))
        {
            self.insert_element(document, element);
            return;
        }
        let has = |name| element.attr(name).is_some();
        let options = ShadowOptions {
            open: is_open,
            delegates_focus: has("shadowrootdelegatesfocus"),
            clonable: has("shadowrootclonable"),
            serializable: has("shadowrootserializable"),
            manual_slots: element
                .attr("shadowrootslotassignment")
                .is_some_and(|v| v.eq_ignore_ascii_case("manual")),
            declarative: true,
        };
        let shadow = document.create(NodeData::ShadowRoot { host, options });
        document.set_owner(shadow, document.owner(self.target));
        if let Some(host) = document.element_mut(host) {
            host.extra_mut().shadow_root = Some(shadow);
        }
        // The template itself is not part of the tree, only its content.
        element.extra_mut().content = Some(shadow);
        let template = document.create(NodeData::Element(element));
        self.open.push(template);
    }

    fn close_template(&mut self, document: &mut Document) {
        if !self.has_open(document, "template") {
            return;
        }
        self.generate_implied_end_tags(document, "");
        self.pop_until(document, &["template"]);
        self.clear_formatting_to_marker();
        self.template_modes.pop();
        self.reset_insertion_mode(document);
    }

    fn in_head_noscript(&mut self, document: &mut Document, token: Token) {
        match &token {
            Token::Doctype(_) => return,
            Token::StartTag { name, .. } => match name.as_str() {
                "html" => return self.in_body(document, token),
                "basefont" | "bgsound" | "link" | "meta" | "noframes" | "style" => {
                    return self.in_head(document, token);
                }
                "head" | "noscript" => return,
                _ => {}
            },
            Token::EndTag(name) if name == "noscript" => {
                self.pop();
                self.mode = InsertionMode::InHead;
                return;
            }
            Token::EndTag(name) if name != "br" => return,
            Token::Comment(_) | Token::ProcessingInstruction(..) => return self.in_head(document, token),
            Token::Text(text) if is_blank(text) => return self.in_head(document, token),
            _ => {}
        }
        self.pop();
        self.mode = InsertionMode::InHead;
        self.again(document, token);
    }

    fn after_head(&mut self, document: &mut Document, token: Token) {
        match token {
            Token::Text(text) if is_blank(&text) => self.insert_text(document, &text),
            Token::Comment(_) | Token::ProcessingInstruction(..) => self.insert_note(document, token),
            Token::Doctype(_) => {}
            Token::StartTag { name, attributes, self_closing } => match name.as_str() {
                "html" => self.in_body(document, Token::StartTag { name, attributes, self_closing }),
                "body" => {
                    self.insert(document, "body", attributes);
                    self.frameset_ok = false;
                    self.mode = InsertionMode::InBody;
                }
                "frameset" => {
                    self.insert(document, "frameset", attributes);
                    self.mode = InsertionMode::InFrameset;
                }
                "base" | "basefont" | "bgsound" | "link" | "meta" | "noframes" | "script" | "style"
                | "template" | "title" => {
                    let head = self.head;
                    self.open.extend(head);
                    self.in_head(document, Token::StartTag { name, attributes, self_closing });
                    self.open.retain(|n| Some(*n) != head);
                }
                "head" => {}
                _ => {
                    self.insert(document, "body", Vec::new());
                    self.frameset_ok = true;
                    self.mode = InsertionMode::InBody;
                    self.again(document, Token::StartTag { name, attributes, self_closing });
                }
            },
            Token::EndTag(name) if name == "template" => self.close_template(document),
            Token::EndTag(name) if !matches!(name.as_str(), "body" | "html" | "br") => {}
            token => {
                self.insert(document, "body", Vec::new());
                self.frameset_ok = true;
                self.mode = InsertionMode::InBody;
                self.again(document, token);
            }
        }
    }

    fn in_body(&mut self, document: &mut Document, token: Token) {
        match token {
            Token::Text(text) => {
                let text = if text.contains('\0') { text.replace('\0', "") } else { text };
                if text.is_empty() {
                    return;
                }
                self.reconstruct_formatting(document);
                self.insert_text(document, &text);
                self.frameset_ok &= is_blank(&text);
            }
            Token::Comment(_) | Token::ProcessingInstruction(..) => self.insert_note(document, token),
            Token::Doctype(_) => {}
            Token::StartTag { name, attributes, self_closing } => {
                self.start_tag(document, name, attributes, self_closing);
            }
            Token::EndTag(name) => self.end_tag(document, name),
            Token::Eof if !self.template_modes.is_empty() => self.in_template(document, Token::Eof),
            Token::Eof => self.stopped = true,
        }
    }

    fn start_tag(
        &mut self,
        document: &mut Document,
        name: String,
        attributes: Vec<Attribute>,
        self_closing: bool,
    ) {
        match name.as_str() {
            "html" => {
                if !self.has_open(document, "template")
                    && let Some(html) = self.open.first().copied()
                {
                    self.merge_attributes(document, html, attributes);
                }
            }
            "base" | "basefont" | "bgsound" | "link" | "meta" | "noframes" | "script" | "style"
            | "template" | "title" => {
                self.in_head(document, Token::StartTag { name, attributes, self_closing })
            }
            "body" => {
                if let Some(body) = self.open.get(1).copied()
                    && self.html_name(document, body) == "body"
                    && !self.has_open(document, "template")
                {
                    self.frameset_ok = false;
                    self.merge_attributes(document, body, attributes);
                }
            }
            "frameset" => {
                if let Some(body) = self.open.get(1).copied()
                    && self.html_name(document, body) == "body"
                    && self.frameset_ok
                {
                    document.detach(body);
                    self.open.truncate(1);
                    self.insert(document, "frameset", attributes);
                    self.mode = InsertionMode::InFrameset;
                }
            }
            "address" | "article" | "aside" | "blockquote" | "center" | "details" | "dialog" | "dir"
            | "div" | "dl" | "fieldset" | "figcaption" | "figure" | "footer" | "header" | "hgroup"
            | "main" | "menu" | "nav" | "ol" | "p" | "search" | "section" | "summary" | "ul" => {
                self.close_paragraph(document);
                self.insert(document, &name, attributes);
            }
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                self.close_paragraph(document);
                if HEADINGS.contains(&self.current_name(document)) {
                    self.pop();
                }
                self.insert(document, &name, attributes);
            }
            "pre" | "listing" => {
                self.close_paragraph(document);
                self.insert(document, &name, attributes);
                self.skip_newline = true;
                self.frameset_ok = false;
            }
            "form" => {
                let in_template = self.is_in_template(document);
                if self.form.is_some() && !in_template {
                    return;
                }
                self.close_paragraph(document);
                let form = self.insert(document, "form", attributes);
                if !in_template {
                    self.form = Some(form);
                }
            }
            "li" | "dd" | "dt" => {
                self.frameset_ok = false;
                let siblings: &[&str] = if name == "li" { &["li"] } else { &["dd", "dt"] };
                for index in (0..self.open.len()).rev() {
                    let Some(element) = document.element(self.open[index]) else { continue };
                    if element.namespace == Namespace::Html && siblings.contains(&element.name.as_str()) {
                        let found = element.name.clone();
                        self.generate_implied_end_tags(document, &found);
                        self.pop_until(document, &[&found]);
                        break;
                    }
                    if is_special(element) && !matches!(element.name.as_str(), "address" | "div" | "p") {
                        break;
                    }
                }
                self.close_paragraph(document);
                self.insert(document, &name, attributes);
            }
            "plaintext" => {
                self.close_paragraph(document);
                self.insert(document, "plaintext", attributes);
                self.content_model = Some(ContentModel::PlainText);
            }
            "button" => {
                if self.in_scope(document, &["button"], Scope::Default) {
                    self.generate_implied_end_tags(document, "");
                    self.pop_until(document, &["button"]);
                }
                self.reconstruct_formatting(document);
                self.insert(document, "button", attributes);
                self.frameset_ok = false;
            }
            "a" => {
                if let Some(active) = self.formatting_named("a") {
                    self.adoption_agency(document, "a");
                    self.formatting.retain(|e| !matches!(e, Formatting::Element(n, ..) if *n == active));
                    self.open.retain(|n| *n != active);
                }
                self.reconstruct_formatting(document);
                let node = self.insert(document, "a", attributes.clone());
                self.push_formatting(node, "a", attributes);
            }
            "b" | "big" | "code" | "em" | "font" | "i" | "s" | "small" | "strike" | "strong" | "tt" | "u" => {
                self.reconstruct_formatting(document);
                let node = self.insert(document, &name, attributes.clone());
                self.push_formatting(node, &name, attributes);
            }
            "nobr" => {
                self.reconstruct_formatting(document);
                if self.in_scope(document, &["nobr"], Scope::Default) {
                    self.adoption_agency(document, "nobr");
                    self.reconstruct_formatting(document);
                }
                let node = self.insert(document, "nobr", attributes.clone());
                self.push_formatting(node, "nobr", attributes);
            }
            "applet" | "marquee" | "object" => {
                self.reconstruct_formatting(document);
                self.insert(document, &name, attributes);
                self.formatting.push(Formatting::Marker);
                self.frameset_ok = false;
            }
            "table" => {
                if document.kind(self.target).mode != Mode::Quirks {
                    self.close_paragraph(document);
                }
                self.insert(document, "table", attributes);
                self.frameset_ok = false;
                self.mode = InsertionMode::InTable;
            }
            "area" | "br" | "embed" | "img" | "keygen" | "wbr" => {
                self.reconstruct_formatting(document);
                self.insert(document, &name, attributes);
                self.pop();
                self.frameset_ok = false;
            }
            "input" => {
                if self.context.as_ref().is_some_and(|c| c.is_html("select")) {
                    return;
                }
                if self.in_scope(document, &["select"], Scope::Default) {
                    self.pop_until(document, &["select"]);
                }
                let is_hidden = is_hidden_input(&attributes);
                self.reconstruct_formatting(document);
                self.insert(document, "input", attributes);
                self.pop();
                self.frameset_ok &= is_hidden;
            }
            "param" | "source" | "track" => {
                self.insert(document, &name, attributes);
                self.pop();
            }
            "hr" => {
                self.close_paragraph(document);
                if self.in_scope(document, &["select"], Scope::Default) {
                    self.generate_implied_end_tags(document, "");
                }
                self.insert(document, "hr", attributes);
                self.pop();
                self.frameset_ok = false;
            }
            "image" => self.start_tag(document, "img".to_owned(), attributes, self_closing),
            "textarea" => {
                self.skip_newline = true;
                self.frameset_ok = false;
                self.insert_raw(document, "textarea", attributes, ContentModel::RcData(Some(name.clone())));
            }
            "xmp" => {
                self.close_paragraph(document);
                self.reconstruct_formatting(document);
                self.frameset_ok = false;
                self.insert_raw(document, "xmp", attributes, ContentModel::RawText(name.clone()));
            }
            "iframe" => {
                self.frameset_ok = false;
                self.insert_raw(document, "iframe", attributes, ContentModel::RawText(name.clone()));
            }
            "noembed" => self.insert_raw(document, &name, attributes, ContentModel::RawText(name.clone())),
            "noscript" if self.options.scripting => {
                self.insert_raw(document, &name, attributes, ContentModel::RawText(name.clone()));
            }
            "select" => {
                if self.context.as_ref().is_some_and(|c| c.is_html("select")) {
                    return;
                }
                if self.in_scope(document, &["select"], Scope::Default) {
                    return self.pop_until(document, &["select"]);
                }
                self.reconstruct_formatting(document);
                self.insert(document, "select", attributes);
                self.frameset_ok = false;
            }
            "option" | "optgroup" => {
                if self.in_scope(document, &["select"], Scope::Default) {
                    let except = if name == "option" { "optgroup" } else { "" };
                    self.generate_implied_end_tags(document, except);
                } else if self.current_name(document) == "option" {
                    self.pop();
                }
                self.reconstruct_formatting(document);
                self.insert(document, &name, attributes);
            }
            "rb" | "rtc" | "rp" | "rt" => {
                if self.in_scope(document, &["ruby"], Scope::Default) {
                    let except = if matches!(name.as_str(), "rp" | "rt") { "rtc" } else { "" };
                    self.generate_implied_end_tags(document, except);
                }
                self.insert(document, &name, attributes);
            }
            "math" | "svg" => {
                self.reconstruct_formatting(document);
                let namespace = if name == "svg" { Namespace::Svg } else { Namespace::MathMl };
                self.insert_element(document, foreign::element(name, attributes, namespace));
                if self_closing {
                    self.pop();
                }
            }
            "caption" | "col" | "colgroup" | "frame" | "head" | "tbody" | "td" | "tfoot" | "th" | "thead"
            | "tr" => {}
            _ => {
                self.reconstruct_formatting(document);
                self.insert(document, &name, attributes);
            }
        }
    }

    fn end_tag(&mut self, document: &mut Document, name: String) {
        match name.as_str() {
            "template" => self.close_template(document),
            "body" | "html" => {
                if self.in_scope(document, &["body"], Scope::Default) {
                    self.mode = InsertionMode::AfterBody;
                    if name == "html" {
                        self.again(document, Token::EndTag(name));
                    }
                }
            }
            "address" | "article" | "aside" | "blockquote" | "button" | "center" | "details" | "dialog"
            | "dir" | "div" | "dl" | "fieldset" | "figcaption" | "figure" | "footer" | "header"
            | "hgroup" | "listing" | "main" | "menu" | "nav" | "ol" | "pre" | "search" | "section"
            | "select" | "summary" | "ul" => {
                if self.in_scope(document, &[&name], Scope::Default) {
                    self.generate_implied_end_tags(document, "");
                    self.pop_until(document, &[&name]);
                }
            }
            "form" => {
                if self.is_in_template(document) {
                    if self.in_scope(document, &["form"], Scope::Default) {
                        self.generate_implied_end_tags(document, "");
                        self.pop_until(document, &["form"]);
                    }
                    return;
                }
                let Some(form) = self.form.take().filter(|form| self.node_in_scope(document, *form)) else {
                    return;
                };
                self.generate_implied_end_tags(document, "");
                self.open.retain(|n| *n != form);
            }
            "p" => {
                if !self.in_scope(document, &["p"], Scope::Button) {
                    self.insert(document, "p", Vec::new());
                }
                self.close_paragraph(document);
            }
            "li" | "dd" | "dt" => {
                let scope = if name == "li" { Scope::ListItem } else { Scope::Default };
                if self.in_scope(document, &[&name], scope) {
                    self.generate_implied_end_tags(document, &name);
                    self.pop_until(document, &[&name]);
                }
            }
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                if self.in_scope(document, &HEADINGS, Scope::Default) {
                    self.generate_implied_end_tags(document, "");
                    self.pop_until(document, &HEADINGS);
                }
            }
            "a" | "b" | "big" | "code" | "em" | "font" | "i" | "nobr" | "s" | "small" | "strike"
            | "strong" | "tt" | "u" => self.adoption_agency(document, &name),
            "applet" | "marquee" | "object" => {
                if self.in_scope(document, &[&name], Scope::Default) {
                    self.generate_implied_end_tags(document, "");
                    self.pop_until(document, &[&name]);
                    self.clear_formatting_to_marker();
                }
            }
            "br" => self.start_tag(document, name, Vec::new(), false),
            _ => self.close_ordinary(document, &name),
        }
    }

    fn text(&mut self, document: &mut Document, token: Token) {
        match token {
            Token::Text(text) => self.insert_text(document, &text),
            Token::Eof => {
                if self.current_name(document) == "script"
                    && let Some(script) = document.element_mut(self.current())
                {
                    script.extra_mut().already_started = true;
                }
                self.pop();
                self.mode = self.original_mode;
                self.again(document, Token::Eof);
            }
            _ => {
                let ended = self.current();
                if self.html_name(document, ended) == "script" && self.context.is_none() {
                    self.script = Some(ended);
                }
                self.pop();
                self.mode = self.original_mode;
            }
        }
    }

    fn in_table(&mut self, document: &mut Document, token: Token) {
        match token {
            Token::Text(_)
                if matches!(
                    self.current_name(document),
                    "table" | "tbody" | "template" | "tfoot" | "thead" | "tr"
                ) =>
            {
                self.pending_table_text.clear();
                self.original_mode = self.mode;
                self.mode = InsertionMode::InTableText;
                self.again(document, token);
            }
            Token::Comment(_) | Token::ProcessingInstruction(..) => self.insert_note(document, token),
            Token::Doctype(_) => {}
            Token::StartTag { name, attributes, self_closing } => match name.as_str() {
                "caption" => {
                    self.pop_back_to(document, TABLE_CONTEXT);
                    self.formatting.push(Formatting::Marker);
                    self.insert(document, "caption", attributes);
                    self.mode = InsertionMode::InCaption;
                }
                "colgroup" => {
                    self.pop_back_to(document, TABLE_CONTEXT);
                    self.insert(document, "colgroup", attributes);
                    self.mode = InsertionMode::InColumnGroup;
                }
                "col" => {
                    self.pop_back_to(document, TABLE_CONTEXT);
                    self.insert(document, "colgroup", Vec::new());
                    self.mode = InsertionMode::InColumnGroup;
                    self.again(document, Token::StartTag { name, attributes, self_closing });
                }
                "tbody" | "tfoot" | "thead" => {
                    self.pop_back_to(document, TABLE_CONTEXT);
                    self.insert(document, &name, attributes);
                    self.mode = InsertionMode::InTableBody;
                }
                "td" | "th" | "tr" => {
                    self.pop_back_to(document, TABLE_CONTEXT);
                    self.insert(document, "tbody", Vec::new());
                    self.mode = InsertionMode::InTableBody;
                    self.again(document, Token::StartTag { name, attributes, self_closing });
                }
                "table" => {
                    if self.in_scope(document, &["table"], Scope::Table) {
                        self.pop_until(document, &["table"]);
                        self.reset_insertion_mode(document);
                        self.again(document, Token::StartTag { name, attributes, self_closing });
                    }
                }
                "style" | "script" | "template" => {
                    self.in_head(document, Token::StartTag { name, attributes, self_closing });
                }
                "input" if is_hidden_input(&attributes) => {
                    self.insert(document, "input", attributes);
                    self.pop();
                }
                "form" => {
                    let in_template = self.is_in_template(document);
                    if self.form.is_none() || in_template {
                        let form = self.insert(document, "form", attributes);
                        self.pop();
                        if !in_template {
                            self.form = Some(form);
                        }
                    }
                }
                _ => self.in_table_other(document, Token::StartTag { name, attributes, self_closing }),
            },
            Token::EndTag(name) => match name.as_str() {
                "table" => {
                    if self.in_scope(document, &["table"], Scope::Table) {
                        self.pop_until(document, &["table"]);
                        self.reset_insertion_mode(document);
                    }
                }
                "body" | "caption" | "col" | "colgroup" | "html" | "tbody" | "td" | "tfoot" | "th"
                | "thead" | "tr" => {}
                "template" => self.close_template(document),
                _ => self.in_table_other(document, Token::EndTag(name)),
            },
            Token::Eof => self.in_body(document, Token::Eof),
            token => self.in_table_other(document, token),
        }
    }

    /// Content that does not belong in a table goes before it.
    fn in_table_other(&mut self, document: &mut Document, token: Token) {
        self.foster_parenting = true;
        self.in_body(document, token);
        self.foster_parenting = false;
    }

    fn in_table_text(&mut self, document: &mut Document, token: Token) {
        if let Token::Text(text) = &token {
            self.pending_table_text.extend(text.chars().filter(|c| *c != '\0'));
            return;
        }
        let text = std::mem::take(&mut self.pending_table_text);
        if is_blank(&text) {
            self.insert_text(document, &text);
        } else {
            self.in_table_other(document, Token::Text(text));
        }
        self.mode = self.original_mode;
        self.again(document, token);
    }

    fn close_caption(&mut self, document: &mut Document) -> bool {
        if !self.in_scope(document, &["caption"], Scope::Table) {
            return false;
        }
        self.generate_implied_end_tags(document, "");
        self.pop_until(document, &["caption"]);
        self.clear_formatting_to_marker();
        self.mode = InsertionMode::InTable;
        true
    }

    fn in_caption(&mut self, document: &mut Document, token: Token) {
        match &token {
            Token::EndTag(name) => match name.as_str() {
                "caption" => _ = self.close_caption(document),
                "table" => {
                    if self.close_caption(document) {
                        self.again(document, token);
                    }
                }
                "body" | "col" | "colgroup" | "html" | "tbody" | "td" | "tfoot" | "th" | "thead" | "tr" => {}
                _ => self.in_body(document, token),
            },
            Token::StartTag { name, .. }
                if matches!(
                    name.as_str(),
                    "caption" | "col" | "colgroup" | "tbody" | "td" | "tfoot" | "th" | "thead" | "tr"
                ) =>
            {
                if self.close_caption(document) {
                    self.again(document, token);
                }
            }
            _ => self.in_body(document, token),
        }
    }

    fn in_column_group(&mut self, document: &mut Document, token: Token) {
        match token {
            Token::Text(text) if is_blank(&text) => return self.insert_text(document, &text),
            Token::Comment(_) | Token::ProcessingInstruction(..) => return self.insert_note(document, token),
            Token::Doctype(_) => return,
            Token::Eof => return self.in_body(document, Token::Eof),
            Token::StartTag { ref name, ref attributes, .. } => match name.as_str() {
                "html" => return self.in_body(document, token),
                "col" => {
                    self.insert(document, "col", attributes.clone());
                    return self.pop();
                }
                "template" => return self.in_head(document, token),
                _ => {}
            },
            Token::EndTag(ref name) => match name.as_str() {
                "colgroup" => {
                    if self.current_name(document) == "colgroup" {
                        self.pop();
                        self.mode = InsertionMode::InTable;
                    }
                    return;
                }
                "col" => return,
                "template" => return self.close_template(document),
                _ => {}
            },
            _ => {}
        }
        if self.current_name(document) == "colgroup" {
            self.pop();
            self.mode = InsertionMode::InTable;
            self.again(document, token);
        }
    }

    fn in_table_body(&mut self, document: &mut Document, token: Token) {
        const CONTEXT: &[&str] = &["tbody", "tfoot", "thead", "template", "html"];
        const SECTIONS: &[&str] = &["tbody", "tfoot", "thead"];
        match token {
            Token::StartTag { ref name, ref attributes, .. } => match name.as_str() {
                "tr" => {
                    self.pop_back_to(document, CONTEXT);
                    self.insert(document, "tr", attributes.clone());
                    self.mode = InsertionMode::InRow;
                }
                "th" | "td" => {
                    self.pop_back_to(document, CONTEXT);
                    self.insert(document, "tr", Vec::new());
                    self.mode = InsertionMode::InRow;
                    self.again(document, token);
                }
                "caption" | "col" | "colgroup" | "tbody" | "tfoot" | "thead" => {
                    if self.in_scope(document, SECTIONS, Scope::Table) {
                        self.pop_back_to(document, CONTEXT);
                        self.pop();
                        self.mode = InsertionMode::InTable;
                        self.again(document, token);
                    }
                }
                _ => self.in_table(document, token),
            },
            Token::EndTag(ref name) => match name.as_str() {
                "tbody" | "tfoot" | "thead" => {
                    if self.in_scope(document, &[name], Scope::Table) {
                        self.pop_back_to(document, CONTEXT);
                        self.pop();
                        self.mode = InsertionMode::InTable;
                    }
                }
                "table" => {
                    if self.in_scope(document, SECTIONS, Scope::Table) {
                        self.pop_back_to(document, CONTEXT);
                        self.pop();
                        self.mode = InsertionMode::InTable;
                        self.again(document, token);
                    }
                }
                "body" | "caption" | "col" | "colgroup" | "html" | "td" | "th" | "tr" => {}
                _ => self.in_table(document, token),
            },
            token => self.in_table(document, token),
        }
    }

    fn close_row(&mut self, document: &mut Document) -> bool {
        if !self.in_scope(document, &["tr"], Scope::Table) {
            return false;
        }
        self.pop_back_to(document, &["tr", "template", "html"]);
        self.pop();
        self.mode = InsertionMode::InTableBody;
        true
    }

    fn in_row(&mut self, document: &mut Document, token: Token) {
        match token {
            Token::StartTag { ref name, ref attributes, .. } => match name.as_str() {
                "th" | "td" => {
                    self.pop_back_to(document, &["tr", "template", "html"]);
                    self.insert(document, name, attributes.clone());
                    self.mode = InsertionMode::InCell;
                    self.formatting.push(Formatting::Marker);
                }
                "caption" | "col" | "colgroup" | "tbody" | "tfoot" | "thead" | "tr" => {
                    if self.close_row(document) {
                        self.again(document, token);
                    }
                }
                _ => self.in_table(document, token),
            },
            Token::EndTag(ref name) => match name.as_str() {
                "tr" => _ = self.close_row(document),
                "table" => {
                    if self.close_row(document) {
                        self.again(document, token);
                    }
                }
                "tbody" | "tfoot" | "thead" => {
                    if self.in_scope(document, &[name], Scope::Table) && self.close_row(document) {
                        self.again(document, token);
                    }
                }
                "body" | "caption" | "col" | "colgroup" | "html" | "td" | "th" => {}
                _ => self.in_table(document, token),
            },
            token => self.in_table(document, token),
        }
    }

    fn close_cell(&mut self, document: &mut Document) {
        self.generate_implied_end_tags(document, "");
        self.pop_until(document, &["td", "th"]);
        self.clear_formatting_to_marker();
        self.mode = InsertionMode::InRow;
    }

    fn in_cell(&mut self, document: &mut Document, token: Token) {
        match token {
            Token::EndTag(ref name) => match name.as_str() {
                "td" | "th" => {
                    if self.in_scope(document, &[name], Scope::Table) {
                        self.generate_implied_end_tags(document, "");
                        self.pop_until(document, &[name]);
                        self.clear_formatting_to_marker();
                        self.mode = InsertionMode::InRow;
                    }
                }
                "body" | "caption" | "col" | "colgroup" | "html" => {}
                "table" | "tbody" | "tfoot" | "thead" | "tr" => {
                    if self.in_scope(document, &[name], Scope::Table) {
                        self.close_cell(document);
                        self.again(document, token);
                    }
                }
                _ => self.in_body(document, token),
            },
            Token::StartTag { ref name, .. }
                if matches!(
                    name.as_str(),
                    "caption" | "col" | "colgroup" | "tbody" | "td" | "tfoot" | "th" | "thead" | "tr"
                ) =>
            {
                if self.in_scope(document, &["td", "th"], Scope::Table) {
                    self.close_cell(document);
                    self.again(document, token);
                }
            }
            token => self.in_body(document, token),
        }
    }

    fn in_template(&mut self, document: &mut Document, token: Token) {
        let mode = match &token {
            Token::StartTag { name, .. } => match name.as_str() {
                "base" | "basefont" | "bgsound" | "link" | "meta" | "noframes" | "script" | "style"
                | "template" | "title" => return self.in_head(document, token),
                "caption" | "colgroup" | "tbody" | "tfoot" | "thead" => InsertionMode::InTable,
                "col" => InsertionMode::InColumnGroup,
                "tr" => InsertionMode::InTableBody,
                "td" | "th" => InsertionMode::InRow,
                _ => InsertionMode::InBody,
            },
            Token::EndTag(name) => {
                if name == "template" {
                    self.close_template(document);
                }
                return;
            }
            Token::Eof => {
                if !self.has_open(document, "template") {
                    self.stopped = true;
                    return;
                }
                self.pop_until(document, &["template"]);
                self.clear_formatting_to_marker();
                self.template_modes.pop();
                self.reset_insertion_mode(document);
                return self.again(document, token);
            }
            _ => return self.in_body(document, token),
        };
        self.template_modes.pop();
        self.template_modes.push(mode);
        self.mode = mode;
        self.again(document, token);
    }

    fn after_body(&mut self, document: &mut Document, token: Token) {
        match token {
            Token::Text(ref text) if is_blank(text) => self.in_body(document, token),
            Token::Comment(_) | Token::ProcessingInstruction(..) => {
                let html = self.open.first().copied().unwrap_or(self.target);
                self.insert_note_in(document, html, token);
            }
            Token::Doctype(_) => {}
            Token::StartTag { ref name, .. } if name == "html" => self.in_body(document, token),
            Token::EndTag(name) if name == "html" => {
                if self.context.is_none() {
                    self.mode = InsertionMode::AfterAfterBody;
                }
            }
            Token::Eof => self.stopped = true,
            token => {
                self.mode = InsertionMode::InBody;
                self.again(document, token);
            }
        }
    }

    fn in_frameset(&mut self, document: &mut Document, token: Token) {
        match token {
            Token::Text(text) => {
                self.insert_text(document, &text.chars().filter(|c| is_whitespace(*c)).collect::<String>());
            }
            Token::Comment(_) | Token::ProcessingInstruction(..) => self.insert_note(document, token),
            Token::StartTag { ref name, ref attributes, .. } => match name.as_str() {
                "html" => self.in_body(document, token),
                "frameset" => _ = self.insert(document, "frameset", attributes.clone()),
                "frame" => {
                    self.insert(document, "frame", attributes.clone());
                    self.pop();
                }
                "noframes" => self.in_head(document, token),
                _ => {}
            },
            Token::EndTag(name) if name == "frameset" => {
                if self.open.len() > 1 {
                    self.pop();
                    if self.context.is_none() && self.current_name(document) != "frameset" {
                        self.mode = InsertionMode::AfterFrameset;
                    }
                }
            }
            Token::Eof => self.stopped = true,
            _ => {}
        }
    }

    fn after_frameset(&mut self, document: &mut Document, token: Token) {
        match token {
            Token::Text(text) => {
                self.insert_text(document, &text.chars().filter(|c| is_whitespace(*c)).collect::<String>());
            }
            Token::Comment(_) | Token::ProcessingInstruction(..) => self.insert_note(document, token),
            Token::StartTag { ref name, .. } if name == "html" => self.in_body(document, token),
            Token::StartTag { ref name, .. } if name == "noframes" => self.in_head(document, token),
            Token::EndTag(name) if name == "html" => self.mode = InsertionMode::AfterAfterFrameset,
            Token::Eof => self.stopped = true,
            _ => {}
        }
    }

    fn after_after_body(&mut self, document: &mut Document, token: Token) {
        match token {
            Token::Comment(_) | Token::ProcessingInstruction(..) => {
                self.insert_note_in(document, self.target, token)
            }
            Token::Doctype(_) => self.in_body(document, token),
            Token::Text(ref text) if is_blank(text) => self.in_body(document, token),
            Token::StartTag { ref name, .. } if name == "html" => self.in_body(document, token),
            Token::Eof => self.stopped = true,
            token => {
                self.mode = InsertionMode::InBody;
                self.again(document, token);
            }
        }
    }

    fn after_after_frameset(&mut self, document: &mut Document, token: Token) {
        match token {
            Token::Comment(_) | Token::ProcessingInstruction(..) => {
                self.insert_note_in(document, self.target, token)
            }
            Token::Text(ref text) if is_blank(text) => self.in_body(document, token),
            Token::StartTag { ref name, .. } if name == "html" => self.in_body(document, token),
            Token::StartTag { ref name, .. } if name == "noframes" => self.in_head(document, token),
            Token::Eof => self.stopped = true,
            _ => {}
        }
    }

    /// <https://html.spec.whatwg.org/multipage/parsing.html#parsing-main-inforeign>
    fn foreign(&mut self, document: &mut Document, token: Token) {
        match token {
            Token::Text(text) => {
                self.frameset_ok &= text.chars().all(|c| is_whitespace(c) || c == '\0');
                self.insert_text(document, &text.replace('\0', "\u{fffd}"));
            }
            Token::Comment(_) | Token::ProcessingInstruction(..) => self.insert_note(document, token),
            Token::StartTag { name, attributes, self_closing } => {
                let is_font = name == "font"
                    && attributes.iter().any(|a| matches!(a.name.as_str(), "color" | "face" | "size"));
                if is_font || foreign::breaks_out(&name) {
                    self.leave_foreign(document);
                    return self.again(document, Token::StartTag { name, attributes, self_closing });
                }
                let Some(current) = self.adjusted_current(document) else { return };
                let namespace = current.namespace.clone();
                let is_svg_script = namespace == Namespace::Svg && name == "script";
                self.insert_element(document, foreign::element(name, attributes, namespace));
                if self_closing {
                    if is_svg_script && self.context.is_none() {
                        self.script = Some(self.current());
                    }
                    self.pop();
                }
            }
            Token::EndTag(name) => {
                if matches!(name.as_str(), "br" | "p") {
                    self.leave_foreign(document);
                    return self.again(document, Token::EndTag(name));
                }
                let current = self.current();
                if name == "script"
                    && document
                        .element(current)
                        .is_some_and(|e| e.namespace == Namespace::Svg && e.name == "script")
                {
                    if self.context.is_none() {
                        self.script = Some(current);
                    }
                    return self.pop();
                }
                for index in (1..self.open.len()).rev() {
                    let Some(element) = document.element(self.open[index]) else { continue };
                    if element.namespace == Namespace::Html && index != self.open.len() - 1 {
                        return self.again(document, Token::EndTag(name));
                    }
                    if element.name.eq_ignore_ascii_case(&name) {
                        self.open.truncate(index);
                        return;
                    }
                }
            }
            Token::Doctype(_) | Token::Eof => {}
        }
    }

    fn leave_foreign(&mut self, document: &Document) {
        while self.open.len() > 1
            && let Some(element) = document.element(self.current())
            && element.namespace != Namespace::Html
            && !foreign::is_mathml_text_point(element)
            && !foreign::is_html_point(element)
        {
            self.pop();
        }
    }
}

const HEADINGS: [&str; 6] = ["h1", "h2", "h3", "h4", "h5", "h6"];
const TABLE_CONTEXT: &[&str] = &["table", "template", "html"];

/// <https://html.spec.whatwg.org/multipage/parsing.html#has-an-element-in-the-specific-scope>
#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    Default,
    ListItem,
    Button,
    Table,
}

impl Scope {
    fn ends_at(self, element: &Element) -> bool {
        let name = element.name.as_str();
        match &element.namespace {
            Namespace::Html => match name {
                "html" | "table" | "template" => true,
                _ if self == Self::Table => false,
                "applet" | "caption" | "td" | "th" | "marquee" | "object" | "select" => true,
                "ol" | "ul" => self == Self::ListItem,
                "button" => self == Self::Button,
                _ => false,
            },
            _ => self != Self::Table && (foreign::is_mathml_text_point(element) || is_special(element)),
        }
    }
}

fn note(token: Token) -> NodeData {
    match token {
        Token::ProcessingInstruction(target, data) => NodeData::ProcessingInstruction { target, data },
        Token::Comment(text) => NodeData::Comment(text),
        _ => NodeData::Comment(String::new()),
    }
}

fn is_whitespace(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\x0c' | '\r')
}

fn is_blank(text: &str) -> bool {
    text.chars().all(is_whitespace)
}

fn is_hidden_input(attributes: &[Attribute]) -> bool {
    attributes.iter().any(|a| a.name == "type" && a.value.eq_ignore_ascii_case("hidden"))
}

/// <https://html.spec.whatwg.org/multipage/forms.html#form-associated-element>
fn is_form_associated(element: &Element) -> bool {
    element.namespace == Namespace::Html
        && matches!(
            element.name.as_str(),
            "button" | "fieldset" | "input" | "object" | "output" | "select" | "textarea" | "img"
        )
}

/// <https://html.spec.whatwg.org/multipage/parsing.html#special>
fn is_special(element: &Element) -> bool {
    let name = element.name.as_str();
    match element.namespace {
        Namespace::MathMl => matches!(name, "mi" | "mo" | "mn" | "ms" | "mtext" | "annotation-xml"),
        Namespace::Svg => matches!(name, "foreignObject" | "desc" | "title"),
        Namespace::Html => matches!(
            name,
            "address"
                | "applet"
                | "area"
                | "article"
                | "aside"
                | "base"
                | "basefont"
                | "bgsound"
                | "blockquote"
                | "body"
                | "br"
                | "button"
                | "caption"
                | "center"
                | "col"
                | "colgroup"
                | "dd"
                | "details"
                | "dir"
                | "div"
                | "dl"
                | "dt"
                | "embed"
                | "fieldset"
                | "figcaption"
                | "figure"
                | "footer"
                | "form"
                | "frame"
                | "frameset"
                | "h1"
                | "h2"
                | "h3"
                | "h4"
                | "h5"
                | "h6"
                | "head"
                | "header"
                | "hgroup"
                | "hr"
                | "html"
                | "iframe"
                | "img"
                | "input"
                | "keygen"
                | "li"
                | "link"
                | "listing"
                | "main"
                | "marquee"
                | "menu"
                | "meta"
                | "nav"
                | "noembed"
                | "noframes"
                | "noscript"
                | "object"
                | "ol"
                | "p"
                | "param"
                | "plaintext"
                | "pre"
                | "script"
                | "search"
                | "section"
                | "select"
                | "source"
                | "style"
                | "summary"
                | "table"
                | "tbody"
                | "td"
                | "template"
                | "textarea"
                | "tfoot"
                | "th"
                | "thead"
                | "title"
                | "tr"
                | "track"
                | "ul"
                | "wbr"
                | "xmp"
        ),
        _ => false,
    }
}

/// <https://html.spec.whatwg.org/multipage/parsing.html#the-initial-insertion-mode>
fn mode_for(doctype: &Doctype) -> Mode {
    const QUIRKS: &[&str] = &[
        "+//silmaril//dtd html pro v0r11 19970101//",
        "-//as//dtd html 3.0 aswedit + extensions//",
        "-//advasoft ltd//dtd html 3.0 aswedit + extensions//",
        "-//ietf//dtd html 2.0 level 1//",
        "-//ietf//dtd html 2.0 level 2//",
        "-//ietf//dtd html 2.0 strict level 1//",
        "-//ietf//dtd html 2.0 strict level 2//",
        "-//ietf//dtd html 2.0 strict//",
        "-//ietf//dtd html 2.0//",
        "-//ietf//dtd html 2.1e//",
        "-//ietf//dtd html 3.0//",
        "-//ietf//dtd html 3.2 final//",
        "-//ietf//dtd html 3.2//",
        "-//ietf//dtd html 3//",
        "-//ietf//dtd html level 0//",
        "-//ietf//dtd html level 1//",
        "-//ietf//dtd html level 2//",
        "-//ietf//dtd html level 3//",
        "-//ietf//dtd html strict level 0//",
        "-//ietf//dtd html strict level 1//",
        "-//ietf//dtd html strict level 2//",
        "-//ietf//dtd html strict level 3//",
        "-//ietf//dtd html strict//",
        "-//ietf//dtd html//",
        "-//metrius//dtd metrius presentational//",
        "-//microsoft//dtd internet explorer 2.0 html strict//",
        "-//microsoft//dtd internet explorer 2.0 html//",
        "-//microsoft//dtd internet explorer 2.0 tables//",
        "-//microsoft//dtd internet explorer 3.0 html strict//",
        "-//microsoft//dtd internet explorer 3.0 html//",
        "-//microsoft//dtd internet explorer 3.0 tables//",
        "-//netscape comm. corp.//dtd html//",
        "-//netscape comm. corp.//dtd strict html//",
        "-//o'reilly and associates//dtd html 2.0//",
        "-//o'reilly and associates//dtd html extended 1.0//",
        "-//o'reilly and associates//dtd html extended relaxed 1.0//",
        "-//sq//dtd html 2.0 hotmetal + extensions//",
        "-//softquad software//dtd hotmetal pro 6.0::19990601::extensions to html 4.0//",
        "-//softquad//dtd hotmetal pro 4.0::19971010::extensions to html 4.0//",
        "-//spyglass//dtd html 2.0 extended//",
        "-//sun microsystems corp.//dtd hotjava html//",
        "-//sun microsystems corp.//dtd hotjava strict html//",
        "-//w3c//dtd html 3 1995-03-24//",
        "-//w3c//dtd html 3.2 draft//",
        "-//w3c//dtd html 3.2 final//",
        "-//w3c//dtd html 3.2//",
        "-//w3c//dtd html 3.2s draft//",
        "-//w3c//dtd html 4.0 frameset//",
        "-//w3c//dtd html 4.0 transitional//",
        "-//w3c//dtd html experimental 19960712//",
        "-//w3c//dtd html experimental 970421//",
        "-//w3c//dtd w3 html//",
        "-//w3o//dtd w3 html 3.0//",
        "-//webtechs//dtd mozilla html 2.0//",
        "-//webtechs//dtd mozilla html//",
    ];
    let public = doctype.public_id.as_deref().unwrap_or("").to_ascii_lowercase();
    let system = doctype.system_id.as_deref().map(str::to_ascii_lowercase);
    let html4 = ["-//w3c//dtd html 4.01 frameset//", "-//w3c//dtd html 4.01 transitional//"];
    let html4 = html4.iter().any(|start| public.starts_with(start));
    if doctype.force_quirks
        || doctype.name != "html"
        || matches!(
            public.as_str(),
            "-//w3o//dtd w3 html strict 3.0//en//" | "-/w3c/dtd html 4.0 transitional/en" | "html"
        )
        || system.as_deref() == Some("http://www.ibm.com/data/dtd/v11/ibmxhtml1-transitional.dtd")
        || QUIRKS.iter().any(|start| public.starts_with(start))
        || (html4 && system.is_none())
    {
        Mode::Quirks
    } else if html4
        || public.starts_with("-//w3c//dtd xhtml 1.0 frameset//")
        || public.starts_with("-//w3c//dtd xhtml 1.0 transitional//")
    {
        Mode::LimitedQuirks
    } else {
        Mode::NoQuirks
    }
}
