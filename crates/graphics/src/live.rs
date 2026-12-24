//! What animations change most: where a group is, how opaque it is and its
//! filters. These can change without a new display list.

use crate::DisplayItem;
use spook_css::filter::Filter;
use std::borrow::Cow;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

const IDENTITY: [f32; 6] = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

/// How a group looks at one moment. This is all that a program which draws has
/// to be told about a step of an animation.
#[derive(Clone, Debug, PartialEq)]
pub struct Look {
    /// From the coordinates of the group to those around it.
    pub transform: [f32; 6],
    pub opacity: f32,
    pub filters: Option<Arc<[Filter<f32>]>>,
}

impl Default for Look {
    fn default() -> Self {
        Self { transform: IDENTITY, opacity: 1.0, filters: None }
    }
}

/// The three apply at different places of a list.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LookPart {
    Transform,
    Opacity,
    Filters,
}

/// The look of a group as it is now.
#[derive(Debug)]
pub struct Live {
    /// No other one has the same.
    pub id: u64,
    look: Mutex<Look>,
}

impl Live {
    pub fn new(look: Look) -> Self {
        static LAST: AtomicU64 = AtomicU64::new(0);
        Self { id: LAST.fetch_add(1, Ordering::Relaxed) + 1, look: Mutex::new(look) }
    }

    pub fn get(&self) -> Look {
        self.look.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    pub fn set(&self, look: Look) {
        *self.look.lock().unwrap_or_else(PoisonError::into_inner) = look;
    }
}

impl Look {
    /// The push that does the same as this now.
    pub fn push(&self, part: LookPart) -> DisplayItem {
        match (part, &self.filters) {
            (LookPart::Transform, _) => {
                let [a, b, c, d, ..] = self.transform;
                let is_flat = a * d - b * c == 0.0 || self.transform.iter().any(|n| !n.is_finite());
                if is_flat {
                    // Nothing has any area then.
                    return DisplayItem::PushClip { rect: [0.0; 4], radii: Default::default() };
                }
                DisplayItem::PushTransform(self.transform)
            }
            (LookPart::Opacity, _) if self.opacity < 1.0 => DisplayItem::PushOpacity(self.opacity),
            (LookPart::Filters, Some(filters)) => DisplayItem::PushFilters(filters.clone()),
            _ => DisplayItem::PushTransform(IDENTITY),
        }
    }
}

impl DisplayItem {
    /// The same as it is now, for whoever draws it at once.
    pub fn now(&self) -> Cow<'_, Self> {
        match self {
            Self::PushLive(part, live) => Cow::Owned(live.get().push(*part)),
            _ => Cow::Borrowed(self),
        }
    }
}
