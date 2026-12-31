//! What changed since the styles of a document were last worked out, so that
//! only what depends on it is worked out again.

use crate::{Document, NodeData, NodeId};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// After more changes than this it is easier to start over.
const MAX_CHANGES: usize = 20_000;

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
}

/// What the styles know about a node.
#[derive(Debug, Default)]
pub(crate) struct Seen {
    has_style: AtomicBool,
    /// Whether a change of its data was written down already.
    is_noted: AtomicBool,
}

#[derive(Debug, Default)]
struct Journal {
    changes: Vec<Change>,
    /// Whether there were too many.
    is_full: bool,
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
        let journal = std::mem::take(self.journals.lock().entry(document).or_default());
        for change in &journal.changes {
            if let Change::Data(id, _) = change
                && let Some(seen) = self.seen(*id)
            {
                seen.is_noted.store(false, Relaxed);
            }
        }
        (!journal.is_full).then_some(journal.changes)
    }

    /// Shows the changes to a document that `take_changes` would return, or
    /// returns `None` if that would.
    pub fn with_changes<T>(&self, document: NodeId, look: impl FnOnce(&[Change]) -> T) -> Option<T> {
        let journals = self.journals.lock();
        let journal = journals.get(&document).filter(|journal| !journal.is_full)?;
        Some(look(&journal.changes))
    }

    fn note(&self, id: NodeId, change: impl FnOnce() -> Change) {
        // Nobody asks about documents that are not shown.
        let mut journals = self.journals.lock();
        let Some(journal) = journals.get_mut(&self.owner(id)) else { return };
        if journal.changes.len() >= MAX_CHANGES {
            (journal.changes, journal.is_full) = (Vec::new(), true);
        }
        if !journal.is_full {
            journal.changes.push(change());
        }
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
        if self.is_styled(parent) {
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
