//! The objects that stand for nodes.

use spook_dom::NodeId;
use spook_js::ObjectId;

/// By the place of the node, as scripts ask for these with nearly every call
/// and the collector asks for all of them.
#[derive(Default)]
pub struct Wrappers(Vec<Option<(NodeId, ObjectId)>>);

impl Wrappers {
    pub fn get(&self, node: NodeId) -> Option<ObjectId> {
        // Another node may have had this place before.
        let (known, object) = (*self.0.get(node.index())?)?;
        (known == node).then_some(object)
    }

    pub fn insert(&mut self, node: NodeId, object: ObjectId) {
        if self.0.len() <= node.index() {
            self.0.resize(node.index() + 1, None);
        }
        self.0[node.index()] = Some((node, object));
    }

    pub fn retain(&mut self, is_live: impl Fn(ObjectId) -> bool) {
        for slot in &mut self.0 {
            if slot.is_some_and(|(_, object)| !is_live(object)) {
                *slot = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use spook_dom::Document;
    use spook_js::{Limits, NoHooks, Vm};

    #[test]
    fn places_are_used_again() {
        let mut vm = Vm::new(Box::new(NoHooks), Limits::default());
        let (one, other) = (vm.new_object(), vm.new_object());
        let mut document = Document::new();
        let first = document.create_text("first");
        let mut wrappers = Wrappers::default();
        wrappers.insert(first, one);
        assert_eq!(wrappers.get(first), Some(one));
        document.remove(first);
        let second = document.create_text("second");
        assert_eq!(first.index(), second.index());
        assert_eq!(wrappers.get(second), None);
        wrappers.insert(second, other);
        assert_eq!((wrappers.get(first), wrappers.get(second)), (None, Some(other)));
        wrappers.retain(|object| object == one);
        assert_eq!(wrappers.get(second), None);
    }
}
