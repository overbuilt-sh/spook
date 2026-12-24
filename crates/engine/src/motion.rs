//! Animations and transitions of a document, and when they go on.

use spook_animation::{Animation, Animations, Event, ScrollSource, ScrollState, ScrollTimeline, Watch};
use spook_css::motion::cycled;
use spook_css::timeline::{Inset, Scroller, TimelineScope};
use spook_css::{Changes, ComputedStyle, Display, StyleInput, StyleMap, Styles};
use spook_dom::NodeId;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

pub const FRAME: Duration = Duration::from_millis(16);

pub struct Motion {
    pub animations: RefCell<Animations>,
    /// When the last frame was, and its time in milliseconds.
    last: Cell<(Instant, f64)>,
    /// Whether what is worked out ahead goes on without the page, and scripts
    /// hear of iterations then.
    pub is_played: Cell<Option<bool>>,
    /// Whether any animation here follows scrolling.
    has_scroll: Cell<bool>,
    /// Counts changes that matter to those animations.
    scrolls: Cell<u64>,
}

impl Default for Motion {
    fn default() -> Self {
        let last = Cell::new((Instant::now(), 0.0));
        Self {
            animations: RefCell::default(),
            last,
            is_played: Cell::default(),
            has_scroll: Cell::default(),
            scrolls: Cell::default(),
        }
    }
}

/// The timeline an element defines under a name, if any.
fn definition(owner: NodeId, name: &str, styles: &StyleMap) -> Option<ScrollSource> {
    let style = styles.get(&owner)?;
    let motion = style.motion.as_deref()?;
    let mut found = None;
    for (index, item) in motion.scroll_names.iter().enumerate() {
        if item.as_deref() == Some(name) {
            let axis = cycled(&motion.scroll_axes, index).unwrap_or_default();
            found = Some(ScrollSource::Scroll { node: owner, scroller: Scroller::SelfBox, axis });
        }
    }
    if found.is_some() {
        return found;
    }
    for (index, item) in motion.view_names.iter().enumerate() {
        if item.as_deref() == Some(name) {
            let axis = cycled(&motion.view_axes, index).unwrap_or_default();
            let [start, end] = cycled(&motion.view_insets, index).unwrap_or([Inset::Auto, Inset::Auto]);
            found = Some(ScrollSource::View { node: owner, axis, start, end });
        }
    }
    found
}

fn scopes(owner: NodeId, name: &str, styles: &StyleMap) -> bool {
    let Some(style) = styles.get(&owner) else { return false };
    let Some(motion) = style.motion.as_deref() else { return false };
    match &motion.scope {
        TimelineScope::All => true,
        TimelineScope::Names(names) => names.iter().any(|own| &**own == name),
        TimelineScope::None => false,
    }
}

fn named_source(
    node: NodeId,
    name: &str,
    document: &spook_dom::Document,
    styles: &StyleMap,
    root: NodeId,
) -> Option<ScrollSource> {
    let mut current = Some(node);
    while let Some(owner) = current {
        if let Some(source) = definition(owner, name, styles) {
            return Some(source);
        }
        if scopes(owner, name, styles) || owner == root {
            let mut found = None;
            let mut stack: Vec<NodeId> = document.flat_children(owner).collect();
            stack.reverse();
            while let Some(descendant) = stack.pop() {
                if let Some(source) = definition(descendant, name, styles) {
                    found = Some(source);
                }
                let children: Vec<NodeId> = document.flat_children(descendant).collect();
                stack.extend(children.into_iter().rev());
            }
            return found;
        }
        current = document.flat_parent(owner);
    }
    None
}

impl Motion {
    pub fn version(&self) -> u64 {
        self.animations.borrow().version()
    }

    /// Counts what changed for animations that follow scrolling.
    pub fn scrolls(&self) -> u64 {
        self.scrolls.get()
    }

    /// Whether any animation here follows scrolling.
    pub fn has_scroll(&self) -> bool {
        self.has_scroll.get()
    }

    /// Says that something scrolled. Only pages with such animations care.
    pub fn scroll_changed(&self) {
        if self.has_scroll.get() {
            self.scrolls.set(self.scrolls.get() + 1);
        }
    }

    /// When the last frame was, and its time.
    pub fn last(&self) -> (Instant, f64) {
        self.last.get()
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
    pub fn next_frame(&self, watch: &dyn Fn(&Animation) -> Watch) -> Option<Instant> {
        // Whoever only asks now and then needs to hear of everything.
        let has_listeners = self.is_played.get().unwrap_or(true);
        let next = self.animations.borrow().next_change(has_listeners, watch)?;
        let (last, time) = self.last.get();
        // Nothing waits for years, and scripts may have led to no number at all.
        let wait = (next - time) / 1000.0;
        let wait = Duration::from_secs_f64(if wait.is_nan() { 0.0 } else { wait.clamp(0.0, 1e6) });
        Some(last + wait.max(FRAME))
    }

    /// Brings styles up to date, along with what moves because of that.
    pub fn update(
        &self,
        styles: &mut Styles,
        input: &StyleInput,
        scroll: &mut dyn FnMut(&ScrollTimeline) -> ScrollState,
    ) -> Changes {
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
            let is_hidden = is_hidden(node);
            // What was not there before can still change from something.
            let is_new = before.is_none_or(|before| is_none(before)) && !is_none(after) && !is_hidden;
            let start = if is_new { styles.starting(input, node) } else { None };
            let named = |name: &str| named_source(node, name, document, styles.map(), input.root);
            animations.restyle(node, start.as_ref().or(before), Some(after), is_hidden, &find, &named);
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
        animations.update_scroll(scroll);
        self.has_scroll.set(animations.has_scroll());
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

#[cfg(test)]
mod tests {
    use crate::Page;

    /// The opacity of `#t` right after a script ran.
    fn opacity(page: &mut Page, script: &str) -> f32 {
        page.evaluate(&format!("{script}; getComputedStyle(t).opacity")).unwrap().parse().unwrap()
    }

    #[test]
    fn new_elements_have_a_start() {
        let mut page = Page::new(100.0, 100.0);
        let html = "<!doctype html><style>
            #t { transition: opacity 100s; opacity: 0.9 }
            @starting-style { #t { opacity: 0.1 } .late { opacity: 0.2 } }
            .nested { @starting-style { opacity: 0.3 } }
            #t.late2 { opacity: 0.8 }
            </style><body><script></script>";
        page.load_html(html, None);
        page.wait();
        let near = |a: f32, b: f32| (a - b).abs() < 0.05;
        // It starts there when it comes and when it shows.
        let made = opacity(&mut page, "t = document.createElement('p'); t.id = 't'; document.body.append(t)");
        assert!(near(made, 0.1), "{made}");
        let hidden = opacity(&mut page, "t.style.display = 'none'");
        assert!(near(hidden, 0.9), "{hidden}");
        let shown = opacity(&mut page, "t.style.display = ''");
        assert!(near(shown, 0.1), "{shown}");
        // So does what is in something that shows.
        let around = opacity(
            &mut page,
            "document.body.style.display = 'none'; t.offsetWidth; document.body.style.display = ''",
        );
        assert!(near(around, 0.1), "{around}");
        // It does not matter for what is there already.
        opacity(&mut page, "t.style.transition = 'none'");
        let there = opacity(&mut page, "t.style.transition = ''; t.className = 'late'");
        assert!(near(there, 0.9), "{there}");
    }
}
