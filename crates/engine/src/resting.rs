//! A mouse that rests while the page moves under it:
//! <https://w3c.github.io/pointerevents/#boundary-events-caused-by-layout-changes>

use crate::view::Places;
use spook_bindings::input::Mouse;
use spook_dom::Interaction;

/// Where the mouse was moved to last, and what there was when it was last looked
/// for what is under it.
pub struct Resting<P = Places> {
    pub mouse: Mouse,
    seen: (P, Interaction),
    /// Whether that was only because of what the mouse itself changed.
    has_followed: bool,
}

impl<P: PartialEq> Resting<P> {
    /// `now` is from before the page heard of the mouse.
    pub fn new(mouse: Mouse, now: (P, Interaction)) -> Self {
        Self { mouse, seen: now, has_followed: false }
    }

    /// Whether something else may be under the mouse in this frame. The styles of
    /// what it is over can move that too, but those that take it from under the
    /// mouse and back again do so only once.
    pub fn wants_look(&mut self, now: (P, Interaction)) -> bool {
        let has_moved = now.0 != self.seen.0;
        if !has_moved && (now.1 == self.seen.1 || self.has_followed) {
            return false;
        }
        self.has_followed = !has_moved;
        self.seen = now;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_resting_mouse_is_only_looked_for_when_something_moved() {
        let over = |target_changes| Interaction { target_changes, ..Interaction::default() };
        let mut resting = Resting::new(Mouse::default(), (1, over(0)));
        // Nothing happens in these frames, or only pictures change.
        assert!(!resting.wants_look((1, over(0))));
        assert!(!resting.wants_look((1, over(0))));
        assert!(resting.wants_look((2, over(0))));
        assert!(!resting.wants_look((2, over(0))));
        // Styles of what it is over now can move something once.
        assert!(resting.wants_look((2, over(1))));
        assert!(!resting.wants_look((2, over(2))));
        assert!(!resting.wants_look((2, over(3))));
        assert!(resting.wants_look((3, over(3))));
        assert!(resting.wants_look((3, over(4))));
    }
}
