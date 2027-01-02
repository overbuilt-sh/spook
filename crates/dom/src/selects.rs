//! Finds the `<select>` around many nodes without going up from each of them all
//! the way, which takes too long in deep trees.

use crate::document::Document;
use crate::node::NodeId;
use std::collections::HashMap;

/// The innermost `<select>` around each node that was asked about. Only for as
/// long as the document stays as it is.
#[derive(Default)]
pub struct Selects(HashMap<NodeId, Option<NodeId>>);

impl Selects {
    /// The innermost `<select>` that a node is, or is in.
    pub fn around(&mut self, document: &Document, node: NodeId) -> Option<NodeId> {
        if !document.has_selects {
            return None;
        }
        let mut path = Vec::new();
        let mut found = None;
        for id in std::iter::once(node).chain(document.ancestors(node)) {
            if let Some(known) = self.0.get(&id) {
                found = *known;
                break;
            }
            path.push(id);
            if document.element(id).is_some_and(|element| element.is_html("select")) {
                found = Some(id);
                break;
            }
        }
        self.0.extend(path.into_iter().map(|id| (id, found)));
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_innermost_one_counts() {
        let mut document = Document::new();
        let top = document.root();
        let mut add = |parent, name: &str| {
            let child = document.create_element(name, Vec::new());
            document.append(parent, child);
            child
        };
        let root = add(top, "html");
        let outer = add(root, "select");
        let between = add(outer, "div");
        let inner = add(between, "select");
        let option = add(inner, "option");
        let mut selects = Selects::default();
        let expected = [(option, Some(inner)), (between, Some(outer)), (inner, Some(inner)), (root, None)];
        for (node, select) in expected.into_iter().chain(expected) {
            assert_eq!(selects.around(&document, node), select);
        }
    }
}
