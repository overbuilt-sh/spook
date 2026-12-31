//! What changed since the styles of a document were last worked out, so that
//! only what depends on it is worked out again.

use crate::{Document, NodeData, NodeId};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// After more changes than this it is easier to start over.
const MAX_CHANGES: usize = 20_000;

/// Fewer changes than this that came to nothing are not worth the work to
/// close up the others.
const MIN_UNDONE: usize = 64;

/// Something that changed in the part of a tree that has styles.
#[derive(Clone, Debug)]
pub enum Change {
    /// What a node was like before. There is only one of these for a node.
    Data(NodeId, Box<NodeData>),
    /// The text of a child, or something else that is not an element.
    Text {
        parent: NodeId,
    },
    Added {
        parent: NodeId,
        child: NodeId,
    },
    /// `next` came after the child.
    Removed {
        parent: NodeId,
        child: NodeId,
        next: Option<NodeId>,
    },
    /// It was removed and added at once, so what is known of it still goes.
    Moved(NodeId),
    TopLayer(NodeId),
    /// The document itself started or stopped being editable, or has another
    /// language.
    Whole(NodeId),
    /// Something else is in the slots of a shadow tree, given by its host.
    Slots {
        host: NodeId,
    },
    /// A node that does not exist any more.
    Gone(NodeId),
    /// What was here was undone since. `take_changes` has none of these.
    Undone,
}

/// What the styles know about a node.
#[derive(Debug, Default)]
pub(crate) struct Seen {
    has_style: AtomicBool,
    /// Whether a change of its data was written down already.
    is_noted: AtomicBool,
    /// One more than the place in the journal where it was added last, and
    /// where something left that was before it. What is there tells whether
    /// that is still so.
    added: AtomicU32,
    followed: AtomicU32,
}

#[derive(Debug, Default)]
struct Journal {
    changes: Vec<Change>,
    /// Whether there were too many.
    is_full: bool,
    /// How many of them were undone.
    undone: usize,
    /// How often the others were closed up, so that they have other places.
    renewed: usize,
}

impl Journal {
    /// The change at a place that a node has.
    fn at(&self, place: &AtomicU32) -> Option<(usize, &Change)> {
        let index = (place.load(Relaxed) as usize).checked_sub(1)?;
        Some((index, self.changes.get(index)?))
    }

    /// The place of the change that is written down next, for a node.
    fn next_place(&self) -> u32 {
        self.changes.len() as u32 + 1
    }
}

/// By document.
#[derive(Debug, Default)]
pub(crate) struct Journals(Mutex<HashMap<NodeId, Journal>>);

impl Journals {
    fn lock(&self) -> MutexGuard<'_, HashMap<NodeId, Journal>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Document {
    /// Says whether a node has a style that may have to change with it.
    pub fn set_styled(&self, id: NodeId, styled: bool) {
        if let Some(seen) = self.seen(id) {
            seen.has_style.store(styled, Relaxed);
            seen.is_noted.store(false, Relaxed);
        }
    }

    fn is_styled(&self, id: NodeId) -> bool {
        self.seen(id).is_some_and(|seen| seen.has_style.load(Relaxed))
    }

    /// The changes to a document since this was last asked for, or `None` if
    /// there were too many. From then on more are written down.
    pub fn take_changes(&self, document: NodeId) -> Option<Vec<Change>> {
        // Nothing more happens in one that is gone.
        if !self.contains(document) {
            return Some(Vec::new());
        }
        let journal = std::mem::take(self.journals.lock().entry(document).or_default());
        for change in &journal.changes {
            if let Change::Data(id, _) = change
                && let Some(seen) = self.seen(*id)
            {
                seen.is_noted.store(false, Relaxed);
            }
        }
        let Journal { mut changes, is_full, undone, .. } = journal;
        if undone > 0 {
            changes.retain(|change| !matches!(change, Change::Undone));
        }
        (!is_full).then_some(changes)
    }

    /// Shows the changes to a document that `take_changes` would return, or
    /// returns `None` if that would. More are added at the end, but whenever the
    /// number that comes with them is another one, all have other places.
    pub fn with_changes<T>(&self, document: NodeId, look: impl FnOnce(&[Change], usize) -> T) -> Option<T> {
        let journals = self.journals.lock();
        let journal = journals.get(&document).filter(|journal| !journal.is_full)?;
        Some(look(&journal.changes, journal.renewed))
    }

    /// Ends the journal of a document that goes, as nobody will ask for it.
    pub(crate) fn forget_changes(&mut self, document: NodeId) {
        self.journals.0.get_mut().unwrap_or_else(PoisonError::into_inner).remove(&document);
    }

    fn note(&self, id: NodeId, change: impl FnOnce() -> Change) {
        // Nobody asks about documents that are not shown.
        let mut journals = self.journals.lock();
        let Some(journal) = journals.get_mut(&self.owner(id)) else { return };
        if journal.changes.len() >= MAX_CHANGES {
            (journal.changes, journal.is_full) = (Vec::new(), true);
        }
        if journal.is_full {
            return;
        }
        let change = change();
        match &change {
            Change::Added { child, .. } => {
                if let Some(seen) = self.seen(*child) {
                    seen.added.store(journal.next_place(), Relaxed);
                }
            }
            Change::Removed { child, next, .. } => {
                if let Some(seen) = self.seen(*child) {
                    seen.added.store(0, Relaxed);
                }
                if let Some(seen) = next.and_then(|next| self.seen(next)) {
                    seen.followed.store(journal.next_place(), Relaxed);
                }
            }
            _ => {}
        }
        journal.changes.push(change);
    }

    /// A child that came since the changes were last asked for leaves again.
    /// Nobody saw it, so that is as if it had never been there: scripts often
    /// fill a list many times before anything is shown. Returns whether that is
    /// so.
    fn undo_added(&self, parent: NodeId, child: NodeId) -> bool {
        let mut journals = self.journals.lock();
        let Some(journal) = journals.get_mut(&self.owner(parent)) else { return false };
        let Some(seen) = self.seen(child) else { return false };
        let is_followed = matches!(journal.at(&seen.followed),
            Some((_, Change::Removed { next: Some(next), .. })) if *next == child);
        // Then it is the only one that knows where something else left.
        if is_followed {
            return false;
        }
        let index = match journal.at(&seen.added) {
            Some((index, Change::Added { parent: around, child: added }))
                if (*around, *added) == (parent, child) =>
            {
                index
            }
            _ => return false,
        };
        journal.changes[index] = Change::Undone;
        journal.undone += 1;
        if journal.undone >= MIN_UNDONE && journal.undone * 2 > journal.changes.len() {
            self.close_up(journal);
        }
        true
    }

    /// Takes out what was undone.
    fn close_up(&self, journal: &mut Journal) {
        let old = std::mem::take(&mut journal.changes);
        for (index, change) in old.into_iter().enumerate() {
            let (before, now) = (index as u32 + 1, journal.next_place());
            let follow = |place: &AtomicU32| {
                if place.load(Relaxed) == before {
                    place.store(now, Relaxed);
                }
            };
            match &change {
                Change::Undone => continue,
                Change::Added { child, .. } => {
                    self.seen(*child).into_iter().for_each(|seen| follow(&seen.added))
                }
                Change::Removed { next: Some(next), .. } => {
                    self.seen(*next).into_iter().for_each(|seen| follow(&seen.followed))
                }
                _ => {}
            }
            journal.changes.push(change);
        }
        journal.undone = 0;
        journal.renewed += 1;
    }

    pub(crate) fn note_data(&self, id: NodeId) {
        let Some(data) = self.data(id) else { return };
        if !matches!(data, NodeData::Element(_)) {
            if matches!(data, NodeData::Text(_) | NodeData::CData(_))
                && let Some(parent) = self.parent(id).filter(|parent| self.is_styled(*parent))
            {
                self.note(id, || Change::Text { parent });
            }
            return;
        }
        if let Some(seen) = self.seen(id)
            && seen.has_style.load(Relaxed)
            && !seen.is_noted.swap(true, Relaxed)
        {
            self.note(id, || Change::Data(id, Box::new(data.clone())));
        }
    }

    pub(crate) fn note_added(&self, parent: NodeId, child: NodeId) {
        if self.is_styled(parent) {
            self.note(parent, || Change::Added { parent, child });
        }
    }

    pub(crate) fn note_removed(&self, parent: NodeId, child: NodeId, next: Option<NodeId>) {
        if self.is_styled(parent) && !self.undo_added(parent, child) {
            self.note(parent, || Change::Removed { parent, child, next });
        }
    }

    /// A node with all that is in it has another place, but never left:
    /// <https://dom.spec.whatwg.org/#concept-node-move>
    pub fn note_moved(&self, id: NodeId) {
        if self.is_styled(id) {
            self.note(id, || Change::Moved(id));
        }
    }

    pub(crate) fn note_slots(&self, slot: NodeId) {
        if let Some(host) = self.host(self.root_of(slot)) {
            self.note(host, || Change::Slots { host });
        }
    }

    pub(crate) fn note_gone(&self, id: NodeId) {
        if self.is_styled(id) {
            self.note(id, || Change::Gone(id));
        }
    }

    pub(crate) fn note_top_layer(&self, id: NodeId) {
        if self.is_styled(id) {
            self.note(id, || Change::TopLayer(id));
        }
    }

    /// Everything in a document may look different.
    pub(crate) fn note_whole(&self, document: NodeId) {
        self.note(document, || Change::Whole(document));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list() -> (Document, NodeId, Vec<NodeId>) {
        let mut document = Document::new();
        let root = document.root();
        let list = document.create_element("ul", vec![]);
        document.append(root, list);
        let old: Vec<_> = (0..3).map(|_| document.create_element("li", vec![])).collect();
        old.iter().for_each(|child| {
            document.append(list, *child);
        });
        document.take_changes(root);
        [list].iter().chain(&old).for_each(|id| document.set_styled(*id, true));
        (document, list, old)
    }

    #[test]
    fn documents_that_are_gone_have_no_journal() {
        use crate::DocumentKind;

        let mut document = Document::new();
        for _ in 0..50 {
            let other = document.create(NodeData::Document(DocumentKind::default()));
            let list = document.create_element("ul", vec![]);
            document.set_owner(list, other);
            document.append(other, list);
            assert!(document.take_changes(other).is_some());
            [other, list].iter().for_each(|id| document.set_styled(*id, true));
            document.detach(list);
            assert_eq!(document.with_changes(other, |changes, _| changes.len()), Some(1));
            document.append(other, list);
            document.remove(other);
            assert!(document.take_changes(other).is_some_and(|changes| changes.is_empty()));
        }
        assert_eq!(document.journals.lock().len(), 0);
    }

    #[test]
    fn what_comes_and_goes_is_not_written_down() {
        let (mut document, list, old) = list();
        let root = document.root();
        old.iter().for_each(|child| document.detach(*child));
        let mut rows = Vec::new();
        for _ in 0..500 {
            rows.drain(..).for_each(|row| document.detach(row));
            rows.extend((0..100).map(|_| document.create_element("li", vec![])));
            rows.iter().for_each(|row| {
                document.append(list, *row);
            });
            assert!(document.with_changes(root, |changes, _| changes.len()).unwrap() < 400);
        }
        let changes = document.take_changes(root).unwrap();
        let removed = changes.iter().filter_map(|change| match change {
            Change::Removed { child, .. } => Some(*child),
            _ => None,
        });
        assert!(removed.eq(old));
        let added = changes.iter().filter_map(|change| match change {
            Change::Added { child, .. } => Some(*child),
            _ => None,
        });
        assert!(added.eq(rows.iter().copied()));
        assert_eq!(changes.len(), 103);
        // Now somebody saw them.
        rows.iter().for_each(|row| document.detach(*row));
        assert_eq!(document.take_changes(root).unwrap().len(), 100);
    }

    #[test]
    fn a_new_child_that_tells_where_another_left_is_written_down() {
        let (mut document, list, old) = list();
        let root = document.root();
        let new = document.create_element("li", vec![]);
        document.insert_before(list, new, Some(old[1]));
        document.detach(old[0]);
        document.detach(new);
        let changes = document.take_changes(root).unwrap();
        assert!(matches!(changes[..], [
            Change::Added { .. },
            Change::Removed { next: Some(first), .. },
            Change::Removed { child, next: Some(second), .. },
        ] if (first, child, second) == (new, new, old[1])));
    }

    #[test]
    fn a_child_that_was_there_before_still_leaves() {
        let (mut document, list, old) = list();
        let root = document.root();
        document.detach(old[2]);
        document.append(list, old[2]);
        document.detach(old[2]);
        let changes = document.take_changes(root).unwrap();
        assert!(matches!(changes[..], [Change::Removed { child, .. }] if child == old[2]));
    }
}
