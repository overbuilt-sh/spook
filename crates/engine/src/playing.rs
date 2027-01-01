//! Animations that go on without the page.
//!
//! What only turns, fades or filters boxes is worked out ahead, as a [`Track`]
//! for each box. Whoever draws the page plays those by itself. So the page can
//! sleep until something else happens, and nothing stops while it is busy.
//! Animations that repeat are known as a whole, and others for some time.

use crate::motion::FRAME;
use crate::turning::Group;
use crate::view::View;
use spook_animation::{Animation, Course, Span, Target};
use spook_css::ComputedStyle;
use spook_dom::Document;
use spook_graphics::Track;
use spook_text::TextShaper;
use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// From one look to the next, in milliseconds.
const STEP: f64 = 1000.0 / 60.0;
/// How many looks are worked out for one frame. The others wait for the next,
/// so that no frame takes long.
const BUDGET: usize = 512;
/// How long before a track ends the next one is made, in milliseconds.
const EARLY: f64 = 100.0;

/// What is played elsewhere.
#[derive(Default)]
pub struct Playing(HashMap<Target, Play>);

struct Play {
    course: Course,
    /// The style without its effects.
    base: Rc<ComputedStyle>,
    /// The looks that it is about.
    lives: Vec<u64>,
    known: Option<Known>,
}

struct Known {
    tracks: Vec<Track>,
    /// When the page has to go on with it.
    until: f64,
}

/// What a page tells about playing it elsewhere.
pub struct Player {
    /// Whether scripts hear of each iteration.
    pub has_listeners: bool,
    pub can_play: bool,
    left: Cell<usize>,
    pub tracks: Vec<Track>,
}

impl Player {
    pub fn new(has_listeners: bool) -> Self {
        Self { has_listeners, can_play: true, left: Cell::new(BUDGET), tracks: Vec::new() }
    }
}

impl Playing {
    /// The transform of a look at some time.
    pub fn transform(&self, live: u64, at: Instant) -> Option<[f32; 6]> {
        let mut tracks =
            self.0.values().filter_map(|play| play.known.as_ref()).flat_map(|known| &known.tracks);
        tracks.find(|track| track.id == live).map(|track| track.at(at).transform)
    }

    /// Until when an animation goes on without the page.
    pub fn until(&self, animation: &Animation) -> Option<f64> {
        let play = self.0.get(&animation.target?)?;
        play.known.as_ref().filter(|_| play.course.has(animation)).map(|known| known.until)
    }
}

impl View {
    /// Works out what can go on without the page after the last frame, and lets
    /// it do that from now on.
    pub fn play(&self, player: &mut Player) {
        self.motion.is_played.set(Some(player.has_listeners));
        self.children().iter().for_each(|child| child.play(player));
        let mut playing = self.playing.borrow_mut();
        let mut old = std::mem::take(&mut playing.0);
        let animations = self.motion.animations.borrow();
        // Something else is about to change.
        if !player.can_play || animations.is_empty() || !self.pending.borrow().is_empty() {
            return;
        }
        let Some(frame) = self.frame.borrow().clone() else { return };
        let now = animations.now();
        for target in animations.moving() {
            let all = animations.of(target.0);
            let mut all = all.iter().map(|one| one.borrow()).filter(|one| one.target == Some(target));
            if all.all(|animation| self.is_unseen(&animation) == Some(true)) {
                continue;
            }
            let Some(groups) = frame.painting.groups.get(&target) else { continue };
            let styles = self.styles.borrow();
            let find = |own: Option<&Rc<ComputedStyle>>| match target.1 {
                Some(part) => own?.parts.as_deref()?.get(part).cloned(),
                None => own.cloned(),
            };
            let Some(base) = find(styles.map().base(&target.0)) else { continue };
            let Some(style) = find(styles.map().get(&target.0)) else { continue };
            drop(styles);
            let Some(course) = animations.course(target) else { continue };
            self.turning.borrow_mut().keep(target);
            let lives: Vec<u64> = groups.iter().map(|group| group.live.id).collect();
            let is_same = |old: &Play| {
                old.course.is_same(&course)
                    && old.lives == lives
                    && (Rc::ptr_eq(&old.base, &base) || old.base == base)
            };
            let known = match old.remove(&target).filter(is_same) {
                Some(Play { known: Some(known), .. }) if now < known.until - EARLY / 2.0 => Some(known),
                // This time nothing else changed about it.
                Some(_) => self.look_ahead(&frame.laid.movers, target, &course, groups, &style, player),
                None => None,
            };
            if let Some(known) = &known {
                player.tracks.extend(known.tracks.iter().cloned());
            }
            playing.0.insert(target, Play { course, base, lives, known });
        }
    }

    fn look_ahead(
        &self,
        movers: &crate::scroll::Tree,
        target: Target,
        course: &Course,
        groups: &[Group],
        now_styled: &ComputedStyle,
        player: &Player,
    ) -> Option<Known> {
        let (start, now) = self.motion.last();
        let Span { length, repeats } = course.span(now)?;
        let steps = (length / STEP).ceil().max(1.0);
        let step = length / steps;
        let count = steps as usize + usize::from(!repeats);
        // One always fits, however long it is.
        if player.left.get() < count.min(BUDGET) {
            return None;
        }
        player.left.set(player.left.get().saturating_sub(count));

        let effects: Vec<_> = (0..count).map(|index| course.effects(now + index as f64 * step)).collect();
        let document = self.document.borrow();
        let units = |font: &_, unit| self.fonts.unit(font, unit);
        let styles = self.styles.borrow().samples(&document, target, &effects, &units);
        let styles: Vec<Rc<ComputedStyle>> = styles.into_iter().map(Rc::new).collect();
        let first = styles.first()?;
        if styles.len() != count
            || !first.is_only_turned(now_styled)
            || !styles.iter().all(|style| first.is_only_turned(style))
        {
            return None;
        }
        // What scrolls in there has to know where it is.
        let turns = styles.iter().any(|style| !style.is_as_turned(first));
        if turns && (holds_movers(&document, movers, target) || movers.holds_anchors(&document, target.0)) {
            return None;
        }
        let track = |group: &Group| {
            let looks: Arc<[_]> = group.looks(&styles).into();
            let step = Duration::from_secs_f64(step.max(0.1) / 1000.0);
            let track = Track { id: group.live.id, start, step, looks, repeats };
            // Anything else would jump.
            (track.looks[0] == group.live.get()).then_some(track)
        };
        let tracks = groups.iter().map(track).collect::<Option<Vec<Track>>>()?;
        let is_end = repeats || course.span(now + length).is_none();
        let until = if repeats { f64::INFINITY } else { now + length };
        Some(Known { tracks, until: if is_end { until } else { (until - EARLY).max(now + 1.0) } })
    }

    /// Whether something here went on without the page since its last frame.
    pub fn is_behind(&self) -> bool {
        self.goes_on_here() && self.motion.last().0.elapsed() > FRAME
            || self.children().iter().any(|child| child.is_behind())
    }

    /// Whether anything goes on without the page.
    pub fn goes_on(&self) -> bool {
        self.goes_on_here() || self.children().iter().any(|child| child.goes_on())
    }

    fn goes_on_here(&self) -> bool {
        self.motion.waits.get() || self.playing.borrow().0.values().any(|play| play.known.is_some())
    }
}

/// Whether something in a box scrolls or sticks. No other element is ever in a
/// pseudo-element.
pub fn holds_movers(document: &Document, movers: &crate::scroll::Tree, (node, part): Target) -> bool {
    let mut inside = movers.movers.iter().filter_map(|mover| mover.node);
    if part.is_some() {
        return inside.any(|inner| inner == node);
    }
    inside.any(|inner| document.flat_ancestors(inner).any(|around| around == node))
}

#[cfg(test)]
mod tests {
    use crate::Page;
    use crate::timing::{Stage, take};
    use spook_graphics::Scene;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    const RULES: &str = "<!doctype html><style>
        * { margin: 0 } .far { height: 3000px }
        #t, .dot::before { width: 10px; height: 10px; background: red }
        .dot::before { content: ''; display: block }
        @keyframes pulse { 0%, 100% { transform: scale(1); opacity: 1 } 50% { transform: scale(2); opacity: 0.4 } }
        @keyframes fade { to { opacity: 0 } } @keyframes paint { to { background: blue } }
        .pulse, .dot::before { animation: pulse 2s infinite }
        </style>";

    fn draw(page: &mut Page, scene: &Scene) -> Vec<u8> {
        let mut pixels = vec![0; 60 * 60 * 4];
        page.rasterizer().draw(scene, &mut pixels, 60, 60, 1.0);
        pixels
    }

    /// Shows a page for some time, as a browser does. Returns its last scene
    /// and how often each stage of the work came in the second half.
    fn show(page: &mut Page, millis: u64) -> (Scene, [u32; 5]) {
        let start = Instant::now();
        let half = Duration::from_millis(millis / 2);
        let is_woken = Arc::new(AtomicBool::new(true));
        let waker = is_woken.clone();
        page.set_waker(Arc::new(move || waker.store(true, Ordering::Release)));
        let mut scene = page.played_scene(1.0);
        let mut is_warm = false;
        while start.elapsed() < 2 * half {
            if !is_warm && start.elapsed() > half {
                is_warm = true;
                take();
            }
            if is_woken.swap(false, Ordering::AcqRel) {
                page.poll();
            }
            if page.needs_drawing() {
                scene = page.played_scene(1.0);
            }
            std::thread::sleep(Duration::from_millis(4));
        }
        (scene, take().count)
    }

    /// Much longer than anything here takes, also on a machine that is very busy.
    const LIMIT: Duration = Duration::from_secs(60);
    /// So many looks at a page without any news are enough to call it resting. What
    /// moves has some in nearly every one, however long these take.
    const LOOKS: u32 = 120;

    /// Looks at a page again and again, as a browser does, until `is_done` after
    /// some look, which is told whether there was something new to draw. Returns
    /// whether that ever was so.
    fn look(page: &mut Page, mut is_done: impl FnMut(bool) -> bool) -> bool {
        let is_woken = Arc::new(AtomicBool::new(true));
        let waker = is_woken.clone();
        page.set_waker(Arc::new(move || waker.store(true, Ordering::Release)));
        let start = Instant::now();
        while start.elapsed() < LIMIT {
            if is_woken.swap(false, Ordering::AcqRel) {
                page.poll();
            }
            let is_new = page.needs_drawing();
            if is_new {
                page.played_scene(1.0);
            }
            if is_done(is_new) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(4));
        }
        false
    }

    /// Waits until a page has nothing new to draw anymore. Returns how often each
    /// stage of the work came since it was like that.
    fn rest(page: &mut Page, about: &str) -> [u32; 5] {
        let mut quiet = 0;
        let is_resting = look(page, |is_new| {
            quiet = if is_new { 0 } else { quiet + 1 };
            if quiet == 1 {
                take();
            }
            quiet == LOOKS
        });
        assert!(is_resting, "this never rests: {about}");
        take().count
    }

    /// Waits until some frames of a page were drawn.
    fn go_on(page: &mut Page, about: &str) {
        let mut count = 0;
        let goes_on = look(page, |is_new| {
            count += u32::from(is_new);
            count == 10
        });
        assert!(goes_on, "only {count} frames: {about}");
    }

    fn open(html: &str) -> Page {
        let mut page = Page::new(60.0, 60.0);
        page.load_html(&format!("{RULES}{html}"), None);
        page.wait();
        page
    }

    #[test]
    fn pages_sleep_while_boxes_move() {
        for (html, is_seen) in [
            ("<div id=t class=pulse></div><div class=far></div>", true),
            ("<div class=dot></div><div class=far></div>", true),
            ("<script></script><div class=dot></div><div class=far></div>", true),
            ("<div class=far></div><div class=dot></div>", false),
            ("<div class=far></div><div id=t class=pulse></div>", false),
        ] {
            let mut page = open(html);
            let (scene, count) = show(&mut page, 2000);
            let work = [Stage::Layout, Stage::Paint].map(|stage| count[stage as usize]);
            assert_eq!(work, [0; 2], "{html}");
            // Whatever else wakes the page has it look at the time.
            assert!(count[Stage::Style as usize] < 4, "{html}: {count:?}");
            assert_eq!(scene.tracks.len(), usize::from(is_seen), "{html}");
        }
    }

    /// Signs that something loads are often there all the time, but do not show.
    #[test]
    fn hidden_boxes_start_to_move_once_they_show() {
        for (hidden, shown) in [
            ("visibility: hidden", "visibility: visible"),
            ("opacity: 0", "opacity: 1"),
            ("opacity: 0", "opacity: 1; transition: opacity 1s"),
        ] {
            let html =
                format!("<script></script><div id=sign style='{hidden}'><div id=t class=pulse></div></div>");
            let mut page = open(&html);
            let count = rest(&mut page, hidden);
            assert_eq!(page.played_scene(1.0).tracks.len(), 0, "{hidden}");
            let work = [Stage::Style, Stage::Layout, Stage::Paint].map(|stage| count[stage as usize]);
            assert!(work[0] < LOOKS / 4 && work[1..] == [0; 2], "{hidden}: {work:?}");
            page.evaluate(&format!("sign.style.cssText = '{shown}'")).unwrap();
            rest(&mut page, shown);
            let scene = page.played_scene(1.0);
            assert!(!scene.tracks.is_empty(), "{shown}");
            assert!(scene.tracks.iter().any(|track| track.looks.len() > 100), "{shown}");
            page.evaluate(&format!("sign.style.cssText = '{hidden}'")).unwrap();
            rest(&mut page, hidden);
            assert_eq!(page.played_scene(1.0).tracks.len(), 0, "{hidden}");
        }
    }

    /// The same for those that are drawings, which move with the page.
    #[test]
    fn hidden_drawings_rest_until_they_show() {
        let drawing = "<svg width=20 height=20><g><rect width=9 height=9><animate attributeName=x dur=1s
            values='0;10' repeatCount=indefinite /></rect></g></svg>";
        for (hidden, shown) in [
            ("display: none", "display: block"),
            ("visibility: hidden", "visibility: visible"),
            ("opacity: 0", "opacity: 1"),
            ("margin-top: 3000px", "margin-top: 0"),
        ] {
            let mut page = open(&format!("<script></script><div id=sign style='{hidden}'>{drawing}</div>"));
            rest(&mut page, hidden);
            // Scripts still see it move, although nothing else has it go on.
            let mut at = || {
                page.poll();
                page.evaluate("document.querySelector('rect').x.animVal.value").unwrap()
            };
            let (first, start) = (at(), Instant::now());
            while at() == first {
                assert!(start.elapsed() < LIMIT, "{hidden}");
                std::thread::sleep(Duration::from_millis(20));
            }
            page.evaluate(&format!("sign.style.cssText = '{shown}'")).unwrap();
            go_on(&mut page, shown);
            page.evaluate(&format!("sign.style.cssText = '{hidden}'")).unwrap();
            rest(&mut page, hidden);
        }
    }

    /// An `id` is often only there for scripts, or left from a drawing program.
    #[test]
    fn hidden_drawings_with_names_rest_unless_somebody_uses_these() {
        let mut page = open(
            "<script></script><svg id=all style='display: none'><g id=part><rect id=box width=9 height=9><animate
                attributeName=x dur=1s values='0;10' repeatCount=indefinite /></rect></g>
                <pattern id=shade width=1 height=1><use href='#part' /></pattern></svg>
            <svg width=20 height=20><circle id=other r=5 /><use id=user href='#other' /></svg>
            <div id=clipped style='width: 20px; height: 20px; background: red'></div>",
        );
        rest(&mut page, "at first");
        for (start, end) in [
            // This changes no box.
            ("other.setAttribute('fill', 'url(#shade)')", "other.removeAttribute('fill')"),
            ("user.setAttribute('href', '#part')", "user.setAttribute('href', '#other')"),
            ("user.setAttribute('href', '#box')", "user.remove()"),
        ] {
            page.evaluate(start).unwrap();
            go_on(&mut page, start);
            // Nothing else has to be painted again for that.
            page.evaluate("clipped.style.color = 'blue'").unwrap();
            go_on(&mut page, start);
            page.evaluate(end).unwrap();
            rest(&mut page, end);
        }
        // Boxes can show them as well.
        page.evaluate("part.outerHTML = `<clipPath id=clip>${part.innerHTML}</clipPath>`").unwrap();
        page.evaluate("clipped.style.clipPath = 'url(#clip)'").unwrap();
        go_on(&mut page, "a clip");
        page.evaluate("clipped.style.clipPath = ''").unwrap();
        rest(&mut page, "without a clip");
    }

    /// Drawings that another one shows a part of go on.
    #[test]
    fn hidden_drawings_go_on_for_others() {
        let mut page = open(
            "<script></script><svg style='display: none'><g id=part><rect width=9 height=9><animate
                attributeName=x dur=1s values='0;10' repeatCount=indefinite /></rect></g></svg>
            <svg width=20 height=20><use href='#part' /></svg>",
        );
        go_on(&mut page, "a part of it shows");
    }

    #[test]
    fn pictures_with_moving_drawings_rest_far_away() {
        let picture =
            "<img id=sign src=\"data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg' width='20'
            height='20'><rect width='9' height='9'><animate attributeName='x' dur='1s' values='0;10'
            repeatCount='indefinite'/></rect></svg>\">";
        for script in ["", "<script></script>"] {
            let mut page = open(&format!("{script}<div class=far></div>{picture}"));
            rest(&mut page, script);
            page.wheel_turned(30.0, 30.0, [0.0, 5000.0], crate::Modifiers::default());
            go_on(&mut page, script);
        }
    }

    /// Such a border turns only for those who know what `--angle` is.
    #[test]
    fn what_only_jumps_wakes_the_page_for_that() {
        let mut page = open(
            "<style>@keyframes turn { to { --angle: 90deg } }
                #t { width: 20px; animation: turn 2s linear infinite;
                    background: conic-gradient(from var(--angle, 0deg), red, blue) }</style>
            <script></script><div id=t></div>",
        );
        let angle = |page: &mut Page| {
            page.catch_up();
            let script =
                "[t.getAnimations()[0].currentTime % 2000, getComputedStyle(t).getPropertyValue('--angle')]";
            let text = page.evaluate(&format!("{script}.join(' ')")).unwrap();
            let (time, angle) = text.split_once(' ').unwrap();
            (time.parse::<f64>().unwrap(), angle.trim() == "90deg")
        };
        let (_, count) = show(&mut page, 5000);
        // Twice for a round, and once a second to look ahead.
        assert!(count[Stage::Style as usize] < 12, "{count:?}");
        assert!((1..=4).contains(&count[Stage::Paint as usize]), "{count:?}");
        for _ in 0..5 {
            let (time, is_there) = angle(&mut page);
            assert_eq!(is_there, time >= 1000.0, "{time}");
            show(&mut page, 430);
        }
    }

    /// If new styles asked for a frame at once, that would make new styles again.
    #[test]
    fn new_styles_do_not_wake_what_waits_for_a_jump() {
        let wait = |more: &str| {
            let mut page = open(&format!(
                "<style>{more} @keyframes turn {{ to {{ --angle: 90deg }} }}
                    #t {{ width: 20px; animation: turn 100s linear infinite }}</style>
                <script></script><div id=t></div>"
            ));
            page.played_scene(1.0);
            let view = &page.shown.view;
            let due = view.due_after_styles().expect("something moves");
            due.duration_since(view.motion.last().0)
        };
        assert!(wait("") > Duration::from_millis(500));
        // This one really moves all the time.
        let rule = "@property --angle { syntax: '<angle>'; inherits: false; initial-value: 0deg }";
        assert!(wait(rule) < Duration::from_millis(100));
    }

    /// How often a page is woken in some time.
    fn wakes(page: &mut Page, millis: u64) -> usize {
        let is_woken = Arc::new(AtomicBool::new(true));
        let waker = is_woken.clone();
        page.set_waker(Arc::new(move || waker.store(true, Ordering::Release)));
        let (start, mut count) = (Instant::now(), 0);
        while start.elapsed() < Duration::from_millis(millis) {
            if is_woken.swap(false, Ordering::AcqRel) {
                count += 1;
                page.poll();
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        count
    }

    #[test]
    fn hidden_pages_sleep_while_something_moves() {
        for html in [
            "<div id=t style='animation: paint 2s infinite'></div>",
            "<script></script><div id=t style='animation: paint 2s infinite'></div>",
            "<script></script><div id=t class=pulse></div>",
            "<script></script><iframe srcdoc=\"<style>@keyframes a { to { color: red } } p { animation: a 1s infinite }
                </style><p>text\"></iframe>",
        ] {
            let mut page = open(html);
            show(&mut page, 200);
            page.set_hidden(true);
            wakes(&mut page, 300);
            // It is asked once in any case, and a few can be left from before.
            let count = wakes(&mut page, 600);
            assert!(count <= 5, "{count} times for {html}");
            if html.contains("paint") {
                page.set_hidden(false);
                let count = wakes(&mut page, 600);
                assert!(count > 9, "only {count} times for {html}");
            }
        }
    }

    #[test]
    fn hidden_pages_hear_of_the_end_of_what_moved() {
        let mut page = open(
            "<script>ended = 0; onanimationend = () => ended++</script>
            <div id=t style='animation: fade 1.5s'></div>",
        );
        show(&mut page, 300);
        page.set_hidden(true);
        wakes(&mut page, 2000);
        assert_eq!(page.evaluate("ended").as_deref(), Ok("1"));
        assert!(wakes(&mut page, 600) <= 5);
    }

    /// The dot next to a button of Wikipedia, which moves for as long as a page
    /// is open.
    #[test]
    fn a_pulsing_dot_costs_the_page_nothing() {
        let rules = "<style>li { position: relative; margin: 30px; width: 9px }
            li::before, li::after { content: ''; display: block; position: absolute; border-radius: 50%;
                background-color: #36c }
            li::before { width: 36px; height: 36px; top: -18px; left: -18px; opacity: 0;
                animation: dot 3s ease-out; animation-iteration-count: infinite }
            li::after { width: 12px; height: 12px; top: -6px; left: -6px }
            @keyframes dot { 0% { transform: scale(0); opacity: 0 } 25% { transform: scale(0); opacity: 0.1 }
                50% { transform: scale(0.1); opacity: 0.3 } 75% { transform: scale(0.5); opacity: 0.5 }
                100% { transform: scale(1); opacity: 0 } }</style>";
        for (holder, label) in [
            ("", ""),
            ("<style>li { position: static !important }</style>", ""),
            ("", "<p style='overflow: hidden; width: 5px; height: 5px'>text"),
            // Nor if the page wants to know when its largest content showed.
            (
                "",
                "<script>new PerformanceObserver(() => 0).observe({ type: 'largest-contentful-paint' })</script>",
            ),
        ] {
            let html = format!("{rules}{holder}<script></script><ul><li>{label}</ul><div class=far></div>");
            let mut page = open(&html);
            // Long enough for a whole round.
            let (scene, count) = show(&mut page, 7000);
            let work = [Stage::Layout, Stage::Paint].map(|stage| count[stage as usize]);
            assert_eq!(work, [0; 2], "{holder}{label}");
            assert!(count[Stage::Style as usize] < 6, "{count:?}");
            assert_eq!(scene.tracks.len(), 1);
        }
    }

    #[test]
    fn tracks_show_what_the_page_would() {
        let mut page = open("<script></script><div class=dot></div><div id=t class=pulse></div>");
        let (mut scene, _) = show(&mut page, 600);
        assert_eq!(scene.tracks.len(), 2);
        let before = draw(&mut open("<div></div>"), &open("<div></div>").scene(1.0));
        // A busy machine can stand still between the two.
        let apart: Vec<_> = (0..5)
            .map(|_| {
                std::thread::sleep(Duration::from_millis(300));
                page.catch_up();
                let now = Instant::now();
                let own = page.played_scene(1.0);
                assert!(scene.play(now).is_some());
                // The two are at most a few milliseconds apart.
                let (played, own) = (draw(&mut page, &scene), draw(&mut page, &own));
                assert!(played != before);
                played.iter().zip(&own).map(|(one, other)| one.abs_diff(*other)).max()
            })
            .collect();
        assert!(apart.iter().any(|most| *most < Some(40)), "{apart:?}");
    }

    /// Only parts are drawn again for a step, and nothing may be left behind.
    #[test]
    fn parts_drawn_again_look_like_the_whole() {
        let cases = [
            "",
            "#t { box-shadow: 6px 6px 8px black }",
            "#t { filter: blur(2px) } .around { filter: drop-shadow(5px 5px 2px blue) }",
            "#t { box-shadow: 0 0 6px black } .over { backdrop-filter: blur(4px) }",
            ".around { overflow: hidden; width: 30px; height: 30px; border-radius: 9px; opacity: 0.5 }",
        ];
        for css in cases {
            let mut page = open(&format!(
                "<style>@keyframes go {{ 50% {{ transform: translate(25px, 12px) rotate(40deg) scale(1.5); opacity: 0.5 }} }}
                body {{ background: linear-gradient(white, lime) }} .around {{ margin: 8px }}
                .over {{ position: absolute; left: 25px; top: 5px; width: 20px; height: 40px; background: #00f3 }}
                #t {{ animation: go 1s infinite }} {css}</style>
                <div class=around><div id=t></div></div><div class=over></div>"
            ));
            let (mut scene, _) = show(&mut page, 400);
            assert_eq!(scene.tracks.len(), 1, "{css}");
            let start = scene.tracks[0].start;
            scene.play(start);
            let (mut rasterizer, mut pixels) = (page.rasterizer(), draw(&mut page, &scene));
            for step in 1..24 {
                let old = scene.clone();
                scene.play(start + Duration::from_millis(step * 47));
                assert!(rasterizer.redraw(&old, &scene, &mut pixels, 60, 60, 1.0));
                let whole = draw(&mut page, &scene);
                // At edges, one of the 16 samples of a pixel can be on the other
                // side in a smaller picture.
                let apart = pixels.iter().zip(&whole).map(|(one, other)| one.abs_diff(*other));
                let wrong: Vec<u8> = apart.filter(|apart| *apart > 1).collect();
                assert!(
                    wrong.len() <= 16 && wrong.iter().all(|apart| *apart <= 16),
                    "step {step} of {css}: {wrong:?}"
                );
            }
        }
    }

    /// What a group looks like is kept, but not if something in it moves.
    #[test]
    fn kept_pictures_do_not_hold_what_moves() {
        let mut page = open(
            "<style>@keyframes go { 50% { transform: translate(25px, 12px) } }
            .around { margin: 8px; filter: drop-shadow(5px 5px 2px blue) } #t { animation: go 1s infinite }</style>
            <div class=around><div id=t></div></div>",
        );
        let (mut scene, _) = show(&mut page, 400);
        assert_eq!(scene.tracks.len(), 1);
        let (start, mut keeping) = (scene.tracks[0].start, page.rasterizer().for_frames());
        for step in 0..12 {
            scene.play(start + Duration::from_millis(step * 47));
            let mut pixels = vec![0; 60 * 60 * 4];
            assert!(keeping.draw(&scene, &mut pixels, 60, 60, 1.0));
            let once = draw(&mut page, &scene);
            let most = pixels.iter().zip(&once).map(|(one, other)| one.abs_diff(*other)).max();
            assert!(most <= Some(16), "step {step}: {most:?}");
        }
    }

    #[test]
    fn scripts_see_the_time_of_what_shows() {
        let mut page = open("<script></script><div id=t class=pulse></div>");
        show(&mut page, 400);
        let at = |page: &mut Page| -> f64 {
            page.evaluate("t.getAnimations()[0].currentTime").unwrap().parse().unwrap()
        };
        let before = at(&mut page);
        std::thread::sleep(Duration::from_millis(200));
        page.catch_up();
        assert!(at(&mut page) >= before + 190.0);
    }

    #[test]
    fn pages_wake_for_the_end_and_for_listeners() {
        let mut page = open(
            "<script>heard = []</script><div id=t></div><script>
            for (const kind of ['animationiteration', 'animationend'])
                addEventListener(kind, () => heard.push(kind))
            t.style.animation = 'fade 0.3s 3 forwards'</script>",
        );
        show(&mut page, 1200);
        assert_eq!(
            page.evaluate("heard + ' ' + getComputedStyle(t).opacity").unwrap(),
            "animationiteration,animationiteration,animationend 0"
        );
    }

    #[test]
    fn other_changes_keep_the_page_awake() {
        let mut page = open("<div id=t style='animation: fade 2s infinite, paint 2s infinite'></div>");
        // A busy machine may not get to it at first.
        let is_painted = (0..5).any(|_| {
            let (scene, count) = show(&mut page, 600);
            assert!(scene.tracks.is_empty());
            count[Stage::Paint as usize] > 3
        });
        assert!(is_painted);
    }

    #[test]
    fn what_scrolls_into_view_moves() {
        let mut page = open("<div class=far></div><div id=t class=pulse></div>");
        assert!(show(&mut page, 400).0.tracks.is_empty());
        page.evaluate("scrollTo(0, 3000)").unwrap();
        let (scene, count) = show(&mut page, 1000);
        assert_eq!((scene.tracks.len(), count[Stage::Paint as usize]), (1, 0));
    }

    /// Only scrolling moves what follows it, so that nothing else has to look.
    #[test]
    fn what_follows_scrolling_lets_the_page_sleep() {
        const RULE: &str =
            "<style>#t { position: fixed; animation: paint linear; animation-timeline: scroll(root) }
            </style><div id=t></div><div class=far></div>";
        for before in ["", "<script></script>"] {
            let mut page = open(&format!("{before}{RULE}"));
            let (scene, count) = show(&mut page, 800);
            let work = [Stage::Layout, Stage::Paint].map(|stage| count[stage as usize]);
            assert_eq!(work, [0; 2], "{before}");
            assert!(page.next_step().is_none(), "{before}");
            let first = draw(&mut page, &scene)[..4].to_vec();
            assert!(page.scroll_to(3000.0));
            let (scene, _) = show(&mut page, 400);
            assert_ne!(draw(&mut page, &scene)[..4], first[..], "{before}");
            assert!(page.next_step().is_none(), "{before}");
        }
    }

    #[test]
    fn timelines_that_go_nowhere_let_the_page_sleep() {
        for html in [
            // There is nothing to scroll, and nothing with that name.
            "<style>#t { animation: paint linear; animation-timeline: scroll() }</style><div id=t></div>",
            "<style>#t { animation: paint linear; animation-timeline: --none }</style><div id=t></div>",
            "<script></script><style>#t { animation: paint linear; animation-timeline: view() }</style><div id=t></div>",
            // Nothing follows this.
            "<div class=far></div><script>line = new ScrollTimeline()</script>",
        ] {
            let mut page = open(html);
            let (_, count) = show(&mut page, 800);
            let work = [Stage::Layout, Stage::Paint].map(|stage| count[stage as usize]);
            assert_eq!(work, [0; 2], "{html}");
            assert!(page.next_step().is_none(), "{html}");
        }
    }

    /// Lets some frames pass, and then looks for what nobody needs.
    fn tidy(page: &mut Page) {
        let wait = "ready = false; requestAnimationFrame(() => requestAnimationFrame(() => ready = true)); 0";
        page.evaluate(wait).unwrap();
        let is_ready = &mut |page: &mut Page| page.evaluate("ready").unwrap() == "true";
        page.run_until(Duration::from_secs(5), is_ready);
        (0..3).for_each(|_| page.collect_garbage());
    }

    #[test]
    fn removed_boxes_take_their_animations_along() {
        let mut page = open(
            "<script>
            function make() {
                const box = document.createElement('div'), inner = document.createElement('div');
                box.style.cssText = 'overflow: scroll; height: 20px';
                inner.style.height = '90px';
                box.append(inner);
                document.body.append(box);
                const own = inner.animate({ opacity: [0, 1] }, { timeline: new ScrollTimeline({ source: box }) });
                return [box, own].map(one => new WeakRef(one));
            }
            onload = () => { lost = make(); kept = make(); held = kept[0].deref() }
            const left = all => all.map(one => !!one.deref()).join();
            </script>",
        );
        tidy(&mut page);
        assert_eq!(page.evaluate("left([...lost, ...kept])").unwrap(), "true,true,true,true");
        page.evaluate("document.body.replaceChildren(); 0").unwrap();
        tidy(&mut page);
        tidy(&mut page);
        // Whoever has the other box can put it back.
        assert_eq!(page.evaluate("left([...lost, ...kept])").unwrap(), "false,false,true,true");
    }
}
