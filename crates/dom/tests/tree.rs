use spook_dom::{Attribute, Document, NodeData};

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
    let template = doc.create_element("template", vec![]);
    let content = doc.create(NodeData::Fragment);
    let inner = doc.create_text("x");
    doc.append(content, inner);
    doc.element_mut(template).unwrap().extra_mut().content = Some(content);
    assert_eq!(doc.loose_roots().count(), 3);
    doc.remove(template);
    assert!(!doc.contains(inner));
    assert_eq!(doc.len(), 1);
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
}
