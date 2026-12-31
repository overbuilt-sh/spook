//! `document.execCommand()` and what else a page can ask about commands.

use super::blocks::ListState;
use super::inline::{Look, legacy_size, parse_size};
use super::{Editor, selected};
use crate::dom::range;
use crate::html::{clipboard, parsing};
use crate::webidl::Cx;
use spook_dom::{Document, Element, NodeData, NodeId};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Command {
    Look(Look),
    RemoveFormat,
    Delete,
    ForwardDelete,
    FormatBlock,
    Indent,
    Outdent,
    Rule,
    Html,
    Image,
    LineBreak,
    Paragraph,
    Text,
    List(&'static str),
    Justify(&'static str),
    Copy,
    Cut,
    Separator,
    Undo,
    Redo,
    SelectAll,
    WithCss,
    WithoutCss,
}

/// The names of commands, and what `input` events call them.
const COMMANDS: &[(&str, Command, &str)] = &[
    ("backcolor", Command::Look(Look::Highlight), "formatBackColor"),
    ("bold", Command::Look(Look::Bold), "formatBold"),
    ("createlink", Command::Look(Look::Link), "insertLink"),
    ("fontname", Command::Look(Look::Font), "formatFontName"),
    ("fontsize", Command::Look(Look::Size), ""),
    ("forecolor", Command::Look(Look::Color), "formatFontColor"),
    ("hilitecolor", Command::Look(Look::Highlight), "formatBackColor"),
    ("italic", Command::Look(Look::Italic), "formatItalic"),
    ("removeformat", Command::RemoveFormat, "formatRemove"),
    ("strikethrough", Command::Look(Look::Strike), "formatStrikeThrough"),
    ("subscript", Command::Look(Look::Subscript), "formatSubscript"),
    ("superscript", Command::Look(Look::Superscript), "formatSuperscript"),
    ("underline", Command::Look(Look::Underline), "formatUnderline"),
    ("unlink", Command::Look(Look::Unlink), ""),
    ("delete", Command::Delete, "deleteContentBackward"),
    ("formatblock", Command::FormatBlock, ""),
    ("forwarddelete", Command::ForwardDelete, "deleteContentForward"),
    ("indent", Command::Indent, "formatIndent"),
    ("inserthorizontalrule", Command::Rule, "insertHorizontalRule"),
    ("inserthtml", Command::Html, ""),
    ("insertimage", Command::Image, ""),
    ("insertlinebreak", Command::LineBreak, "insertLineBreak"),
    ("insertorderedlist", Command::List("ol"), "insertOrderedList"),
    ("insertparagraph", Command::Paragraph, "insertParagraph"),
    ("inserttext", Command::Text, "insertText"),
    ("insertunorderedlist", Command::List("ul"), "insertUnorderedList"),
    ("justifycenter", Command::Justify("center"), "formatJustifyCenter"),
    ("justifyfull", Command::Justify("justify"), "formatJustifyFull"),
    ("justifyleft", Command::Justify("left"), "formatJustifyLeft"),
    ("justifyright", Command::Justify("right"), "formatJustifyRight"),
    ("outdent", Command::Outdent, "formatOutdent"),
    ("copy", Command::Copy, ""),
    ("cut", Command::Cut, "deleteByCut"),
    ("defaultparagraphseparator", Command::Separator, ""),
    ("redo", Command::Redo, "historyRedo"),
    ("selectall", Command::SelectAll, ""),
    ("stylewithcss", Command::WithCss, ""),
    ("undo", Command::Undo, "historyUndo"),
    ("usecss", Command::WithoutCss, ""),
];

impl Command {
    fn find(name: &str) -> Option<(Self, &'static str)> {
        let known = COMMANDS.iter().find(|(known, ..)| name.eq_ignore_ascii_case(known));
        known.map(|(_, command, kind)| (*command, *kind))
    }

    /// Those that need nothing that can be edited.
    fn is_general(self) -> bool {
        matches!(
            self,
            Self::Copy
                | Self::Separator
                | Self::Undo
                | Self::Redo
                | Self::SelectAll
                | Self::WithCss
                | Self::WithoutCss
        )
    }

    /// Those that work where only text can go.
    fn is_plain(self) -> bool {
        matches!(
            self,
            Self::Delete
                | Self::ForwardDelete
                | Self::Text
                | Self::LineBreak
                | Self::Paragraph
                | Self::Cut
                | Self::Html
        )
    }
}

/// The nearest element around a selection whose contents can be edited.
pub fn host_around(cx: &mut Cx, document: NodeId) -> Option<NodeId> {
    let (start, end) = selected(cx, document)?;
    let tree = cx.world.document.borrow();
    if start != end
        && let Some(common) = std::iter::once(start.0)
            .chain(tree.ancestors(start.0))
            .find(|outer| tree.is_inclusive_descendant(end.0, *outer))
        && let Some(host) = super::nodes::host_of(&tree, common)
    {
        return Some(host);
    }
    let host = super::nodes::host_of(&tree, start.0)?;
    let last = super::nodes::host_of(&tree, end.0)?;
    // One of them may be in the other one.
    std::iter::once(host).chain(tree.ancestors(host)).find(|outer| {
        tree.is_inclusive_descendant(last, *outer) && super::nodes::host_of(&tree, *outer) == Some(*outer)
    })
}

/// Whether anything in a document can be edited.
fn has_editor(tree: &Document, document: NodeId) -> bool {
    tree.is_design(document)
        || tree
            .descendants(document)
            .any(|node| tree.element(node).is_some_and(|element| element.attr("contenteditable").is_some()))
}

pub fn supported(name: &str) -> bool {
    Command::find(name).is_some()
}

// Formatting can wrap a whole subtree. Checking only the common ancestor
// misses locked descendants and independent editors behind those boundaries.
pub(super) fn formatting_host(cx: &mut Cx, document: NodeId) -> Option<NodeId> {
    formatting_selection(cx, document, false)
}

fn formatting_selection(cx: &mut Cx, document: NodeId, skip_locked: bool) -> Option<NodeId> {
    let (start, end) = selected(cx, document)?;
    let tree = cx.world.document.borrow();
    let host = super::nodes::outer_host(&tree, start.0)?;
    if tree.is_inert(start.0) || super::nodes::takes_only_text(&tree, host) {
        return None;
    }
    if start.0 != end.0 && (tree.is_inert(end.0) || super::nodes::outer_host(&tree, end.0) != Some(host)) {
        return None;
    }
    if start != end {
        let range = range::LiveRange::new(start, end);
        for node in range::contained(&tree, &range) {
            if tree.element(node).is_none() {
                continue;
            }
            // Inline formatting and alignment visit editable nodes individually.
            // A locked island can be skipped, but never enter a different editor.
            let owner = super::nodes::outer_host(&tree, node);
            if tree.is_inert(node) || (owner != Some(host) && !(skip_locked && owner.is_none())) {
                return None;
            }
        }
    }
    Some(host)
}

// Link commands can retarget or unwrap an entire anchor even when only
// part of its text is selected. Check the unselected parts as well.
fn can_edit_links(cx: &mut Cx, document: NodeId) -> bool {
    let Some(host) = formatting_host(cx, document) else { return false };
    let Some((start, end)) = selected(cx, document) else { return false };
    let tree = cx.world.document.borrow();
    for endpoint in [start.0, end.0] {
        for node in std::iter::once(endpoint).chain(tree.ancestors(endpoint)) {
            if !link_allowed(&tree, host, node) {
                return false;
            }
        }
    }
    true
}

pub(super) fn link_allowed(tree: &Document, host: NodeId, node: NodeId) -> bool {
    if !tree.element(node).is_some_and(|e| e.is_html("a")) {
        return true;
    }
    let editable = |n| !tree.is_inert(n) && super::nodes::outer_host(tree, n) == Some(host);
    node != host && editable(node) && tree.descendants(node).all(|n| tree.element(n).is_none() || editable(n))
}

fn is_enabled(cx: &mut Cx, document: NodeId, command: Command) -> bool {
    match command {
        Command::Copy => clipboard::can_write(cx),
        Command::Cut if !clipboard::can_write(cx) => false,
        Command::WithCss | Command::WithoutCss => has_editor(&cx.world.document.borrow(), document),
        Command::Undo | Command::Redo => {
            let forward = command == Command::Redo;
            if let Some(node) = focused_control(cx, document) {
                return crate::html::input::undo::available(cx, node, forward).is_some();
            }
            cx.world.window_for(document).is_some_and(|window| !window.editing.history.is_empty(forward))
        }
        _ if command.is_general() => true,
        Command::Look(Look::Link | Look::Unlink) => can_edit_links(cx, document),
        Command::List(_) | Command::Indent | Command::Outdent => {
            formatting_host(cx, document).is_some()
                && Editor::new(cx, document).is_some_and(|editor| editor.can_toggle_list())
        }
        Command::Look(_) | Command::RemoveFormat | Command::Justify(_) => {
            formatting_selection(cx, document, true).is_some()
        }
        Command::FormatBlock => formatting_host(cx, document).is_some(),
        _ => {
            let Some(host) = host_around(cx, document) else { return false };
            command.is_plain() || !super::nodes::takes_only_text(&cx.world.document.borrow(), host)
        }
    }
}

pub fn enabled(cx: &mut Cx, document: NodeId, name: &str) -> bool {
    Command::find(name).is_some_and(|(command, _)| is_enabled(cx, document, command))
}

/// `document.execCommand()`. Fields where only text can be are changed too if
/// one has the focus.
pub fn execute(cx: &mut Cx, document: NodeId, name: &str, value: &str) -> bool {
    let Some((command, kind)) = Command::find(name) else { return false };
    let Some(window) = cx.world.window_for(document) else { return false };
    // Not while events tell of another one.
    let is_nested = !matches!(command, Command::Copy | Command::Cut) && window.editing.is_telling.get();
    if is_nested {
        return false;
    }
    if let Some(done) = in_control(cx, document, command, value) {
        return done;
    }
    if !is_enabled(cx, document, command) {
        return false;
    }
    let state = window.editing.clone();
    match command {
        Command::Copy => return super::typing::copy(cx, document),
        Command::Cut => return super::typing::cut(cx, document),
        Command::Undo | Command::Redo => {
            return super::typing::replay(cx, document, command == Command::Redo, false);
        }
        Command::SelectAll => {
            super::typing::select_all(cx, document);
            return true;
        }
        Command::WithCss | Command::WithoutCss => {
            let is_false = value.eq_ignore_ascii_case("false");
            state.uses_css.set(is_false != (command == Command::WithCss));
            return true;
        }
        Command::Separator => {
            let is_paragraph = value.eq_ignore_ascii_case("p");
            if is_paragraph || value.eq_ignore_ascii_case("div") {
                state.uses_paragraphs.set(is_paragraph);
                return true;
            }
            return false;
        }
        _ => {}
    }
    let host = host_around(cx, document);
    let Some(mut editor) = Editor::new(cx, document) else { return false };
    let is_done = editor.run(command, value);
    // Unlink has no inputType, but history must distinguish it from other
    // commands with an empty inputType when checking the affected anchors.
    let history_kind = if command == Command::Look(Look::Unlink) { "unlink" } else { kind };
    let is_changed = editor.end(history_kind, host);
    if is_changed && let Some(host) = host {
        let data = data_of(command, value);
        let outer = state.is_telling.replace(true);
        super::typing::send(
            cx,
            host,
            "input",
            &super::typing::Input { kind, data: data.as_deref(), ..Default::default() },
        );
        state.is_telling.set(outer);
    }
    is_done
}

/// The text that `input` events have for a command.
fn data_of(command: Command, value: &str) -> Option<String> {
    match command {
        Command::Text | Command::Look(Look::Font | Look::Link) => Some(value.to_owned()),
        Command::Look(Look::Color | Look::Highlight) => {
            let color = spook_css::value_text("color", value).unwrap_or_else(|| value.to_owned());
            let shown =
                spook_css::Color::from_css(value).filter(|_| !color.eq_ignore_ascii_case("currentcolor"));
            Some(shown.map_or(color, spook_css::color_text))
        }
        _ => None,
    }
}

pub(super) fn focused_control(cx: &Cx, document: NodeId) -> Option<NodeId> {
    let tree = cx.world.document.borrow();
    let focused = tree.interaction().focused.filter(|node| tree.owner(*node) == document)?;
    tree.element(focused).is_some_and(Element::is_text_control).then_some(focused)
}

/// Does it to the text control with the focus, if there is one.
fn in_control(cx: &mut Cx, document: NodeId, command: Command, value: &str) -> Option<bool> {
    let node = focused_control(cx, document)?;
    use crate::html::input::{Typed, type_in};
    let typed = match command {
        Command::Undo | Command::Redo => {
            let state = cx.world.window_for(document)?.editing.clone();
            state.is_telling.set(true);
            let done = crate::html::input::undo::replay(cx, node, command == Command::Redo, false);
            state.is_telling.set(false);
            return Some(done);
        }
        Command::Text | Command::Html => Typed::Text(value),
        Command::LineBreak | Command::Paragraph => Typed::Text("\n"),
        Command::Delete => Typed::Backward,
        Command::ForwardDelete => Typed::Forward,
        Command::Cut => return Some(super::typing::cut(cx, document)),
        Command::SelectAll => {
            crate::html::forms::select(cx, node, 0, u32::MAX);
            return Some(true);
        }
        command if command.is_general() => return None,
        _ => return Some(false),
    };
    Some(type_in(cx, node, typed))
}

impl Editor<'_, '_> {
    /// Takes the action for a command, and keeps how the next text will look.
    fn run(&mut self, command: Command, value: &str) -> bool {
        let overrides = match command {
            Command::Look(_) | Command::RemoveFormat | Command::Text => Vec::new(),
            _ => self.record_overrides(),
        };
        let is_done = self.act(command, value);
        let (start, end) = self.ends();
        if start == end && !overrides.is_empty() {
            self.restore_overrides(&overrides);
        }
        is_done
    }

    fn act(&mut self, command: Command, value: &str) -> bool {
        match command {
            Command::Look(look) => return self.apply(look, value),
            Command::RemoveFormat => self.remove_format(),
            Command::Delete => self.delete_backward(),
            Command::ForwardDelete => self.delete_forward(),
            Command::FormatBlock => return self.format_block(value),
            Command::Indent => self.indent(),
            Command::Outdent => self.outdent_selection(),
            Command::Rule => self.insert_rule(),
            Command::Html => self.insert_html(value),
            Command::Image => return self.insert_image(value),
            Command::LineBreak => self.insert_line_break(),
            Command::Paragraph => self.insert_paragraph(),
            Command::Text => self.insert_text(value),
            Command::List(name) => self.toggle_list(name),
            Command::Justify(value) => self.justify(value),
            _ => return false,
        }
        true
    }

    fn apply(&mut self, look: Look, value: &str) -> bool {
        match look {
            Look::Link => return self.link(value),
            Look::Unlink => self.unlink(),
            Look::Color | Look::Highlight => return self.set_color(look, value),
            Look::Size => {
                let Some(size) = parse_size(value) else { return false };
                self.set_value(look, Some(size));
            }
            Look::Font => self.set_value(look, Some(value)),
            _ => self.switch(look),
        }
        true
    }

    pub fn insert_html(&mut self, markup: &str) {
        let fragment = self.parse(markup);
        if self.is_plain_text(self.ends().0.0) {
            return self.insert_text_of(fragment);
        }
        let last = self.children(fragment).last().copied();
        self.insert_fragment(fragment, false);
        if let Some(last) = last {
            self.caret_into_look(last);
        }
    }

    /// Markup from somewhere else, without what could run here.
    pub fn paste_html(&mut self, markup: &str) {
        let fragment = self.parse(markup);
        clipboard::clean(&mut self.cx.world.document.borrow_mut(), fragment);
        let (start, end) = self.ends();
        if start != end
            && (formatting_host(self.cx, self.document).is_none()
                || !self.can_delete_across_blocks(start, end))
        {
            return;
        }
        // Even an anchor whose unsafe href was removed cannot nest in an
        // existing anchor. Check both endpoints before deleting anything.
        let links = self.tree().descendants(fragment).any(|n| self.is(n, &["a"]));
        if links && !can_edit_links(self.cx, self.document) {
            return;
        }
        if !self.paste_paragraph_blocks(fragment) && !self.paste_list_items(fragment) {
            self.insert_fragment(fragment, links);
        }
    }

    fn parse(&mut self, markup: &str) -> NodeId {
        let start = self.ends().0.0;
        let context = {
            let tree = self.tree();
            let element =
                if tree.element(start).is_some() { Some(start) } else { tree.parent_element(start) };
            element.filter(|node| tree.element(*node).is_some_and(|element| !element.is_html("html")))
        };
        let context = context.unwrap_or_else(|| self.create("body"));
        match parsing::parse_fragment(self.cx, context, markup, false) {
            Ok(fragment) => fragment,
            Err(_) => crate::dom::mutation::create_in(self.cx, self.document, NodeData::Fragment),
        }
    }
}

/// Asks about the selection of a document, or nothing if there is none.
fn ask<T: Default>(cx: &mut Cx, document: NodeId, question: impl FnOnce(&Editor) -> T) -> T {
    Editor::new(cx, document).map(|editor| question(&editor)).unwrap_or_default()
}

/// `document.queryCommandState()`
pub fn state(cx: &mut Cx, document: NodeId, name: &str) -> bool {
    match Command::find(name) {
        Some((Command::WithCss, _)) => {
            cx.world.window_for(document).is_some_and(|window| window.editing.uses_css.get())
        }
        Some((Command::Look(look), _)) if look.is_switch() => {
            ask(cx, document, |editor| editor.look_state(look))
        }
        Some((Command::List(name), _)) => {
            ask(cx, document, |editor| editor.list_state() == ListState::All(name))
        }
        Some((Command::Justify(value), _)) => ask(cx, document, |editor| editor.is_aligned(value).0),
        _ => false,
    }
}

/// `document.queryCommandIndeterm()`
pub fn is_mixed(cx: &mut Cx, document: NodeId, name: &str) -> bool {
    match Command::find(name) {
        Some((Command::Look(look), _)) if !matches!(look, Look::Link | Look::Unlink) => {
            ask(cx, document, |editor| editor.is_look_mixed(look))
        }
        Some((Command::FormatBlock, _)) => ask(cx, document, |editor| editor.is_block_format_mixed()),
        Some((Command::List(name), _)) => ask(cx, document, |editor| match editor.list_state() {
            ListState::Some { ordered, unordered } => {
                if name == "ol" {
                    ordered
                } else {
                    unordered
                }
            }
            _ => false,
        }),
        Some((Command::Justify(value), _)) => ask(cx, document, |editor| editor.is_aligned(value).1),
        _ => false,
    }
}

/// `document.queryCommandValue()`
pub fn value(cx: &mut Cx, document: NodeId, name: &str) -> String {
    match Command::find(name) {
        Some((Command::Look(look), _)) if !look.is_switch() && !matches!(look, Look::Link | Look::Unlink) => {
            ask(cx, document, |editor| match editor.value_override(look) {
                Some(value) if look == Look::Size => legacy_size(&value),
                Some(value) => value,
                None => editor.look_value(look),
            })
        }
        Some((Command::FormatBlock, _)) => ask(cx, document, |editor| editor.block_format()),
        Some((Command::Justify(_), _)) => ask(cx, document, |editor| editor.alignment_value()),
        Some((Command::Separator, _)) => {
            let window = cx.world.window_for(document);
            let is_paragraph = window.is_some_and(|window| window.editing.uses_paragraphs.get());
            if is_paragraph { "p" } else { "div" }.to_owned()
        }
        _ => String::new(),
    }
}

/// Whether a range is in what can be edited as a whole.
pub fn is_within(cx: &Cx, host: NodeId, (start, end): (range::Point, range::Point)) -> bool {
    let tree = cx.world.document.borrow();
    [start, end].iter().all(|point| tree.is_inclusive_descendant(point.0, host))
}
