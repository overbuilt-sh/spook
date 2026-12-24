//! Animations and transitions of a document, and when they go on.

use spook_animation::{Animation, Animations, Event};
use spook_css::{Changes, ComputedStyle, Display, StyleInput, Styles};
use spook_dom::NodeId;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

const FRAME: Duration = Duration::from_millis(16);

pub struct Motion {
    pub animations: RefCell<Animations>,
    /// When the last frame was, and its time in milliseconds.
    last: Cell<(Instant, f64)>,
}

impl Default for Motion {
    fn default() -> Self {
        Self { animations: RefCell::default(), last: Cell::new((Instant::now(), 0.0)) }
    }
}

impl Motion {
    pub fn version(&self) -> u64 {
        self.animations.borrow().version()
    }

    /// Goes on to the time of another frame.
    pub fn advance(&self, time: f64) -> Vec<Event> {
        self.last.set((Instant::now(), time));
        self.animations.borrow_mut().advance(time)
    }

    /// Goes on where nobody listens.
    pub fn advance_alone(&self) {
        let (last, time) = self.last.get();
        self.advance(time + last.elapsed().as_secs_f64() * 1000.0);
        self.animations.borrow_mut().take_news();
    }

    /// When the next frame has something to do here.
    pub fn next_frame(&self, is_hidden: &dyn Fn(&Animation) -> bool) -> Option<Instant> {
        let next = self.animations.borrow().next_change(is_hidden)?;
        let (last, time) = self.last.get();
        // Nothing waits for years, and scripts may have led to no number at all.
        let wait = (next - time) / 1000.0;
        let wait = Duration::from_secs_f64(if wait.is_nan() { 0.0 } else { wait.clamp(0.0, 1e6) });
        Some(last + wait.max(FRAME))
    }

    /// Brings styles up to date, along with what moves because of that.
    pub fn update(&self, styles: &mut Styles, input: &StyleInput) -> Changes {
        let mut changes = styles.update(input);
        let mut animations = self.animations.borrow_mut();
        if !animations.is_empty() {
            changes.gone.iter().for_each(|node| animations.forget(*node));
        }
        let document = input.document;
        let moving = std::mem::take(&mut changes.moving);
        // Those in something that appeared or disappeared start or end as well.
        let is_none = |style: &ComputedStyle| style.display == Display::None;
        let is_turned = |(node, before): &(NodeId, Option<Rc<ComputedStyle>>)| {
            let now = styles.map().get(node).filter(|_| before.is_some());
            now.is_some_and(|now| before.as_ref().is_some_and(|before| is_none(before) != is_none(now)))
        };
        let mut inside = Vec::new();
        for (top, _) in changes.styles.iter().filter(|change| is_turned(change)) {
            let mut open: Vec<NodeId> = document.flat_children(*top).collect();
            while let Some(node) = open.pop() {
                open.extend(document.flat_children(node));
                let Some(style) = styles.map().get(&node) else { continue };
                if style.moves() && !inside.contains(&node) && !moving.iter().any(|m| m.node == node) {
                    inside.push(node);
                }
            }
        }
        let is_hidden = |node: NodeId| {
            let mut around =
                std::iter::successors(document.flat_parent(node), |up| document.flat_parent(*up));
            around.any(|node| styles.map().get(&node).is_some_and(|style| is_none(style)))
        };
        let mut restyle = |node, before: Option<&Rc<ComputedStyle>>, after: &Rc<ComputedStyle>| {
            let find = |name: &str| input.engine.keyframes(document, node, name, input.viewport);
            animations.restyle(node, before, Some(after), is_hidden(node), &find);
        };
        for moving in moving {
            restyle(moving.node, moving.before.as_ref(), &moving.after);
        }
        for node in inside {
            if let Some(own) = styles.map().base(&node) {
                restyle(node, None, own);
            }
        }
        animations.retain(|node| styles.map().get(&node).is_some());
        for (node, effects) in animations.take_effects() {
            styles.set_effects(node, effects);
        }
        if styles.is_affected() {
            // What moves only because something else does has no transitions.
            changes.extend(styles.update(input));
        }
        changes
    }
}
