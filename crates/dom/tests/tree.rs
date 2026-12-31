use spook_dom::{Attribute, Document};

#[test]
fn fullscreen_below_a_dialog() {
    let mut doc = Document::new();
    let root = doc.root();
    let [a, b, dialog] = ["div", "video", "dialog"].map(|n| doc.create_element(n, vec![]));
    doc.append(root, a);
    doc.append(a, b);
    doc.append(a, dialog);
    doc.enter_fullscreen(a, false);
    doc.enter_fullscreen(b, false);
    doc.add_to_top_layer(dialog);
    assert_eq!(doc.fullscreen_element(root), Some(b));
    doc.remove_from_top_layer(b);
    assert_eq!(doc.fullscreen_element(root), Some(a));
    doc.remove_from_top_layer(a);
    assert_eq!(doc.fullscreen_element(root), None);
    assert_eq!(doc.top_layer(), &[dialog]);
}

#[test]
fn only_what_elements_are_found_by_changes_the_shape() {
    let mut doc = Document::new();
    let root = doc.root();
    let input = doc.create_element("input", vec![Attribute::new("type", "radio")]);
    let text = doc.create_text("x");
    let mut before = (doc.version(), doc.shape());
    let mut change = |doc: &mut Document, matters: bool, what: &str| {
        let now = (doc.version(), doc.shape());
        assert!(now.0 != before.0, "{what}");
        assert_eq!(now.1 != before.1, matters, "{what}");
        before = now;
    };
    doc.append(root, input);
    change(&mut doc, true, "a new child");
    doc.create_element("p", vec![]);
    change(&mut doc, false, "an element that is nowhere");
    doc.append(root, text);
    change(&mut doc, true, "a new text");
    _ = doc.data_mut(text);
    change(&mut doc, false, "other text");
    spook_dom::forms::radio::set_checked(&mut doc, input, true);
    change(&mut doc, false, "a choice");
    doc.content_mut(input).unwrap().extra_mut().value = Some("a".to_owned());
    change(&mut doc, false, "a value");
    doc.element_mut(input).unwrap().attributes.push(Attribute::new("id", "a"));
    change(&mut doc, true, "a name");
    doc.detach(text);
    change(&mut doc, true, "a child that left");
}

#[test]
fn stale_handles_do_not_resolve_after_slot_reuse() {
    let mut doc = Document::new();
    let old = doc.create_element("p", vec![]);
    doc.append(doc.root(), old);
    let child = doc.create_text("x");
    doc.append(old, child);
    doc.remove(old);
    let new = doc.create_element("div", vec![]);
    assert!(doc.element(old).is_none());
    assert!(doc.text(child).is_none());
    assert_eq!(doc.element(new).unwrap().name, "div");
    assert_eq!(doc.len(), 2);
}

/// Style tables are as long as the last place of their nodes, and what is read
/// one after the other should be near each other.
#[test]
fn trees_get_the_first_places_in_order_however_many_came_and_went() {
    let mut doc = Document::new();
    let root = doc.root();
    let tree = |doc: &mut Document| {
        let mut all = vec![doc.create_element("section", vec![])];
        for _ in 0..50 {
            let row = doc.create_element("p", vec![]);
            doc.append(all[0], row);
            let text = doc.create_text("text");
            doc.append(row, text);
            all.extend([row, text]);
        }
        all
    };
    let kept = tree(&mut doc);
    doc.append(root, kept[0]);
    let mut open = vec![tree(&mut doc), tree(&mut doc)];
    let most = open.iter().flatten().map(|node| node.index()).max().unwrap();
    for _ in 0..50 {
        // The first one goes first, and then the other.
        open.drain(..).for_each(|all| doc.remove(all[0]));
        doc.sort_places();
        open.extend([tree(&mut doc), tree(&mut doc)]);
        let places: Vec<usize> = open.iter().flatten().map(|node| node.index()).collect();
        assert!(places.is_sorted());
        assert_eq!((places[0], *places.last().unwrap()), (kept.len() + 1, most));
    }
}

#[test]
fn upgrade_candidates_track_copies_owner_changes_and_reused_slots() {
    use spook_dom::{DocumentKind, NodeData};

    let mut doc = Document::new();
    let root = doc.root();
    let other = doc.create(NodeData::Document(DocumentKind::default()));
    let first = doc.create_element("x-card", vec![]);
    let moved = doc.create_element("x-card", vec![]);
    doc.append(root, first);
    doc.append(root, moved);
    assert_eq!(doc.upgrade_candidates(root, "x-card", "x-card"), [first, moved]);
    let mut copy = doc.copy();
    doc.detach(moved);
    assert_eq!(doc.upgrade_candidates(root, "x-card", "x-card"), [first]);
    doc.append(other, moved);
    assert!(doc.upgrade_candidates(other, "x-card", "x-card").is_empty());
    doc.set_owner(moved, other);
    assert_eq!(doc.upgrade_candidates(other, "x-card", "x-card"), [moved]);
    doc.remove(first);
    let new = doc.create_element("div", vec![Attribute::new("is", "x-card")]);
    assert_eq!(new.index(), first.index());
    doc.append(root, new);
    doc.element_mut(new).unwrap().attributes.clear();
    assert!(doc.upgrade_candidates(root, "x-card", "x-card").is_empty());
    assert_eq!(doc.upgrade_candidates(root, "x-card", "div"), [new]);
    assert_eq!(copy.upgrade_candidates(root, "x-card", "x-card"), [first, moved]);
    assert!(copy.upgrade_candidates(root, "x-card", "div").is_empty());
}

#[test]
fn upgrade_candidates_rank_hosts_and_nested_shadow_trees_before_light_children() {
    use spook_dom::{NodeData, ShadowOptions};

    let mut doc = Document::new();
    let root = doc.root();
    let [light, deep, nested, host, last] = [(); 5].map(|_| doc.create_element("x-card", vec![]));
    doc.append(root, last);
    doc.insert_before(root, host, Some(last));
    doc.append(host, light);
    for (host, child) in [(host, nested), (nested, deep)] {
        let shadow = doc.create(NodeData::ShadowRoot { host, options: ShadowOptions::default() });
        doc.element_mut(host).unwrap().extra_mut().shadow_root = Some(shadow);
        doc.append(shadow, child);
    }
    let mut expected = vec![host, nested, deep, light, last];
    assert_eq!(doc.upgrade_candidates(root, "x-card", "x-card"), expected);
    for _ in 0..32 {
        let node = doc.create_element("x-card", vec![]);
        doc.insert_before(root, node, Some(host));
        expected.insert(expected.len() - 5, node);
    }
    assert_eq!(doc.upgrade_candidates(root, "x-card", "x-card"), expected);
    doc.remove(host);
    expected.drain(32..36);
    assert_eq!(doc.upgrade_candidates(root, "x-card", "x-card"), expected);
}

#[test]
fn insert_moves_and_keeps_links_consistent() {
    let mut doc = Document::new();
    let root = doc.root();
    let [a, b, c] = ["a", "b", "c"].map(|n| doc.create_element(n, vec![]));
    assert!(doc.append(root, a) && doc.append(root, c) && doc.insert_before(root, b, Some(c)));
    assert_eq!(doc.children(root).collect::<Vec<_>>(), [a, b, c]);
    assert!(doc.append(root, a));
    assert_eq!(doc.children(root).collect::<Vec<_>>(), [b, c, a]);
    assert_eq!(doc.previous_sibling(a), Some(c));
    assert_eq!(doc.last_child(root), Some(a));
}

#[test]
fn removal_takes_what_is_attached() {
    let mut doc = Document::new();
    let content = |doc: &Document, id| doc.element(id).unwrap().extra.as_ref().unwrap().content.unwrap();
    let template = doc.create_element("template", vec![]);
    let fragment = content(&doc, template);
    let inert = doc.owner(fragment);
    assert_ne!(inert, doc.root());
    let inner = doc.create_in(inert, spook_dom::NodeData::Text("x".into()));
    assert!(doc.append(fragment, inner));
    assert_eq!(doc.loose_roots().collect::<Vec<_>>(), [doc.root(), inert, fragment, template]);
    doc.remove(template);
    assert!(!doc.contains(inner) && !doc.contains(fragment));
    // The associated document is shared with future templates.
    assert_eq!(doc.loose_roots().collect::<Vec<_>>(), [doc.root(), inert]);
    assert_eq!(doc.len(), 2);

    // The content can go first, and something else take its place.
    let template = doc.create_element("template", vec![]);
    let old = content(&doc, template);
    assert_eq!(doc.owner(old), inert);
    doc.remove(old);
    let other = doc.create_text("y");
    doc.remove(template);
    assert_eq!(doc.text(other), Some("y"));
    let [a, b] = ["a", "b"].map(|text| doc.create_text(text));
    assert_eq!([doc.text(a), doc.text(b), doc.text(other)], [Some("a"), Some("b"), Some("y")]);
}

#[test]
fn template_content_documents_survive_copies_and_forget_recycled_handles() {
    use spook_dom::{DocumentKind, NodeData};

    let mut doc = Document::new();
    let kind = DocumentKind { xml: true, ..DocumentKind::default() };
    let source = doc.create(NodeData::Document(kind));
    let inert = doc.template_owner(source);
    assert_eq!(doc.template_owner(inert), inert);
    assert_eq!(doc.kind(inert), kind);
    let mut copy = doc.copy();
    doc.remove(source);
    let other = doc.create(NodeData::Document(DocumentKind::default()));
    assert_eq!(other.index(), source.index());
    assert_ne!(doc.template_owner(other), inert);
    assert_eq!(doc.template_owner(inert), inert);
    assert_eq!(copy.template_owner(source), inert);
    copy.remove(inert);
    let replacement = copy.template_owner(source);
    assert_ne!(replacement, inert);
    assert_eq!(copy.kind(replacement), kind);
    assert_eq!(copy.template_owner(replacement), replacement);
}

#[test]
fn option_text_follows_nested_content_without_recursion() {
    let mut doc = Document::new();
    let option = doc.create_element("option", vec![]);
    let mut parent = option;
    for _ in 0..4096 {
        let span = doc.create_element("span", vec![]);
        let part = doc.create_text("x");
        doc.append(parent, part);
        doc.append(parent, span);
        parent = span;
    }
    assert_eq!(doc.option_text(option), "x".repeat(4096));
}

#[test]
fn option_selection_survives_copying_moving_and_slot_reuse() {
    let mut doc = Document::new();
    let [a, b] = [0, 1].map(|_| doc.create_element("select", vec![]));
    let first = doc.create_element("option", vec![]);
    doc.append(a, first);
    let old = doc.create_element("option", vec![Attribute::new("selected", "")]);
    doc.append(b, old);
    for _ in 0..2048 {
        let next = doc.create_element("option", vec![]);
        doc.append(b, next);
    }
    let copy = doc.copy();
    doc.insert_before(a, old, Some(first));
    assert_eq!(doc.selected_options(a), [old]);
    assert_eq!(copy.selected_options(a), [first]);
    assert_eq!(copy.selected_options(b), [old]);
    assert_eq!(doc.selected_options(b), [doc.first_child(b).unwrap()]);
    doc.remove(old);
    let new = doc.create_element("option", vec![]);
    doc.insert_before(a, new, Some(first));
    assert_eq!(doc.selected_options(a), [first]);
    assert!(!doc.is_selected(old) && !doc.is_selected(new));
}

#[test]
fn fieldsets_disable_controls_outside_their_legend() {
    let mut doc = Document::new();
    let fieldset = doc.create_element("fieldset", vec![Attribute::new("disabled", "")]);
    let legend = doc.create_element("legend", vec![]);
    let [free, held] = [0, 1].map(|_| doc.create_element("input", vec![]));
    assert!(doc.append(fieldset, legend) && doc.append(legend, free) && doc.append(fieldset, held));
    assert!(!doc.is_disabled(free));
    assert!(doc.is_disabled(held));
}

#[test]
fn cycles_are_refused() {
    let mut doc = Document::new();
    let [a, b] = ["a", "b"].map(|n| doc.create_element(n, vec![]));
    doc.append(a, b);
    assert!(!doc.append(b, a));
    assert!(!doc.append(a, a));
}

#[test]
fn descendants_stay_inside_the_scope() {
    let mut doc = Document::new();
    let [a, b, c, d] = ["a", "b", "c", "d"].map(|n| doc.create_element(n, vec![]));
    doc.append(doc.root(), a);
    doc.append(a, b);
    doc.append(b, c);
    doc.append(doc.root(), d);
    assert_eq!(doc.descendants(a).collect::<Vec<_>>(), [b, c]);
    assert_eq!(doc.descendants(doc.root()).count(), 4);
    assert_eq!(doc.descendants(c).count(), 0);
}

#[test]
fn elements_come_without_the_text_between_them() {
    let mut doc = Document::new();
    let [a, b, c, d] = ["a", "b", "c", "d"].map(|n| doc.create_element(n, vec![]));
    doc.append(doc.root(), a);
    for child in [b, c] {
        let text = doc.create_text("x");
        doc.append(a, text);
        doc.append(a, child);
        let text = doc.create_text("y");
        doc.append(child, text);
    }
    doc.append(doc.root(), d);
    let found: Vec<_> = doc.descendants(a).elements().map(|(id, e)| (id, e.name.as_str())).collect();
    assert_eq!(found, [(b, "b"), (c, "c")]);
    let all: Vec<_> = doc.descendants(doc.root()).elements().map(|(id, _)| id).collect();
    assert_eq!(all, [a, b, c, d]);
}

#[test]
fn languages_come_from_around_and_from_the_document() {
    let mut doc = Document::new();
    let root = doc.root();
    let [html, host, inner] = ["html", "div", "p"].map(|n| doc.create_element(n, vec![]));
    let foreign = doc.create_element("x", vec![spook_dom::Attribute::new("lang", "nl")]);
    doc.element_mut(foreign).unwrap().namespace = spook_dom::Namespace::Other("urn:x".into());
    doc.append(root, html);
    doc.append(html, host);
    doc.append(host, foreign);
    doc.append(foreign, inner);
    assert_eq!(doc.language(inner), None);
    // Several languages say nothing.
    doc.set_default_language(root, "de, fr");
    assert_eq!(doc.language(inner), None);
    doc.set_default_language(root, " de fr");
    assert_eq!(doc.language(inner), Some("de"));
    doc.element_mut(host).unwrap().attributes.push(spook_dom::Attribute::new("lang", "tr"));
    assert_eq!(doc.language(foreign), Some("tr"));
}
