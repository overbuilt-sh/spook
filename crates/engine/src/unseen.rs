//! Animations that nobody can see, as what they move is far from the window or
//! shows nothing.
//!
//! They only go on a few times a second, for scripts that look at them. If there
//! is any doubt, something counts as seen.

use crate::geometry::{self, Located};
use crate::laid::{Laid, around};
use crate::onlookers::Sight;
use crate::view::{Frame, View};
use spook_animation::{Animation, Handle, Watch};
use spook_css::{Longhand, Position};
use spook_dom::{Document, NodeId};
use spook_layout::Fragment;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Instant;

/// How far shadows and the like reach. What scrolls comes into view with a new
/// frame, which starts what moves in it.
const MARGIN: f32 = 100.0;
/// Pages can have thousands of animations, and looking for all takes time too.
const MAX_SEARCHES: usize = 64;
/// The same for boxes that may show in one that does not.
const MAX_BOXES: usize = 256;

/// `[left, top, right, bottom]`
type Bounds = [f32; 4];

/// How well one can see some elements, for a layout and how far things had scrolled
/// and turned.
pub type Sights = ([u64; 3], HashMap<NodeId, Sight>);

/// What was found out for a layout, how far things had scrolled and turned, and how
/// many elements had animations.
#[derive(Default)]
pub struct Unseen {
    key: [u64; 4],
    known: HashMap<u64, bool>,
}

impl View {
    /// When the animations of this document go on.
    pub fn next_step(&self) -> Option<Instant> {
        self.next_step_by(&|name| self.is_registered(name))
    }

    /// The same for whoever has the sheets in use, and so has to tell which custom
    /// properties are `registered`.
    pub fn next_step_by(&self, registered: &dyn Fn(&str) -> bool) -> Option<Instant> {
        self.motion.next_frame(&|animation| self.watch(animation, registered))
    }

    /// The same if nobody sees the page, here and in the documents inside.
    pub fn next_unseen_step(&self) -> Option<Instant> {
        let watch = |animation: &Animation| {
            // This notes what waits for a jump.
            self.watch(animation, &|name| self.is_registered(name));
            Watch::Until(f64::INFINITY)
        };
        let inside: Vec<Instant> =
            self.children().iter().filter_map(|child| child.next_unseen_step()).collect();
        inside.into_iter().chain(self.motion.next_frame(&watch)).min()
    }

    fn watch(&self, animation: &Animation, registered: &dyn Fn(&str) -> bool) -> Watch {
        let is_played = self.motion.is_played.get().is_some();
        if is_played
            && !self.turning.try_borrow().is_ok_and(|turning| turning.leads_others)
            && self.pending.try_borrow().is_ok_and(|pending| pending.is_empty())
            && let Some(until) = self.playing.try_borrow().ok().and_then(|playing| playing.until(animation))
        {
            return Watch::Until(until);
        }
        match self.is_unseen(animation) {
            // Whoever looks at it has the page catch up first.
            Some(true) if is_played => Watch::Until(f64::INFINITY),
            Some(true) => Watch::Rarely,
            _ if is_played => {
                let now = self.motion.animations.borrow().now();
                let jump = animation.next_jump(now, registered);
                self.motion.waits.set(self.motion.waits.get() || jump.is_some());
                jump.map_or(Watch::Closely, Watch::Until)
            }
            _ => Watch::Closely,
        }
    }

    /// `None` if that is not known.
    pub fn is_unseen(&self, animation: &Animation) -> Option<bool> {
        if !self.pending.try_borrow().ok()?.is_empty() {
            return None;
        }
        let laid = self.laid.try_borrow().ok()?.clone()?;
        let count = self.motion.animations.try_borrow().ok()?.count() as u64;
        let key = [laid.number, self.scrolls.get(), self.turning.try_borrow().ok()?.count, count];
        let mut unseen = self.unseen.borrow_mut();
        if unseen.key != key {
            *unseen = Unseen { key, known: HashMap::new() };
        }
        if let Some(known) = unseen.known.get(&animation.id) {
            return Some(*known);
        }
        if unseen.known.len() >= MAX_SEARCHES {
            return None;
        }
        let is_unseen = self.is_outside() || self.is_far(&laid, animation).unwrap_or(false);
        unseen.known.insert(animation.id, is_unseen);
        Some(is_unseen)
    }

    /// Whether this document is in another one, somewhere out of sight.
    fn is_outside(&self) -> bool {
        let Some((view, node)) = &self.around else { return false };
        let Some(view) = view.upgrade() else { return true };
        view.has_far(*node).unwrap_or(false) || view.is_outside()
    }

    /// Whether the box of an element is far from the window.
    fn has_far(&self, node: NodeId) -> Option<bool> {
        let laid = self.laid.try_borrow().ok()?.clone()?;
        let document = self.document.try_borrow().ok()?;
        let place = laid.place(&document, node)?;
        let rect = laid.on_window(&place, self.page_scroll());
        let bounds = [rect.x, rect.y, rect.x + rect.width, rect.y + rect.height];
        Some(self.is_beyond(bounds.map(|side| side as f32)))
    }

    /// How well one can see the boxes of an element. If there is any doubt, that is
    /// very well.
    pub fn sight(&self, node: NodeId) -> Sight {
        let own = self.own_sight(node).unwrap_or_default();
        let Some((view, node)) = &self.around else { return own };
        view.upgrade().map_or(Sight::Away, |view| view.sight(*node).max(own))
    }

    /// The same, in the window of this document.
    fn own_sight(&self, node: NodeId) -> Option<Sight> {
        let document = self.document.try_borrow().ok()?;
        if self.is_brought(&document, node) {
            return None;
        }
        let laid = self.laid.try_borrow().ok()?.clone()?;
        let key = [laid.number, self.scrolls.get(), self.turning.try_borrow().ok()?.count];
        let known = &mut *self.sights.try_borrow_mut().ok()?;
        if known.0 != key {
            *known = (key, HashMap::new());
        }
        Some(*known.1.entry(node).or_insert_with(|| self.sight_in(&laid, &document, node)))
    }

    /// Whether an animation may bring an element into view without the user.
    fn is_brought(&self, document: &Document, node: NodeId) -> bool {
        let Ok(animations) = self.motion.animations.try_borrow() else { return true };
        let is_far = |animation: &Handle| {
            animation.try_borrow().is_ok_and(|animation| self.is_unseen(&animation) == Some(true))
        };
        !animations.is_empty()
            && document.flat_ancestors(node).any(|node| !animations.of(node).iter().all(is_far))
    }

    fn sight_in(&self, laid: &Laid, document: &Document, node: NodeId) -> Sight {
        #[cfg(test)]
        tests::SOUGHT.set(tests::SOUGHT.get() + 1);
        let window = self.current_viewport();
        let (width, height) = (window.width, window.height);
        let places = laid.places(document, node);
        let areas = places.iter().filter(|place| place.size != [0.0; 2]).map(|place| {
            let rect = laid.on_window(place, self.page_scroll());
            [rect.x, rect.y, rect.x + rect.width, rect.y + rect.height].map(|side| side as f32)
        });
        let areas: Vec<Bounds> = areas.collect();
        let sight = |area: &Bounds| match () {
            () if is_close(*area, [0.0, 0.0, width, height], [MARGIN; 2]) => Sight::Seen,
            () if is_close(*area, [0.0, 0.0, width, height], [width, height]) => Sight::Near,
            () => Sight::Away,
        };
        let sight = areas.iter().map(sight).min().unwrap_or_default();
        let is_cut_off = || match &*areas {
            [area] => self.is_cut_off(laid, document, node, *area).unwrap_or(false),
            _ => false,
        };
        // It can show at any time, so that it keeps what it has in memory.
        let is_hidden =
            || self.path(laid, document, node).is_some_and(|path| self.shows_nothing(document, &path));
        if sight == Sight::Seen && (is_cut_off() || is_hidden()) { Sight::Near } else { sight }
    }

    /// The box of an element, after those that it is in.
    fn path<'a>(&self, laid: &'a Laid, document: &Document, node: NodeId) -> Option<Vec<Located<'a>>> {
        geometry::path(laid.tree.root.as_ref()?, &laid.movers, &around(document, node), node)
    }

    /// Whether a box around an element hides all of it, as one that scrolls does.
    fn is_cut_off(&self, laid: &Laid, document: &Document, node: NodeId, area: Bounds) -> Option<bool> {
        let path = self.path(laid, document, node)?;
        let ((own, ..), outer) = path.split_last()?;
        let clips = self.clips(laid, outer, own.style.position);
        Some(clips.into_iter().any(|clip| !is_close(area, clip, [MARGIN; 2])))
    }

    /// Where the boxes are on the window that hide what is outside of them, out of
    /// those around something with this `position`.
    fn clips(&self, laid: &Laid, around: &[Located], mut position: Position) -> Vec<Bounds> {
        let mut clips = Vec::new();
        // The boxes of the page itself hide nothing.
        for place in around.iter().skip(2).rev() {
            let fragment = place.0;
            let holds = match position {
                Position::Fixed => fragment.style.contains_fixed(),
                Position::Absolute => fragment.style.contains_absolute(),
                _ => true,
            };
            if !holds {
                continue;
            }
            position = fragment.style.position;
            if let Some(clip) = fragment.clip() {
                let (x, y) = (clip.rect.x - fragment.rect.x, clip.rect.y - fragment.rect.y);
                let area = [x, y, x + clip.rect.width, y + clip.rect.height];
                clips.push(self.bounds(laid, place, area));
            }
        }
        clips
    }

    /// Where an area of a box is on the window.
    fn bounds(&self, laid: &Laid, place: &Located, area: Bounds) -> Bounds {
        let [x, y] = laid.movers.on_window(place.2, self.page_scroll());
        let [left, top, right, bottom] = turned(place.1, area);
        [left + x, top + y, right + x, bottom + y]
    }

    /// Whether an outermost `<svg>` does not show at all, until the page changes or
    /// something is scrolled, and neither do others that refer to any of `named`.
    pub fn is_out_of_sight(&self, node: NodeId, named: &[NodeId]) -> bool {
        let laid = self.laid();
        if !named.is_empty() {
            // Painting shows who refers to what, but only that of the page itself can
            // ask for a frame. Boxes can also go along paths.
            let is_used = |frame: &Rc<Frame>| {
                !Rc::ptr_eq(&frame.laid, &laid)
                    || frame.laid.tree.has_routes()
                    || named.iter().any(|node| frame.painting.referred.contains(node))
            };
            if self.around.is_some() || self.frame.borrow().as_ref().is_none_or(is_used) {
                return false;
            }
        }
        let document = self.document.borrow();
        // Nor a document that is only that.
        if !document.parent(node).is_some_and(|parent| document.element(parent).is_some()) {
            return false;
        }
        laid.place(&document, node).is_none() || self.sight(node) != Sight::Seen
    }

    /// Whether the last of some boxes is hidden, or in one that nothing shows of.
    fn shows_nothing(&self, document: &Document, path: &[Located]) -> bool {
        let Ok(animations) = self.motion.animations.try_borrow() else { return false };
        // It may show soon, without another layout.
        let may_change = |node: NodeId, property: Longhand| {
            let all = animations.of(node);
            all.iter().any(|one| one.try_borrow().map_or(true, |one| one.properties().contains(&property)))
        };
        let Some((own, ..)) = path.last() else { return false };
        // Boxes that only fade keep the style that they were laid out with.
        let Ok(styles) = self.styles.try_borrow() else { return false };
        // What is in one that is clear cannot do anything about that.
        let is_clear = path.iter().any(|(fragment, ..)| {
            let now = fragment.node.and_then(|node| styles.map().get(&node));
            now.unwrap_or(&fragment.style).opacity == 0.0
                && !fragment.node.is_some_and(|node| may_change(node, Longhand::Opacity))
        });
        let mut nodes = path.iter().filter_map(|(fragment, ..)| fragment.node);
        is_clear
            || self.is_hidden_box(document, own, &mut 0)
                && !nodes.any(|node| may_change(node, Longhand::Visibility))
    }

    /// Whether nothing in a box is visible.
    fn is_hidden_box(&self, document: &Document, fragment: &Fragment, seen: &mut usize) -> bool {
        *seen += 1;
        if fragment.style.visible || *seen > MAX_BOXES {
            return false;
        }
        // Shapes have no boxes.
        let is_svg = |node: &NodeId| document.element(*node).is_some_and(|element| element.name == "svg");
        if fragment.is_replaced()
            && let Some(node) = fragment.node.filter(is_svg)
        {
            let Ok(styles) = self.styles.try_borrow() else { return false };
            let mut inside = document.descendants(node);
            let is_hidden = |node: NodeId| styles.map().get(&node).is_none_or(|style| !style.visible);
            if !inside.by_ref().take(MAX_BOXES).all(is_hidden) || inside.next().is_some() {
                return false;
            }
        }
        fragment.children.iter().all(|child| self.is_hidden_box(document, child, seen))
    }

    /// Whether something is further from the window than that is large.
    fn is_beyond(&self, [left, top, right, bottom]: Bounds) -> bool {
        let window = self.current_viewport();
        let (width, height) = (window.width, window.height);
        let [across, down] = match self.motion.is_played.get() {
            Some(_) => [MARGIN; 2],
            None => [width, height],
        };
        right < -across || bottom < -down || left > width + across || top > height + down
    }

    fn is_far(&self, laid: &Laid, animation: &Animation) -> Option<bool> {
        let (node, part) = animation.target?;
        let document = self.document.try_borrow().ok()?;
        let path = self.path(laid, &document, node)?;
        let ((own, ..), outer) = path.split_last()?;
        // Others can depend on where it is, but not on this.
        if animation.largest().is_some() && self.shows_nothing(&document, &path) {
            return Some(true);
        }
        let is_beyond = |place: &Located, area: Bounds| self.is_beyond(self.bounds(laid, place, area));

        let style = match part {
            Some(part) => own.style.parts.as_deref()?.get(part)?,
            None => &own.style,
        };
        // Nothing gets out of a box that hides what is outside of it.
        let inside = if part.is_some() { &path } else { outer };
        if self.clips(laid, inside, style.position).into_iter().any(|clip| self.is_beyond(clip)) {
            return Some(true);
        }

        // The box of a pseudo-element, and where it is in that of its element.
        let (moved, at) = match part {
            None => (*own, [0.0; 2]),
            Some(_) => {
                let child = own.children.iter().find(|child| Rc::ptr_eq(&child.style, style))?;
                (child, [child.rect.x, child.rect.y])
            }
        };
        let largest = animation.largest()?;
        // It may go around a point that is far away.
        let is_centered = style.transform.as_ref().is_none_or(|transform| {
            let is_only_list = animation.properties().iter().all(|property| {
                !matches!(property, spook_css::Longhand::Rotate | spook_css::Longhand::Scale)
            });
            transform.origin.is_none() && (is_only_list || transform.list.is_empty())
        });
        if !is_centered || !moved.children.summary().is_simple {
            return None;
        }
        // Curves can go beyond their end.
        let [left, top, right, bottom] = reach(moved, 2.0 * largest);
        Some(is_beyond(path.last()?, [left + at[0], top + at[1], right + at[0], bottom + at[1]]))
    }
}

/// Whether two areas are not further apart than this.
fn is_close(one: Bounds, other: Bounds, [across, down]: [f32; 2]) -> bool {
    one[0] <= other[2] + across
        && other[0] <= one[2] + across
        && one[1] <= other[3] + down
        && other[1] <= one[3] + down
}

/// Everything around the middle of a box that it reaches in any direction, if
/// it is made so many times as large.
fn reach(fragment: &Fragment, by: f32) -> Bounds {
    let (width, height) = (fragment.rect.width, fragment.rect.height);
    let [left, top, right, bottom] = fragment.children.summary().reach;
    let middle = [width / 2.0, height / 2.0];
    let across = (middle[0] - left.min(0.0)).max(right.max(width) - middle[0]);
    let down = (middle[1] - top.min(0.0)).max(bottom.max(height) - middle[1]);
    let radius = across.hypot(down) * by;
    [middle[0] - radius, middle[1] - radius, middle[0] + radius, middle[1] + radius]
}

fn turned([a, b, c, d, e, f]: [f32; 6], [left, top, right, bottom]: Bounds) -> Bounds {
    let corners = [[left, top], [right, top], [left, bottom], [right, bottom]];
    let corners = corners.map(|[x, y]| [a * x + c * y + e, b * x + d * y + f]);
    let least = |axis: usize| corners.iter().map(|corner| corner[axis]).fold(f32::INFINITY, f32::min);
    let most = |axis: usize| corners.iter().map(|corner| corner[axis]).fold(f32::NEG_INFINITY, f32::max);
    [least(0), least(1), most(0), most(1)]
}

#[cfg(test)]
pub mod tests {
    use crate::Page;
    use std::cell::Cell;
    use std::time::{Duration, Instant};

    thread_local! {
        /// How often it was looked for where something is.
        pub static SOUGHT: Cell<u64> = const { Cell::new(0) };
    }

    /// Whether a page needs all frames for an animation of `#t`.
    fn is_seen(html: &str) -> bool {
        let mut page = Page::new(100.0, 100.0);
        let rules = "<!doctype html><style>
            * { margin: 0 } #t, #t::before { width: 10px; height: 10px }
            .clip { overflow: hidden; height: 20px } .far { height: 900px }
            .turn { animation: turn 1s infinite } @keyframes turn { to { transform: rotate(360deg) } }
            .fade { animation: fade 1s infinite } @keyframes fade { to { opacity: 0 } }
            .move { animation: move 1s infinite } @keyframes move { to { transform: translateY(-900px) } }
            .shine::before { content: ''; display: block; animation: move 1s infinite }
            .spin::before { content: ''; display: block; animation: turn 1s infinite }
            </style>";
        page.load_html(&format!("{rules}{html}"), None);
        page.wait();
        for _ in 0..3 {
            page.scene(1.0);
            page.poll();
        }
        // A step that is far away is near as well if the machine was busy since, but not each time.
        (0..4).all(|_| {
            std::thread::sleep(Duration::from_millis(60));
            page.poll();
            page.scene(1.0);
            let next = page.next_step().expect("something moves");
            next.saturating_duration_since(Instant::now()).as_millis() < 100
        })
    }

    #[test]
    fn what_nobody_sees_rests() {
        for (html, expected) in [
            ("<div id=t class=turn></div>", true),
            ("<div class=far></div><div id=t class=turn></div>", false),
            ("<div class=far></div><div id=t class=fade></div>", false),
            // This one comes into view by itself.
            ("<div class=far></div><div id=t class=move></div>", true),
            ("<div class=far></div><div class=clip><div id=t class=move></div></div>", false),
            ("<div class=far></div><div id=t class='clip shine'></div>", false),
            ("<div class=far></div><div id=t class=shine></div>", true),
            ("<div class=far></div><div id=t class=spin></div>", false),
            ("<div id=t class=spin></div>", true),
            // A loading sign that is only there when it is needed.
            ("<div style='visibility: hidden'><div id=t class=turn>x</div></div>", false),
            (
                "<div style='visibility: hidden'><div id=t class=turn><b style='visibility: visible'>x</b></div></div>",
                true,
            ),
            ("<div style='opacity: 0'><div id=t class=turn>x</div></div>", false),
            ("<div id=t class=turn style='opacity: 0'>x</div>", false),
            ("<div id=t class=fade style='opacity: 0'>x</div>", true),
            ("<div class=fade style='opacity: 0'><div id=t class=turn>x</div></div>", true),
            // It is not in the box that hides things.
            (
                "<div class=far></div><div class=clip><div id=t class=move style='position: absolute'></div></div>",
                true,
            ),
            ("<div class=far></div><div id=t class=turn style='transform-origin: 0 -900px'></div>", true),
            (
                "<div class=far></div><div id=t class=turn></div><div class=fade style='position: fixed; top: 0'>x</div>",
                true,
            ),
        ] {
            assert_eq!(is_seen(html), expected, "{html}");
        }
    }
}
