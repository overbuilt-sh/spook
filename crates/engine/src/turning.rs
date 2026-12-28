//! Boxes whose transform, opacity or filters change all the time.
//!
//! The first such change of a box draws the page again, with a [`Live`] look
//! for the box. All later ones only set that look: the boxes and the display
//! list stay as they are. The boxes then have an older style, which only matters
//! for how far things scroll. Whoever needs that asks for [`View::settled`].

use crate::scroll::Tree;
use spook_animation::Target;
use spook_css::ComputedStyle;
use spook_css::filter::colored;
use spook_dom::NodeId;
use spook_graphics::{Live, Look};
use spook_layout::{Fragment, Rect};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long after a change a box counts as one that will change again.
const MEMORY: Duration = Duration::from_secs(3);

/// A piece of a box with a live look.
pub struct Group {
    pub live: Arc<Live>,
    /// Without what is in it.
    shell: Fragment,
    /// Where the fragment is in memory, which identifies it in a [`Tree`].
    address: usize,
    /// Where the piece is on the page, without any transforms.
    corner: [f32; 2],
    /// The left, upper, right and lower edges of all in it there, if that is
    /// simple.
    reach: Option<[f32; 4]>,
}

/// By elements and pseudo-elements.
pub type Groups = HashMap<Target, Vec<Group>>;

impl Group {
    pub fn new(fragment: &Fragment, rect: Rect, transform: Option<[f32; 6]>) -> Self {
        let corner = [rect.x, rect.y];
        let live = Arc::new(Live::new(look(&fragment.style, corner, transform)));
        let inside = fragment.children.summary();
        let [left, top, right, bottom] = inside.reach;
        let reach = inside.is_simple.then(|| {
            [
                rect.x + left.min(0.0),
                rect.y + top.min(0.0),
                rect.x + right.max(rect.width),
                rect.y + bottom.max(rect.height),
            ]
        });
        let address = std::ptr::from_ref(fragment).addr();
        Self { live, shell: fragment.shell(), address, corner, reach }
    }

    /// Whether another style points what is inside in other directions, or makes
    /// it larger. That also changes which way things in it scroll.
    pub fn is_bent(&self, style: &Rc<ComputedStyle>, movers: &Tree) -> bool {
        let [old, new] = self.transforms(style, movers);
        let directions = |transform: Option<[f32; 6]>| transform.map(|[a, b, c, d, ..]| [a, b, c, d]);
        directions(old) != directions(new)
    }

    /// Whether another style puts what is inside somewhere else.
    pub fn is_moved(&self, style: &Rc<ComputedStyle>, movers: &Tree) -> bool {
        let [old, new] = self.transforms(style, movers);
        old != new
    }

    /// The transform that this has, and the one of another style.
    fn transforms(&self, style: &Rc<ComputedStyle>, movers: &Tree) -> [Option<[f32; 6]>; 2] {
        let old = movers.turned(self.address).or_else(|| self.shell.transform());
        let mut new = self.shell.clone();
        new.style = style.clone();
        [old, new.transform()]
    }

    /// Whether another style has the same transform.
    pub fn is_still(&self, style: &ComputedStyle) -> bool {
        self.shell.style.transform == style.transform
    }

    /// Whether all of this is surely in one of these areas of the page, if only
    /// its own transform moves it.
    pub fn is_in(&self, areas: &[Rect]) -> bool {
        let Some([left, top, right, bottom]) = self.reach else { return false };
        let [a, b, c, d, e, f] = self.live.get().transform;
        let corners = [[left, top], [right, top], [left, bottom], [right, bottom]]
            .map(|[x, y]| [a * x + c * y + e, b * x + d * y + f]);
        areas.iter().any(|area| {
            corners.iter().all(|[x, y]| {
                (area.x..=area.x + area.width).contains(x) && (area.y..=area.y + area.height).contains(y)
            })
        })
    }

    /// How this looks with some other styles.
    pub fn looks(&self, styles: &[Rc<ComputedStyle>]) -> Vec<Look> {
        let mut shell = self.shell.clone();
        let look = |style: &Rc<ComputedStyle>| {
            shell.style = style.clone();
            look(style, self.corner, shell.transform())
        };
        styles.iter().map(look).collect()
    }

    /// Makes this look as another style says.
    pub fn turn(&mut self, style: &Rc<ComputedStyle>, movers: &Tree) {
        self.shell.style = style.clone();
        let transform = self.shell.transform();
        if let Some(transform) = transform {
            movers.turn(self.address, transform);
        }
        self.live.set(look(style, self.corner, transform));
    }
}

fn look(style: &ComputedStyle, corner: [f32; 2], transform: Option<[f32; 6]>) -> Look {
    Look {
        transform: transform.map_or(Look::default().transform, |transform| on_page(transform, corner)),
        opacity: style.opacity,
        filters: style.filters.as_ref().map(|filters| colored(filters, style.color)),
    }
}

/// A transform is around its box, but the page is drawn around its own corner.
pub fn on_page([a, b, c, d, e, f]: [f32; 6], [x, y]: [f32; 2]) -> [f32; 6] {
    [a, b, c, d, e + x - a * x - c * y, f + y - b * x - d * y]
}

#[derive(Default)]
pub struct Turning {
    /// The boxes that get a live look when they are drawn, and when they last
    /// changed.
    recent: HashMap<Target, Instant>,
    /// Those whose fragments have an older style.
    pub stale: HashSet<NodeId>,
    /// Whether any of these may change how far something scrolls.
    pub spreads: bool,
    last: Option<Instant>,
    /// Whether boxes changed that have no animation of their own, as they get
    /// their look from others or from scripts.
    pub leads_others: bool,
    /// Counts the changes.
    pub count: u64,
}

impl Turning {
    /// Those whose fragments have an older style, for another layout.
    pub fn take_stale(&mut self) -> HashSet<NodeId> {
        self.spreads = false;
        std::mem::take(&mut self.stale)
    }

    /// Notes a change of a box that may come again.
    pub fn note(&mut self, target: Target) {
        let now = Instant::now();
        self.recent.insert(target, now);
        self.last = Some(now);
    }

    /// Notes that a box goes on without the page.
    pub fn keep(&mut self, target: Target) {
        self.recent.insert(target, Instant::now());
    }

    /// Forgets boxes that came to rest.
    pub fn tidy(&mut self) {
        self.recent.retain(|_, last| last.elapsed() < MEMORY);
    }

    pub fn is_live(&self, target: Target) -> bool {
        self.recent.contains_key(&target)
    }

    /// Whether nothing changed for some frames.
    pub fn rests(&self) -> bool {
        self.last.is_none_or(|last| last.elapsed() > Duration::from_millis(100))
    }
}

#[cfg(test)]
mod tests {
    use crate::Page;
    use crate::timing::{Stage, take};

    const PAGE: &str = "<!doctype html><style>
            * { margin: 0 } body { height: 80px; overflow: hidden }
            div { width: 20px; height: 20px; background: blue; position: absolute; left: 20px; top: 20px }
            span { display: block; width: 10px; height: 10px; background: red }
            #under { left: 30px; background: lime }
        </style><div id=under></div><div id=box><span id=inner></span></div>";

    fn draw(page: &mut Page) -> Vec<u8> {
        let scene = page.scene(1.0);
        let mut pixels = vec![0; 80 * 80 * 4];
        page.rasterizer().draw(&scene, &mut pixels, 80, 80, 1.0);
        pixels
    }

    fn open(style: &str) -> Page {
        let mut page = Page::new(80.0, 80.0);
        page.load_html(PAGE, None);
        page.wait();
        set(&mut page, style);
        page
    }

    fn set(page: &mut Page, style: &str) {
        page.evaluate(&format!("document.querySelector('#box').style.cssText = `{style}`")).unwrap();
    }

    const PLACE: &str = "JSON.stringify([inner, box].map(n => n.getBoundingClientRect()))
        + (document.elementFromPoint(52, 25)?.id ?? '')";

    #[test]
    fn printing_forgets_no_turned_box() {
        let wide = |page: &mut Page| page.evaluate("document.scrollingElement.scrollWidth + ''").unwrap();
        let mut page = open("transform: translate(1px)");
        draw(&mut page);
        set(&mut page, "transform: translate(140px)");
        page.scene(1.0);
        assert!(!page.print([400.0, 200.0]).is_empty());
        assert_eq!(wide(&mut page), "180");
        set(&mut page, "transform: translate(20px)");
        assert!(draw(&mut page) == draw(&mut open("transform: translate(20px)")));
    }

    #[test]
    fn turned_boxes_look_as_if_drawn_anew() {
        let steps: [&[&str]; 4] = [
            &[
                "transform: translate(1px)",
                "transform: translate(30px, 2px)",
                "transform: scale(0)",
                "transform: rotate(30deg) scale(1.5)",
                "transform: translate(28px)",
            ],
            &["opacity: 0.1", "opacity: 0.5", "opacity: 0", "opacity: 0.9"],
            &["filter: blur(1px)", "filter: blur(3px)", "filter: blur(0) opacity(0.5)"],
            &[
                "will-change: opacity",
                "will-change: opacity; opacity: 0.5",
                "will-change: opacity",
                "will-change: opacity; opacity: 0.2",
            ],
        ];
        for steps in steps {
            let mut page = open(steps[0]);
            draw(&mut page);
            for (index, step) in steps.iter().enumerate().skip(1) {
                set(&mut page, step);
                take();
                let pixels = draw(&mut page);
                let count = take().count;
                let work = [Stage::Layout, Stage::Paint].map(|stage| count[stage as usize]);
                // The first one finds out that the box changes.
                assert_eq!(work, if index == 1 { [1; 2] } else { [0; 2] }, "for {step}");
                let mut fresh = open(step);
                assert!(pixels == draw(&mut fresh), "{step} looks different");
                let [place, expected] = [&mut page, &mut fresh].map(|page| page.evaluate(PLACE).unwrap());
                assert_eq!(place, expected, "{step}");
            }
        }
    }

    #[test]
    fn turned_boxes_can_make_others_scroll_further() {
        let mut page = open("transform: translate(1px)");
        page.evaluate("document.body.style.overflow = 'visible'").unwrap();
        for by in [50, 100, 150] {
            set(&mut page, &format!("transform: translateY({by}px)"));
            draw(&mut page);
        }
        let mut fresh = open("transform: translateY(150px)");
        fresh.evaluate("document.body.style.overflow = 'visible'").unwrap();
        let [height, expected] = [&mut page, &mut fresh]
            .map(|page| page.evaluate("document.documentElement.scrollHeight").unwrap());
        assert_eq!((height.as_str(), expected.as_str()), ("190", "190"));
    }

    #[test]
    fn boxes_that_turn_inside_the_page_let_it_scroll_at_once() {
        let mut page = open("transform: translate(1px)");
        page.evaluate("document.body.style.cssText = 'overflow: visible; height: 900px'").unwrap();
        draw(&mut page);
        for (by, height) in [(5, 900), (9, 900), (700, 900), (950, 991), (990, 1031), (20, 900)] {
            // Two of each, as the first one can have another layout.
            for by in [by, by + 1] {
                take();
                set(&mut page, &format!("transform: translateY({by}px)"));
                draw(&mut page);
            }
            // Long enough for it to rest.
            std::thread::sleep(std::time::Duration::from_millis(120));
            page.wheel_turned(40.0, 40.0, [0.0, 3.0], Default::default());
            if by < 20 || by == 700 {
                assert_eq!(take().count[Stage::Layout as usize], 0, "at {by}");
            }
            let found = page.evaluate("document.documentElement.scrollHeight").unwrap();
            assert_eq!(found, height.to_string(), "at {by}");
        }
    }

    #[test]
    fn other_changes_still_show() {
        let mut page = open("transform: translate(1px)");
        for by in [2, 3] {
            set(&mut page, &format!("transform: translate({by}px)"));
            draw(&mut page);
        }
        let style = "transform: translate(4px); background: black; width: 30px";
        set(&mut page, style);
        assert!(draw(&mut page) == draw(&mut open(style)));
    }
}
