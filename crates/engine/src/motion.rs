//! Animations and transitions of a document, and when they go on.

use spook_animation::{Animation, Animations, Event, Watch};
use spook_css::{Changes, ComputedStyle, Display, StyleInput, Styles};
use spook_dom::NodeId;
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;
use std::time::{Duration, Instant};

pub const FRAME: Duration = Duration::from_millis(16);

#[cfg(test)]
thread_local! {
    /// How often something was looked at because what it is in shows or hides.
    static LOOKED: Cell<usize> = const { Cell::new(0) };
}

pub struct Motion {
    pub animations: RefCell<Animations>,
    /// When the last frame was, and its time in milliseconds.
    last: Cell<(Instant, f64)>,
    /// Whether what is worked out ahead goes on without the page, and scripts
    /// hear of iterations then.
    pub is_played: Cell<Option<bool>>,
    /// Whether something waits for its next jump, so that time may have gone on
    /// since the last frame.
    pub waits: Cell<bool>,
}

impl Default for Motion {
    fn default() -> Self {
        let last = Cell::new((Instant::now(), 0.0));
        Self { animations: RefCell::default(), last, is_played: Cell::default(), waits: Cell::default() }
    }
}

impl Motion {
    pub fn version(&self) -> u64 {
        self.animations.borrow().version()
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
        self.waits.set(false);
        let next = self.animations.borrow().next_change(has_listeners, watch)?;
        let (last, time) = self.last.get();
        // Nothing waits for years, and scripts may have led to no number at all.
        let wait = (next - time) / 1000.0;
        let wait = Duration::from_secs_f64(if wait.is_nan() { 0.0 } else { wait.clamp(0.0, 1e6) });
        Some(last + wait.max(FRAME))
    }

    /// Brings styles up to date, along with what moves because of that. With
    /// `is_first`, the styles before were without sheets that the page waits for,
    /// and nobody has seen them, so nothing changes from those.
    pub fn update(&self, styles: &mut Styles, input: &StyleInput, is_first: bool) -> Changes {
        let mut changes = styles.update(input);
        let mut animations = self.animations.borrow_mut();
        if !animations.is_empty() {
            animations.forget_all(&changes.gone);
        }
        let document = input.document;
        let moving = std::mem::take(&mut changes.moving);
        // Those in something that appeared or disappeared start or end as well.
        let is_none = |style: &ComputedStyle| style.display == Display::None;
        let is_turned = |(node, before): &(NodeId, Option<Rc<ComputedStyle>>)| {
            let now = styles.map().get(node).filter(|_| before.is_some());
            let look = |style: &ComputedStyle| (is_none(style), style.is_folded());
            now.is_some_and(|now| before.as_ref().is_some_and(|before| look(before) != look(now)))
        };
        let mut inside = Vec::new();
        // All of a page may show at once.
        let mut seen: HashSet<NodeId> = HashSet::new();
        let own: HashSet<NodeId> = moving.iter().map(|moving| moving.node).collect();
        for (top, before) in changes.styles.iter().filter(|change| is_turned(change)) {
            let now = styles.map().get(top);
            // The summary shows whether a `<details>` is open or not, and so does
            // the button of a `<select>`.
            let is_same = now.zip(before.as_ref()).is_some_and(|(now, old)| is_none(now) == is_none(old));
            let turns = |child: &NodeId| !is_same || !document.is_first_part(*child);
            let mut open: Vec<NodeId> = document.flat_children(*top).filter(turns).collect();
            while let Some(node) = open.pop() {
                if !seen.insert(node) {
                    continue;
                }
                #[cfg(test)]
                LOOKED.set(LOOKED.get() + 1);
                open.extend(document.flat_children(node));
                let Some(style) = styles.map().get(&node) else { continue };
                if style.moves() && !own.contains(&node) {
                    inside.push(node);
                }
            }
        }
        let is_hidden = |node: NodeId| {
            let mut inner = node;
            std::iter::successors(document.flat_parent(node), |up| document.flat_parent(*up)).any(|node| {
                let inner = std::mem::replace(&mut inner, node);
                let hides = |style: &Rc<ComputedStyle>| is_none(style) || style.folds_away(document, inner);
                styles.map().get(&node).is_some_and(hides)
            })
        };
        let mut restyle = |node, before: Option<&Rc<ComputedStyle>>, after: &Rc<ComputedStyle>| {
            let find = |name: &str| input.engine.keyframes(document, node, name, input.viewport);
            let is_hidden = is_hidden(node);
            // What was not there before can still change from something.
            let is_new = before.is_none_or(|before| is_none(before)) && !is_none(after) && !is_hidden;
            let start = if is_new { styles.starting(input, node) } else { None };
            animations.restyle(node, start.as_ref().or(before), Some(after), is_hidden, &find);
        };
        for moving in moving {
            restyle(moving.node, moving.before.as_ref().filter(|_| !is_first), &moving.after);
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

#[cfg(test)]
mod tests {
    use crate::Page;

    /// The opacity of `#t` right after a script ran.
    fn opacity(page: &mut Page, script: &str) -> f32 {
        page.evaluate(&format!("{script}; getComputedStyle(t).opacity")).unwrap().parse().unwrap()
    }

    #[test]
    fn the_last_target_that_covers_a_property_counts() {
        let mut page = Page::new(100.0, 100.0);
        page.load_html(
            "<!doctype html><p id=t style='margin: 0; opacity: 0; --own: 1'>t<script></script>",
            None,
        );
        page.wait();
        let mut moves = |transition: &str| {
            let script = format!(
                "t.style.cssText = 'transition: none; margin: 0; opacity: 0; color: red; --own: 1'; t.offsetWidth;
                 t.style.transition = '{transition}'; t.offsetWidth;
                 t.style.margin = '10px'; t.style.opacity = 1; t.style.color = 'blue'; t.style.setProperty('--own', 2);
                 t.offsetWidth; t.getAnimations().map(a => a.transitionProperty + a.effect.getTiming().duration).sort().join()"
            );
            page.evaluate(&script).unwrap()
        };
        assert_eq!(moves("opacity 50s"), "opacity50000");
        assert_eq!(moves("OPACITY 50s, unknown 9s"), "opacity50000");
        assert_eq!(
            moves("margin 50s, margin-left 60s, margin-top 0s"),
            "margin-bottom50000,margin-left60000,margin-right50000"
        );
        assert_eq!(moves("all 50s, margin 0s, color 70s"), "color70000,opacity50000");
        assert_eq!(moves("color 70s, all 50s, margin 0s"), "color50000,opacity50000");
        assert_eq!(moves("--own 50s allow-discrete"), "--own50000");
        assert_eq!(moves("unknown 9s"), "");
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

    #[test]
    fn what_shows_with_all_around_it_is_looked_at_once() {
        let mut page = Page::new(100.0, 100.0);
        let html = format!(
            "<!doctype html><style>div {{ transition: opacity 100s }} .off div {{ display: none }}
            </style><body>{}<script></script>",
            "<div>".repeat(40)
        );
        page.load_html(&html, None);
        page.wait();
        let script = |name| format!("document.body.className = '{name}'; document.body.offsetWidth");
        page.evaluate(&script("off")).unwrap();
        super::LOOKED.set(0);
        page.evaluate(&script("")).unwrap();
        let looked = super::LOOKED.get();
        assert!((39..=100).contains(&looked), "{looked}");
    }

    /// What a script has put into `log` until that has a last `done`.
    fn log(script: &str) -> String {
        let mut page = Page::new(100.0, 100.0);
        page.load_html("<!doctype html><body><p id=t></p><script></script>", None);
        page.wait();
        page.evaluate(&format!("window.log = []; {script}; 0")).unwrap();
        let limit = std::time::Duration::from_secs(5);
        page.run_until(limit, &mut |page| page.evaluate("log.at(-1) === 'done'").unwrap() == "true");
        page.evaluate("log.join()").unwrap()
    }

    #[test]
    fn what_a_frame_animates_starts_with_it() {
        let script = "requestAnimationFrame(() => {
            const now = document.timeline.currentTime;
            const made = t.animate({ opacity: [0, 1] }, 1e5);
            log.push(made.pending, made.startTime);
            requestAnimationFrame(() => log.push(made.startTime === now, made.currentTime > 0));
            made.ready.then(() => requestAnimationFrame(() => log.push('done')));
        })";
        assert_eq!(log(script), "true,,true,true,done");
    }

    #[test]
    fn beyond_several_keyframes_at_an_end_only_the_outermost_counts() {
        let mut page = Page::new(100.0, 100.0);
        page.load_html("<!doctype html><p id=t></p><script></script>", None);
        page.wait();
        let script = "const frames = [[0, 0.3], [0, 0.4], [0, 0.5], [1, 0.6], [1, 0.7], [1, 0.8]]
                .map(([offset, opacity]) => ({ offset, opacity }));
            const all = t.animate(frames, { duration: 1000, fill: 'both', easing: 'cubic-bezier(0.5, -0.5, 0.5, 1.5)' });
            all.pause();
            [0, 150, 850, 1000].map(time => {
                all.currentTime = time;
                return +(+getComputedStyle(t).opacity).toFixed(3);
            }).join()";
        assert_eq!(page.evaluate(script).unwrap(), "0.5,0.3,0.8,0.8");
        // One at each end goes on in the same direction.
        let script = "const one = t.animate({ opacity: [0.4, 0.6] },
                { duration: 1000, easing: 'cubic-bezier(0.5, -0.5, 0.5, 1.5)' });
            one.pause();
            [150, 850].map(time => {
                one.currentTime = time;
                const now = +getComputedStyle(t).opacity;
                return now < 0.4 || now > 0.6;
            }).join()";
        assert_eq!(page.evaluate(script).unwrap(), "true,true");
    }

    #[test]
    fn animations_that_are_over_are_not_back_once_they_may_play() {
        let script = "document.head.append(Object.assign(document.createElement('style'),
                { textContent: '@keyframes k { from { opacity: 0.2 } to { opacity: 0.4 } }' }));
            t.onanimationend = () => {
                for (const state of ['paused', 'running']) {
                    t.style.animationPlayState = state;
                    log.push(t.getAnimations().length);
                }
                log.push(getComputedStyle(t).opacity, 'done');
            };
            t.style.animation = 'k 1ms';
            log.push(t.getAnimations().length, t.getAnimations()[0].pending)";
        assert_eq!(log(script), "1,true,0,0,1,done");
    }

    #[test]
    fn events_have_the_time_of_the_timeline() {
        let script =
            "const [a, b] = [1, 2].map(() => t.animate({ opacity: 1 }, { duration: 1, fill: 'forwards' }));
            let end;
            b.onfinish = event => end = event.timelineTime;
            a.onremove = event => log.push(event.currentTime, event.timelineTime === end, 'done')";
        assert_eq!(log(script), "1,true,done");
    }

    #[test]
    fn only_what_changes_has_transitions() {
        let mut page = Page::new(100.0, 100.0);
        page.load_html("<!doctype html><p id=t></p><script></script>", None);
        page.wait();
        let script = "const names = () => t.getAnimations().map(one => one.transitionProperty).join();
            t.style.transition = 'all 100s allow-discrete';
            t.offsetWidth;
            t.style.cssFloat = 'left';
            const first = names();
            t.style.transition = 'none';
            t.offsetWidth;
            t.style.transition = 'all 100s';
            t.offsetWidth;
            t.style.cssFloat = 'none';
            first + '|' + names()";
        assert_eq!(page.evaluate(script).unwrap(), "float|");
    }

    #[test]
    fn elements_that_were_put_elsewhere_start_anew() {
        let mut page = Page::new(100.0, 100.0);
        let html = "<!doctype html><style>
            @keyframes k { from { opacity: 0.2 } to { opacity: 0.2 } }
            #t { transition: opacity 100s -50s linear; opacity: 0.4 }
            #a { animation: k 100s paused }
            </style><div id=x><p id=t></p><p id=a></p></div><div id=y></div><script></script>";
        page.load_html(html, None);
        page.wait();
        let near = |a: f32, b: f32| (a - b).abs() < 0.05;
        opacity(&mut page, "window.first = a.getAnimations()[0]; t.offsetWidth");
        let half = opacity(&mut page, "t.style.opacity = 0.8");
        assert!(near(half, 0.6), "{half}");
        // This is no removal.
        let kept = opacity(&mut page, "y.moveBefore(t, null); y.moveBefore(a, null)");
        assert!(near(kept, 0.6), "{kept}");
        assert_eq!(page.evaluate("a.getAnimations()[0] === first").unwrap(), "true");
        let moved = opacity(&mut page, "x.append(t, a)");
        assert!(near(moved, 0.8), "{moved}");
        let states = "[t.getAnimations().length, a.getAnimations().length, first.playState,
            a.getAnimations()[0] === first, getComputedStyle(a).opacity].join()";
        assert_eq!(page.evaluate(states).unwrap(), "0,1,idle,false,0.2");
    }
}
