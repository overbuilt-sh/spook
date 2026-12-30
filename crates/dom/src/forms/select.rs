//! Option ownership and selectedness. A choice is state on the option, even
//! while detached. A single select also remembers which option to deselect
//! so that appending a long list does not repeatedly scan its earlier rows.
//! <https://html.spec.whatwg.org/multipage/form-elements.html#the-option-element>

use crate::{Document, Element, Namespace, NodeId};

fn boundary(element: &Element) -> bool {
    element.is_html("option") || element.is_html("hr") || element.is_html("datalist")
}

impl Document {
    /// HTML-aware text skips image and script subtrees. Walk the tree
    /// iteratively; looking up the ancestors of every text node can make
    /// deeply nested options quadratic.
    pub fn option_text(&self, option: NodeId) -> String {
        let mut text = String::new();
        let mut next = self.first_child(option);
        while let Some(node) = next {
            if let Some(part) = self.text(node) {
                text.push_str(part);
            }
            let skip = self.element(node).is_some_and(|e| {
                e.is_html("img")
                    || (e.name == "script" && matches!(e.namespace, Namespace::Html | Namespace::Svg))
            });
            if !skip && let Some(child) = self.first_child(node) {
                next = Some(child);
                continue;
            }
            next = std::iter::once(node)
                .chain(self.ancestors(node))
                .take_while(|&n| n != option)
                .find_map(|n| self.next_sibling(n));
        }
        text.split_ascii_whitespace().collect::<Vec<_>>().join(" ")
    }

    /// Only unqualified attributes provide HTML option labels and values.
    pub fn option_attribute(&self, option: NodeId, name: &str) -> Option<&str> {
        self.element(option)?
            .attributes
            .iter()
            .find(|a| a.namespace.is_none() && a.name == name)
            .map(|a| a.value.as_str())
    }

    /// An empty label is reflected as written, but the control shows the text.
    pub fn option_label(&self, option: NodeId) -> String {
        self.option_attribute(option, "label")
            .filter(|label| !label.is_empty())
            .map_or_else(|| self.option_text(option), str::to_owned)
    }

    /// Wrappers are allowed, but only one option group can intervene.
    pub fn select_of(&self, option: NodeId) -> Option<NodeId> {
        let mut grouped = false;
        for node in self.ancestors(option) {
            let element = self.element(node)?;
            if element.is_html("select") {
                return Some(node);
            }
            // Copies of options in a <selectedcontent> are not in the list.
            if boundary(element)
                || element.is_html("selectedcontent")
                || (element.is_html("optgroup") && std::mem::replace(&mut grouped, true))
            {
                break;
            }
        }
        None
    }

    pub fn option_group(&self, option: NodeId) -> Option<NodeId> {
        for node in self.ancestors(option) {
            let element = self.element(node)?;
            if element.is_html("optgroup") {
                return Some(node);
            }
            if element.is_html("select") || boundary(element) {
                break;
            }
        }
        None
    }

    pub fn options(&self, select: NodeId) -> Vec<NodeId> {
        self.descendants(select).filter(|&node| belongs(self, select, node)).collect()
    }

    pub fn is_selected(&self, option: NodeId) -> bool {
        self.element(option).is_some_and(|e| {
            e.is_html("option")
                && e.extra.as_ref().and_then(|x| x.checked).unwrap_or_else(|| e.attr("selected").is_some())
        })
    }

    pub fn selected_options(&self, select: NodeId) -> Vec<NodeId> {
        if multiple(self, select) {
            return self
                .descendants(select)
                .filter(|&n| self.is_selected(n) && self.select_of(n) == Some(select))
                .collect();
        }
        self.single_selections.get(&select).copied().flatten().into_iter().collect()
    }

    pub fn has_selectedcontent(&self) -> bool {
        self.has_selectedcontent
    }

    /// The selects that changed what their `<selectedcontent>` has to show
    /// since the last call. The host decides when each is brought up to date.
    pub fn take_changed_selects(&mut self) -> Vec<NodeId> {
        std::mem::take(&mut self.changed_selects)
    }

    pub fn has_changed_selects(&self) -> bool {
        !self.changed_selects.is_empty()
    }

    /// The select that a `<selectedcontent>` reflects, unless it is disabled:
    /// <https://html.spec.whatwg.org/multipage/form-elements.html#recalculate-a-selectedcontent-element's-disabledness>
    pub fn reflected_select(&self, node: NodeId) -> Option<NodeId> {
        let mut found = None;
        for ancestor in self.ancestors(node) {
            let Some(element) = self.element(ancestor) else { continue };
            if element.is_html("select") {
                if found.replace(ancestor).is_some() {
                    return None;
                }
            } else if element.is_html("option") || element.is_html("selectedcontent") {
                return None;
            }
        }
        found
    }

    /// The `<selectedcontent>` elements that reflect a select, in tree order.
    pub fn selectedcontents(&self, select: NodeId) -> Vec<NodeId> {
        let is_one = |n: &NodeId| self.element(*n).is_some_and(|e| e.is_html("selectedcontent"));
        self.descendants(select).filter(|n| is_one(n) && self.reflected_select(*n) == Some(select)).collect()
    }
}

pub fn note_change(document: &mut Document, select: NodeId) {
    if document.has_selectedcontent && !document.changed_selects.contains(&select) {
        document.changed_selects.push(select);
    }
}

/// Selects a copy in a `<selectedcontent>` like the option it was made of.
pub fn mirror(document: &mut Document, copy: NodeId) {
    let source = document.element(copy).and_then(|e| e.extra.as_ref()?.source_option);
    if let Some(source) = source.filter(|&source| document.contains(source)) {
        let selected = document.is_selected(source);
        mark(document, copy, selected, false);
    }
}

fn belongs(document: &Document, select: NodeId, node: NodeId) -> bool {
    document.element(node).is_some_and(|e| e.is_html("option")) && document.select_of(node) == Some(select)
}

pub fn multiple(document: &Document, select: NodeId) -> bool {
    document.element(select).is_some_and(|e| e.attr("multiple").is_some())
}

fn compact(document: &Document, select: NodeId) -> bool {
    document
        .element(select)
        .is_some_and(|e| e.attr("size").and_then(|s| s.trim().parse::<u32>().ok()).unwrap_or(1) <= 1)
}

/// Only direct assignments and user choices dirty an option. An automatic
/// deselection must still let its next default attribute change take effect.
fn mark(document: &mut Document, option: NodeId, selected: bool, dirty: bool) {
    if (dirty || document.is_selected(option) != selected)
        && let Some(element) = document.element_mut(option)
    {
        let extra = element.extra_mut();
        extra.checked = Some(selected);
        extra.dirty_checked |= dirty;
    }
}

fn replace(document: &mut Document, select: NodeId, option: Option<NodeId>, dirty: bool) {
    if let Some(Some(old)) = document.single_selections.insert(select, option)
        && Some(old) != option
    {
        mark(document, old, false, false);
    }
    if let Some(node) = option {
        mark(document, node, true, dirty);
    }
}

/// The selectedIndex and value setters can leave even a dropdown empty.
pub fn choose(document: &mut Document, select: NodeId, option: Option<NodeId>) {
    if multiple(document, select) {
        for old in document.selected_options(select) {
            if Some(old) != option {
                mark(document, old, false, false);
            }
        }
        if let Some(option) = option {
            mark(document, option, true, true);
        }
    } else {
        replace(document, select, option, true);
    }
    note_change(document, select);
}

pub fn set_selected(document: &mut Document, option: NodeId, selected: bool) {
    mark(document, option, selected, true);
    update_owner(document, option);
    if let Some(select) = document.select_of(option) {
        note_change(document, select);
    }
}

fn update_owner(document: &mut Document, option: NodeId) {
    let Some(select) = document.select_of(option).filter(|&s| !multiple(document, s)) else { return };
    if document.is_selected(option) {
        replace(document, select, Some(option), false);
    } else if document.single_selections.get(&select).is_none_or(|old| old.is_none() || *old == Some(option))
    {
        fallback(document, select);
    }
}

/// The previous choice is gone or was cleared. Selection of a disabled
/// option by script remains legal; only automatic selection skips it.
pub(crate) fn fallback(document: &mut Document, select: NodeId) {
    document.single_selections.remove(&select);
    if !compact(document, select) {
        return;
    }
    let first =
        document.descendants(select).find(|&n| belongs(document, select, n) && !document.is_disabled(n));
    if let Some(first) = first {
        replace(document, select, Some(first), false);
        note_change(document, select);
    }
}

/// The choices a reset would make. Used to avoid saving unedited fields
/// in history, including implicit defaults with no selected attribute.
pub fn defaults(document: &Document, select: NodeId) -> Vec<NodeId> {
    let mut options = document.options(select);
    let marked = |&n: &NodeId| document.element(n).is_some_and(|e| e.attr("selected").is_some());
    if multiple(document, select) {
        options.retain(marked);
        return options;
    }
    let last = options.iter().copied().rfind(marked);
    let first =
        || options.into_iter().find(|&n| !document.is_disabled(n)).filter(|_| compact(document, select));
    last.or_else(first).into_iter().collect()
}

/// <https://html.spec.whatwg.org/multipage/form-elements.html#selectedness-setting-algorithm>
pub fn reconcile(document: &mut Document, select: NodeId) {
    document.single_selections.remove(&select);
    if multiple(document, select) {
        return;
    }
    for option in document.options(select) {
        if document.is_selected(option) {
            replace(document, select, Some(option), false);
        }
    }
    if !document.single_selections.contains_key(&select) {
        fallback(document, select);
    }
}

pub fn attribute_changed(
    document: &mut Document,
    node: NodeId,
    name: &str,
    old: Option<&str>,
    new: Option<&str>,
) {
    if old == new || (name != "size" && old.is_some() == new.is_some()) {
        return;
    }
    let Some(element) = document.element(node) else { return };
    if element.is_html("select") && matches!(name, "size" | "multiple") {
        reconcile(document, node);
    } else if element.is_html("option") && name == "selected" {
        if element.extra.as_ref().is_some_and(|extra| extra.dirty_checked) {
            return;
        }
        // The attribute itself has changed already, but the state has not if
        // the option has one of its own.
        let own = element.extra.as_ref().and_then(|extra| extra.checked);
        let before = own.unwrap_or_else(|| old.is_some());
        if let Some(extra) = document.element_mut(node).and_then(|e| e.extra.as_deref_mut()) {
            extra.checked = None;
        }
        update_owner(document, node);
        if document.is_selected(node) != before
            && let Some(select) = document.select_of(node)
        {
            note_change(document, select);
        }
    } else if name == "disabled"
        && (element.is_html("option") || element.is_html("optgroup"))
        && let Some(select) = document.select_of(node)
        && !multiple(document, select)
        && document.single_selections.get(&select).is_none_or(Option::is_none)
    {
        fallback(document, select);
    }
}

/// A whole select can move without changing any of its options' owners.
fn list_around(document: &Document, root: NodeId) -> Option<NodeId> {
    let element = document.element(root)?;
    if !element.is_html("option")
        && (document.first_child(root).is_none()
            || element.is_html("select")
            || element.is_html("selectedcontent")
            || boundary(element))
    {
        return None;
    }
    document.select_of(root)
}

fn affected(document: &Document, root: NodeId) -> Option<NodeId> {
    list_around(document, root).filter(|&s| !multiple(document, s))
}

/// The select that shows something of what is about to be removed from it. A
/// list that allows several choices shows all of its options.
pub(crate) fn losing(document: &Document, root: NodeId) -> Option<NodeId> {
    document.parent(root)?;
    let select = list_around(document, root)?;
    let is_shown = if multiple(document, select) {
        belongs(document, select, root) || document.descendants(root).any(|n| belongs(document, select, n))
    } else {
        let current = document.single_selections.get(&select).copied().flatten()?;
        document.is_inclusive_descendant(current, root)
    };
    is_shown.then_some(select)
}

/// Decide before unlinking, then find the fallback after the old rows
/// leave. The removed options themselves keep their selectedness.
pub(crate) fn removing(document: &Document, root: NodeId) -> Option<NodeId> {
    document.parent(root)?;
    let select = affected(document, root)?;
    let reset = match document.single_selections.get(&select)? {
        Some(current) => document.is_inclusive_descendant(*current, root),
        None => {
            belongs(document, select, root)
                || document.descendants(root).any(|n| belongs(document, select, n))
        }
    };
    reset.then_some(select)
}

/// When a select loses all its children at once, no replacement should be
/// picked from the departing rows. They may be used again. Clearing a group
/// within the select still follows the usual per-removal fallback rules.
/// <https://github.com/whatwg/html/issues/11825>
pub fn clearing_children(document: &mut Document, parent: NodeId) {
    if !document.single_selections.is_empty() {
        document.single_selections.remove(&parent);
    }
}

pub(crate) fn inserted(document: &mut Document, root: NodeId) {
    let Some(select) = list_around(document, root) else { return };
    if multiple(document, select) {
        if document.has_selectedcontent
            && (belongs(document, select, root)
                || document.descendants(root).any(|n| belongs(document, select, n)))
        {
            note_change(document, select);
        }
        return;
    }
    if document.element(root).is_some_and(|e| e.is_html("option")) {
        joined(document, select, root);
    } else {
        let rows: Vec<_> = document.descendants(root).filter(|&n| belongs(document, select, n)).collect();
        for row in rows {
            joined(document, select, row);
        }
    }
}

fn joined(document: &mut Document, select: NodeId, option: NodeId) {
    if document.is_selected(option) {
        replace(document, select, Some(option), false);
        note_change(document, select);
        return;
    }
    match document.single_selections.get(&select) {
        Some(None) => fallback(document, select),
        None if compact(document, select) && !document.is_disabled(option) => {
            replace(document, select, Some(option), false);
            note_change(document, select);
        }
        _ => {}
    }
}
