//! <https://html.spec.whatwg.org/multipage/parsing.html#tree-construction>

use crate::foreign;
use crate::tokenizer::Doctype;
use crate::{ContentModel, Token, Tokenizer};
use spook_dom::{Attribute, Document, Element, Mode, Namespace, NodeData, NodeId, Registry, ShadowOptions};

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
    /// A registered start tag. The host constructs the element, applies
    /// the token's attributes and inserts it before parsing its children.
    Construct {
        node: NodeId,
        parent: NodeId,
        before: Option<NodeId>,
        form: Option<NodeId>,
    },
    /// The host has to update what shows the choice of a `<select>` before
    /// anything else is added. [`Parser::take_choices`] has the elements.
    Choices,
    /// This element, which is somewhere already, is about to be taken from
    /// there. The host updates what refers to places in it.
    Moves(NodeId),
    /// More input has to come before it can go on.
    Starved,
    Done,
}

/// What the parser did to an element that has a part in showing a choice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChoiceChange {
    /// A `<selectedcontent>` was inserted.
    Added(NodeId),
    /// An `<option>` or `<select>` has all of its children:
    /// <https://html.spec.whatwg.org/multipage/parsing.html#the-stack-of-open-elements>
    Closed(NodeId),
}

/// Elements whose end tags can be left out.
const IMPLIED: [&str; 10] = ["dd", "dt", "li", "optgroup", "option", "p", "rb", "rp", "rt", "rtc"];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Options {
    /// Whether `<template shadowrootmode>` makes shadow roots.
    pub shadow_roots: bool,
    /// Whether scripts run, so that `<noscript>` is only text.
    pub scripting: bool,
}

/// How much of what scripts wrote is looked at for each script that the parser
/// waits for, in bytes. Every such script can have written more.
const MAX_WRITTEN: usize = 256 * 1024;

/// What there is to look at while the parser waits for a script:
/// <https://html.spec.whatwg.org/multipage/parsing.html#speculative-html-parsing>
///
/// Each parser here goes on from where the real one waits, in a document of its
/// own that starts with nothing but the elements that are open.
#[derive(Default)]
pub struct Ahead {
    /// For what scripts wrote before text that was looked at already.
    pub written: Option<(Document, Parser)>,
    /// For all the text, if nobody looks at that yet. What comes later goes to
    /// the same parser.
    pub all: Option<(Document, Parser)>,
    /// What came since the last `all`.
    pub more: String,
    /// Whether some of the text may let a picture have several sources.
    pub has_sets: bool,
}

/// An HTML parser that can be stopped at each script. It works on a document
/// that others may change in the meantime.
pub struct Parser {
    tokenizer: Tokenizer,
    builder: TreeBuilder,
    /// Where `document.write` adds text, for each script that is running.
    insertion_points: Vec<Option<usize>>,
    /// A token that waits until the host has dealt with [`Step::Choices`] or
    /// [`Step::Moves`].
    deferred: Option<Token>,
    /// Where the text ends that scripts wrote at an insertion point.
    written: usize,
    /// Whether nobody has looked at that yet.
    is_unseen: bool,
    /// Up to where someone looked at all the text, see [`Self::look_ahead`].
    seen: Option<usize>,
    /// Whether someone else looks at the text that no script wrote.
    is_known: bool,
}

impl Parser {
    /// Parses into `target`, a document node.
    pub fn new(html: &str, target: NodeId, options: Options) -> Self {
        Self {
            tokenizer: Tokenizer::new(html),
            builder: TreeBuilder::new(target, options),
            insertion_points: Vec::new(),
            deferred: None,
            written: 0,
            is_unseen: false,
            seen: None,
            is_known: false,
        }
    }

    /// Parses text that only arrives through [`Self::write`], until [`Self::close`].
    pub fn open(target: NodeId, options: Options) -> Self {
        let mut parser = Self::new("", target, options);
        parser.tokenizer.keep_open();
        parser
    }

    /// Whether an element is among those that new ones may go into.
    pub fn is_open(&self, node: NodeId) -> bool {
        self.builder.open.contains(&node)
    }

    /// An autonomous constructor can return a different instance. Only
    /// built-ins can be void, formatting elements, the head or the form.
    pub fn constructed(&mut self, token: NodeId, instance: NodeId) {
        if let Some(top) = self.builder.open.last_mut().filter(|top| **top == token) {
            *top = instance;
        }
    }

    /// Waits for more text at the end of what is there.
    pub fn keep_open(&mut self) {
        self.tokenizer.keep_open();
    }

    /// The document is one that never has a doctype, and is not old because of
    /// that, such as a file that is no markup or the `srcdoc` of a frame.
    pub fn needs_no_doctype(&mut self) {
        self.builder.needs_no_doctype = true;
    }

    /// Adds text at the end, which must not happen while a script runs.
    pub fn append(&mut self, text: &str) {
        self.tokenizer.append(text);
    }

    pub fn close(&mut self) {
        self.tokenizer.close();
    }

    /// Report slot changes and, when requested, mutation records at each stop.
    pub fn run_for_scripts(&mut self, document: &mut Document, watching: bool) -> (Step, crate::Changes) {
        self.builder.tells_choices = true;
        let result = self.run_unseen(document, watching);
        self.builder.tells_choices = false;
        result
    }

    /// The same without [`Step::Choices`], for documents that nobody sees.
    pub fn run_unseen(&mut self, document: &mut Document, watching: bool) -> (Step, crate::Changes) {
        self.builder.mutations.start(watching);
        let step = self.run(document);
        (step, self.builder.mutations.take())
    }

    /// What [`Step::Choices`] is about, in the order that it happened.
    pub fn take_choices(&mut self) -> Vec<ChoiceChange> {
        std::mem::take(&mut self.builder.choices)
    }

    pub fn run(&mut self, document: &mut Document) -> Step {
        while !self.builder.stopped {
            let Some(token) = self.deferred.take().or_else(|| self.tokenizer.next_token()) else {
                return Step::Starved;
            };
            if self.builder.closes_first(document, &token) {
                self.deferred = Some(token);
                return Step::Choices;
            }
            if let Some(node) = self.builder.moves_first(document, &token) {
                self.deferred = Some(token);
                return Step::Moves(node);
            }
            self.builder.had_duplicates = self.tokenizer.had_duplicates;
            let is_end = token == Token::Eof;
            self.builder.process(document, token);
            if let Some(model) = self.builder.content_model.take() {
                self.tokenizer.set_content_model(model);
                let current = self.builder.current();
                if document.element(current).is_some_and(|element| element.is_html("style")) {
                    let start = self.tokenizer.place();
                    if let Some(element) = document.element_mut(current) {
                        element.extra_mut().text_start = start;
                    }
                }
            }
            self.tokenizer.in_foreign_content = self.builder.is_in_foreign_content(document);
            self.builder.note_closed(is_end);
            if let Some(step) = self.builder.pause.take() {
                return step;
            }
            if is_end {
                self.builder.stopped = true;
            }
            if self.builder.has_choices(document) {
                return Step::Choices;
            }
        }
        Step::Done
    }

    /// Says that a script the parser stopped at starts, so that what it writes
    /// goes right after its end tag.
    pub fn enter_script(&mut self) {
        let point = Some(self.tokenizer.position());
        self.insertion_points.push(point);
        self.tokenizer.set_limit(point);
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
        let before = self.tokenizer.end();
        let end = self.tokenizer.insert(at, text);
        let added = self.tokenizer.end() - before;
        let start = end - added;
        self.written = if self.written > start { self.written + added } else { end };
        self.is_unseen |= added > 0;
        if let Some(seen) = self.seen.as_mut().filter(|seen| **seen >= start) {
            *seen += added;
        }
        for point in self.insertion_points.iter_mut().flatten().filter(|point| **point >= at) {
            *point += end - at;
        }
    }

    // Looking ahead.

    /// Says that someone else looks at the text that no script writes.
    pub fn set_known(&mut self) {
        self.is_known = true;
    }

    pub fn is_known(&self) -> bool {
        self.is_known
    }

    /// The text after a script that this waits for, as far as nobody has looked
    /// at it yet.
    pub fn look_ahead(&mut self, document: &Document) -> Option<Ahead> {
        let (position, end) = (self.tokenizer.position(), self.tokenizer.end());
        // Past that place, the other parser knows less than this one.
        let seen = self.seen.filter(|seen| *seen >= position);
        let mut ahead = Ahead::default();
        if std::mem::take(&mut self.is_unseen) && self.written > position && (self.is_known || seen.is_some())
        {
            let end = self.written.min(position.saturating_add(MAX_WRITTEN));
            ahead.written = Some(self.branch(document, end));
        }
        if !self.is_known {
            match seen {
                Some(seen) => self.tokenizer.between(seen, end).clone_into(&mut ahead.more),
                None if end > position => ahead.all = Some(self.branch(document, end)),
                None => {}
            }
            if seen.is_some() || ahead.all.is_some() {
                self.seen = Some(end);
            }
        }
        if ahead.written.is_none() && ahead.all.is_none() && ahead.more.is_empty() {
            return None;
        }
        let end = if self.is_known { self.written } else { end };
        ahead.has_sets = self.tokenizer.between(position, end).contains("srcset");
        Some(ahead)
    }

    /// A parser that goes on from here up to `end`, and its document.
    fn branch(&self, document: &Document, end: usize) -> (Document, Self) {
        let mut copy = Document::new();
        let root = copy.root();
        copy.set_mode(root, document.kind(self.builder.target).mode);
        let builder = self.builder.branch(document, &mut copy);
        let parser = Self {
            tokenizer: self.tokenizer.branch(end),
            builder,
            deferred: self.deferred.clone(),
            ..Self::new("", root, self.builder.options)
        };
        (copy, parser)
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
    let options = Options { shadow_roots: true, scripting: false };
    let mut parser = Parser::new(html, target, options);
    while parser.run(document) != Step::Done {}
}

/// Parses markup as it would be inside of `context`, and returns a fragment
/// with the result: <https://html.spec.whatwg.org/multipage/parsing.html#parsing-html-fragments>
pub fn parse_fragment(document: &mut Document, context: &Element, html: &str, options: Options) -> NodeId {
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
    let mut parser = Parser { tokenizer, builder, ..Parser::new("", target, options) };
    parser.tokenizer.in_foreign_content = parser.builder.is_in_foreign_content(document);
    while parser.run(document) != Step::Done {}
    while let Some(child) = document.first_child(html) {
        document.append(target, child);
    }
    document.remove(html);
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
    /// Whether a missing doctype says nothing about the document.
    needs_no_doctype: bool,
    mutations: crate::mutations::Mutations,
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
    /// A script or constructor that needs the document back.
    pause: Option<Step>,
    /// Whether the host wants to know of choices.
    tells_choices: bool,
    /// Whether the host knows what the next token moves.
    told_moves: bool,
    /// The open options and selects that the host has not heard of yet.
    open_choices: Vec<NodeId>,
    choices: Vec<ChoiceChange>,
}

/// An element as its tag says.
fn without_extra(element: &Element) -> Element {
    Element {
        name: element.name.clone(),
        namespace: element.namespace.clone(),
        prefix: element.prefix.clone(),
        attributes: element.attributes.clone(),
        extra: None,
    }
}

/// A place for a new node: under a parent, before a sibling or last.
type Place = (NodeId, Option<NodeId>);

impl TreeBuilder {
    fn new(target: NodeId, options: Options) -> Self {
        Self {
            target,
            options,
            needs_no_doctype: false,
            mutations: crate::mutations::Mutations::default(),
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
            pause: None,
            tells_choices: false,
            told_moves: false,
            open_choices: Vec::new(),
            choices: Vec::new(),
        }
    }

    /// The same in another document, which gets copies of the elements that are
    /// open, each inside of the one before.
    fn branch(&self, document: &Document, copy: &mut Document) -> Self {
        let root = copy.root();
        let mut parent = root;
        let mut copies: Vec<(NodeId, NodeId)> = Vec::new();
        for &node in &self.open {
            let Some(element) = document.element(node) else { continue };
            let content = element.extra.as_ref().and_then(|extra| extra.content);
            let shadow = content.and_then(|content| match document.data(content)? {
                NodeData::ShadowRoot { options, .. } => Some(*options),
                _ => None,
            });
            let mut own = without_extra(element);
            let made = if let Some(options) = shadow {
                // See `insert_template`.
                let shadow = copy.create(NodeData::ShadowRoot { host: parent, options });
                if let Some(host) = copy.element_mut(parent) {
                    host.extra_mut().shadow_root = Some(shadow);
                }
                own.extra_mut().content = Some(shadow);
                copy.create(NodeData::Element(own))
            } else {
                let made = copy.create(NodeData::Element(own));
                copy.append(parent, made);
                made
            };
            if element.is_html("picture") {
                // An image that comes later chooses among these.
                let sources = document.children(node).filter_map(|child| document.element(child));
                for source in sources.filter(|child| child.is_html("source")) {
                    let source = copy.create(NodeData::Element(without_extra(source)));
                    copy.append(made, source);
                }
            }
            copies.push((node, made));
            let content = copy.element(made).and_then(|e| e.extra.as_ref()?.content);
            parent = content.unwrap_or(made);
        }
        let find = |node: NodeId| copies.iter().find(|(old, _)| *old == node).map(|(_, made)| *made);
        let head = self.head.map(|head| {
            find(head).unwrap_or_else(|| {
                let made = copy.create_element("head", Vec::new());
                if let Some((_, html)) = copies.first() {
                    copy.append(*html, made);
                }
                made
            })
        });
        let formatting = self.formatting.iter().map(|entry| match entry {
            Formatting::Marker => Formatting::Marker,
            Formatting::Element(node, name, attributes) => {
                let made = find(*node).unwrap_or_else(|| copy.create_element(name, attributes.clone()));
                Formatting::Element(made, name.clone(), attributes.clone())
            }
        });
        Self {
            formatting: formatting.collect(),
            open: copies.iter().map(|(_, made)| *made).collect(),
            template_modes: self.template_modes.clone(),
            mode: self.mode,
            original_mode: self.original_mode,
            head,
            form: self.form.and_then(find),
            frameset_ok: self.frameset_ok,
            foster_parenting: self.foster_parenting,
            had_duplicates: self.had_duplicates,
            pending_table_text: self.pending_table_text.clone(),
            skip_newline: self.skip_newline,
            stopped: self.stopped,
            ..Self::new(root, self.options)
        }
    }

    /// The block that the adoption agency takes from where it is for a token,
    /// once for each token.
    fn moves_first(&mut self, document: &Document, token: &Token) -> Option<NodeId> {
        if !self.mutations.is_told() || std::mem::take(&mut self.told_moves) {
            return None;
        }
        let name = match token {
            Token::EndTag(name) => name,
            Token::StartTag { name, .. } if matches!(name.as_str(), "a" | "nobr") => name,
            _ => return None,
        };
        let formatting = self.formatting_named(name)?;
        let position = self.open.iter().position(|n| *n == formatting)?;
        let is_block = |n: &NodeId| document.element(*n).is_some_and(is_special);
        let block = self.open[position + 1..].iter().copied().find(is_block)?;
        document.parent(block)?;
        self.told_moves = true;
        Some(block)
    }

    // Options, and what shows the selected one.

    /// Finds options that a token closes and then adds something, or moves
    /// their children. The host copies them as they are before that. Inside
    /// such an option, the adoption agency may already have moved a block out
    /// of formatting elements by then, which is not taken into account.
    fn closes_first(&mut self, document: &Document, token: &Token) -> bool {
        if !self.tells_choices || self.open_choices.is_empty() || !document.has_selectedcontent() {
            return false;
        }
        let is_option = |n: &NodeId| self.html_name(document, *n) == "option";
        let closed: Vec<NodeId> = match token {
            Token::StartTag { name, .. } if matches!(name.as_str(), "option" | "optgroup" | "hr") => {
                let is_implied = |n: &&NodeId| {
                    let open = self.html_name(document, **n);
                    IMPLIED.contains(&open) && !(name == "option" && open == "optgroup")
                };
                self.open.iter().rev().take_while(is_implied).copied().filter(is_option).collect()
            }
            Token::EndTag(name) => {
                let formatting = self.formatting_named(name);
                let start = formatting.and_then(|node| self.open.iter().position(|n| *n == node));
                let above = start.map_or(&[][..], |at| &self.open[at + 1..]);
                let is_block = |n: &NodeId| document.element(*n).is_some_and(is_special);
                let end = above.iter().position(is_block).unwrap_or(0);
                above[..end].iter().rev().copied().filter(is_option).collect()
            }
            _ => return false,
        };
        let closed: Vec<NodeId> = closed.into_iter().filter(|n| self.open_choices.contains(n)).collect();
        self.open_choices.retain(|n| !closed.contains(n));
        self.choices.extend(closed.iter().copied().map(ChoiceChange::Closed));
        !closed.is_empty()
    }

    fn note_opened(&mut self, document: &Document, node: NodeId) {
        match self.html_name(document, node) {
            "option" | "select" => self.open_choices.push(node),
            "selectedcontent" => self.choices.push(ChoiceChange::Added(node)),
            _ => {}
        }
    }

    /// Finds what the last token took off the stack of open elements.
    fn note_closed(&mut self, is_end: bool) {
        // Nothing is added to what the end of the input leaves open. After a
        // pause, the end is processed again and still needs the stack.
        if is_end && self.tells_choices && self.pause.is_none() {
            self.open.clear();
        }
        for index in (0..self.open_choices.len()).rev() {
            if !self.open.contains(&self.open_choices[index]) {
                self.choices.push(ChoiceChange::Closed(self.open_choices.remove(index)));
            }
        }
    }

    fn has_choices(&mut self, document: &Document) -> bool {
        if !document.has_selectedcontent() {
            self.choices.clear();
        }
        self.tells_choices && (!self.choices.is_empty() || document.has_changed_selects())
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
        content.map_or(place, |content| (content, None))
    }

    fn create(&self, document: &mut Document, owner: NodeId, mut element: Element) -> NodeId {
        if matches!(element.name.as_str(), "script" | "link" | "style") && self.context.is_none() {
            let extra = element.extra_mut();
            extra.parser_inserted = true;
            extra.had_duplicates = self.had_duplicates;
        }
        document.create_in(owner, NodeData::Element(element))
    }

    fn insert_element(&mut self, document: &mut Document, element: Element) -> NodeId {
        self.insert_at_current(document, element, true)
    }

    fn insert_at_current(&mut self, document: &mut Document, element: Element, from_token: bool) -> NodeId {
        if self.open.len() >= MAX_DEPTH {
            self.open.pop();
        }
        let (parent, before) = self.place(document, None);
        let owner = document.owner(parent);
        let registry = document.parsed_registry(parent, &element);
        let construct = from_token
            && self.options.scripting
            && self.context.is_none()
            && document.has_definition(owner, registry, &element)
            && !self.inert_template(document);
        // The parser's form pointer only applies to the built-in kinds.
        // Autonomous fields resolve their owner upon insertion.
        let form = self.form.filter(|_| is_form_associated(&element) && !self.is_in_template(document));
        let node = self.create(document, owner, element);
        document.set_registry(node, registry);
        if construct {
            self.pause = Some(Step::Construct { node, parent, before, form });
        } else {
            if let Some(form) = form
                && document.root_of(parent) == document.root_of(form)
                && let Some(element) = document.element_mut(node)
                && element.attr("form").is_none()
            {
                element.extra_mut().form = Some(form);
            }
            self.mutations.insert(document, parent, node, before);
        }
        self.open.push(node);
        if self.tells_choices {
            self.note_opened(document, node);
        }
        node
    }

    /// Declarative roots use a template on the stack too, but their
    /// contents belong to the host document.
    fn inert_template(&self, document: &Document) -> bool {
        !self.template_modes.is_empty()
            && (self.context.as_ref().is_some_and(|e| e.is_html("template"))
                || self.open.iter().any(|&node| {
                    let content = document.element(node).and_then(|e| e.extra.as_ref()?.content);
                    matches!(content.and_then(|id| document.data(id)), Some(NodeData::Fragment))
                }))
    }

    fn insert(&mut self, document: &mut Document, name: &str, attributes: Vec<Attribute>) -> NodeId {
        self.insert_element(document, Element::new(name, attributes))
    }

    fn insert_data(
        &mut self,
        document: &mut Document,
        parent: NodeId,
        before: Option<NodeId>,
        data: NodeData,
    ) {
        let node = document.create_in(document.owner(parent), data);
        self.mutations.insert(document, parent, node, before);
    }

    /// Inserts a comment or processing instruction.
    fn insert_note(&mut self, document: &mut Document, token: Token) {
        let (parent, before) = self.place(document, None);
        self.insert_data(document, parent, before, note(token));
    }

    fn insert_note_in(&mut self, document: &mut Document, parent: NodeId, token: Token) {
        self.insert_data(document, parent, None, note(token));
    }

    fn insert_text(&mut self, document: &mut Document, text: &str) {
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
            self.mutations.append_text(previous, existing.len());
            existing.push_str(text);
            return;
        }
        self.insert_data(document, parent, before, NodeData::Text(text.to_owned()));
    }

    fn merge_attributes(&mut self, document: &mut Document, id: NodeId, attributes: Vec<Attribute>) {
        if let Some(element) = document.element_mut(id) {
            for attribute in attributes {
                if element.attr(&attribute.name).is_none() {
                    self.mutations.attribute(id, &attribute.name);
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
            let element = Element::new(&name, attributes.clone());
            let node = self.insert_at_current(document, element, false);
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
                let element = Element::new(&name, attributes.clone());
                let replacement = self.create(document, document.owner(node), element);
                self.formatting[at] = Formatting::Element(replacement, name, attributes);
                self.open[index] = replacement;
                if last == furthest {
                    bookmark = at + 1;
                }
                self.mutations.insert(document, replacement, last, None);
                last = replacement;
            }
            let foster = std::mem::replace(&mut self.foster_parenting, true);
            let (parent, before) = self.place(document, Some(ancestor));
            self.foster_parenting = foster;
            self.mutations.insert(document, parent, last, before);

            let Some(at) = self.formatting_position(formatting) else { return };
            let Formatting::Element(_, name, attributes) = self.formatting[at].clone() else { return };
            let element = Element::new(&name, attributes.clone());
            let replacement = self.create(document, document.owner(formatting), element);
            while let Some(child) = document.first_child(furthest) {
                self.mutations.insert(document, replacement, child, None);
            }
            self.mutations.insert(document, furthest, replacement, None);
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
        if !matches!(token, Token::Text(_)) {
            self.mutations.flush_text();
        }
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
                if !self.needs_no_doctype {
                    document.set_mode(self.target, Mode::Quirks);
                }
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
        let element = Element::new("template", attributes);
        let mode = element.attr("shadowrootmode").unwrap_or("");
        let is_open = mode.eq_ignore_ascii_case("open");
        let host = self.current();
        let can_host = document
            .element(host)
            .is_some_and(|e| e.can_host_shadow() && e.extra.as_ref().is_none_or(|e| e.shadow_root.is_none()));
        if !(self.options.shadow_roots && can_host && self.open.len() > 1)
            || !(is_open || mode.eq_ignore_ascii_case("closed"))
            || (document.disables_shadow(host) && !self.inert_template(document))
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
            available_to_internals: true,
        };
        let shadow = document.create(NodeData::ShadowRoot { host, options });
        document.set_owner(shadow, document.owner(host));
        let registry = match has("shadowrootcustomelementregistry") {
            true => Registry::None { kept: true },
            false => document.registry(document.owner(host)),
        };
        document.set_registry(shadow, registry);
        if let Some(host) = document.element_mut(host) {
            host.extra_mut().shadow_root = Some(shadow);
        }
        // The template itself is not part of the tree, only its content.
        let mut element = element;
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
                    self.mutations.detach(document, body);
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
                    self.pause = Some(Step::Script(ended));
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
                        self.pause = Some(Step::Script(self.current()));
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
                        self.pause = Some(Step::Script(current));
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
