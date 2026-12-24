//! Animations that play: <https://drafts.csswg.org/web-animations/#animations>

use crate::scroll::{ScrollState, ScrollTimeline};
use crate::timing::{Moment, Phase, Timing};
use spook_css::easing::Easing;
use spook_css::motion::{Composite, Fill};
use spook_css::{ComputedStyle, Effect, Keyframe, Longhand, PseudoElement};
use spook_dom::NodeId;
use std::cell::RefCell;
use std::rc::Rc;

/// An element, or one of its pseudo-elements.
pub type Target = (NodeId, Option<PseudoElement>);

/// What an animation does to its target.
#[derive(Clone, Debug)]
pub enum Content {
    /// Nothing at all.
    None,
    Keyframes {
        frames: Rc<[Keyframe]>,
        /// For those that say nothing about it.
        easing: Easing,
        composite: Composite,
        /// Whether each iteration goes on where the last one ended.
        accumulates: bool,
    },
    Transition {
        property: Longhand,
        from: Rc<ComputedStyle>,
        to: Rc<ComputedStyle>,
    },
}

/// Where an animation comes from.
#[derive(Clone, Debug)]
pub enum Source {
    Script,
    /// `animation-name`, by its name.
    Style(Rc<str>),
    Transition(Reversing),
}

/// What a transition needs to know to be turned around:
/// <https://drafts.csswg.org/css-transitions/#reversing>
#[derive(Clone, Debug)]
pub struct Reversing {
    pub property: Longhand,
    pub from: Rc<ComputedStyle>,
    pub to: Rc<ComputedStyle>,
    pub timing: Timing,
    pub start: Rc<ComputedStyle>,
    pub factor: f64,
}

/// What scripts changed about an animation from a style.
#[derive(Clone, Copy, Debug, Default)]
pub struct Set {
    pub playing: bool,
    pub timeline: bool,
    pub duration: bool,
    pub delay: bool,
    pub iterations: bool,
    pub direction: bool,
    pub fill: bool,
    pub frames: bool,
    pub composite: bool,
}

impl Set {
    /// It has an effect that its style knows nothing about.
    pub fn take_effect(&mut self) {
        let Self { playing, timeline, .. } = *self;
        *self = Self {
            playing,
            timeline,
            duration: true,
            delay: true,
            iterations: true,
            direction: true,
            fill: true,
            frames: true,
            composite: true,
        };
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pending {
    Play,
    Pause,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlayState {
    Idle,
    Running,
    Paused,
    Finished,
}

/// Something about an animation that scripts can wait for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum News {
    Ready,
    /// It is about to play or pause, which is something else to wait for.
    Waits,
    /// It may start over, so that whoever waits for its end has to wait again.
    Restarted,
    /// Whether to tell at once, or only if this is still so soon after.
    Finished {
        at_once: bool,
    },
    Canceled {
        /// Whether it was about to play or pause.
        was_pending: bool,
    },
    Removed,
}

/// What went wrong.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// It has no end to go to.
    Endless,
    /// Times cannot be taken away from what has one.
    Unresolved,
    /// Its timeline has no time.
    Inactive,
    Standing,
}

pub type Handle = Rc<RefCell<Animation>>;

#[derive(Clone, Debug)]
pub struct Animation {
    pub id: u64,
    pub target: Option<Target>,
    /// Whose style it is from, if it is from one. Events go there.
    pub owner: Option<Target>,
    pub timing: Timing,
    pub content: Content,
    pub source: Source,
    /// Its place among the names of the style.
    pub index: usize,
    /// Whether it belongs to a timeline.
    pub(crate) has_timeline: bool,
    /// What drives it when it is driven by scrolling.
    pub(crate) scroll: Option<ScrollTimeline>,
    /// The progress of that timeline, from 0 to 100, if it is active.
    scroll_time: Option<f64>,
    /// The attachment range on that timeline, from 0 to 100.
    scroll_range: [f64; 2],
    /// Whether scripts paused it.
    scroll_paused: bool,
    /// When that starts.
    origin: f64,
    start: Option<f64>,
    hold: Option<f64>,
    rate: f64,
    pending_rate: Option<f64>,
    pending: Option<Pending>,
    /// Whether a pending start keeps the start time that it has.
    previous: Option<f64>,
    is_done: bool,
    is_removed: bool,
    pub persists: bool,
    /// What its style leaves alone from now on.
    pub set_by_script: Set,
    /// Whether it still belongs to its style.
    pub is_owned: bool,
    /// Whether its style wanted it to be paused.
    pub(crate) was_paused: bool,
    /// Whether its style wanted it to have a timeline.
    pub(crate) had_timeline: bool,
    /// The time that it had when it was canceled.
    pub(crate) canceled_at: Option<f64>,
    /// How long it had played when events were looked for.
    pub(crate) played: f64,
    /// The progress and iteration that its last effect was for.
    shown: (Option<f64>, Option<f64>),
    /// The phase and iteration that events told about last.
    pub(crate) told: (Phase, f64),
    pub(crate) news: Vec<News>,
}

impl Animation {
    pub fn new(id: u64, target: Option<Target>, timing: Timing, content: Content, source: Source) -> Self {
        let is_styled = !matches!(source, Source::Script);
        Self {
            id,
            target,
            owner: target.filter(|_| is_styled),
            timing,
            content,
            source,
            index: 0,
            has_timeline: true,
            scroll: None,
            scroll_time: None,
            scroll_range: [0.0, 100.0],
            scroll_paused: false,
            origin: 0.0,
            start: None,
            hold: None,
            rate: 1.0,
            pending_rate: None,
            pending: None,
            previous: None,
            is_done: false,
            is_removed: false,
            persists: false,
            set_by_script: Set::default(),
            is_owned: is_styled,
            was_paused: false,
            had_timeline: true,
            canceled_at: None,
            played: 0.0,
            shown: (None, None),
            told: (Phase::Idle, 0.0),
            news: Vec::new(),
        }
    }

    pub(crate) fn into_handle(self) -> Handle {
        Rc::new(RefCell::new(self))
    }

    /// Sorts the animations of an element, the weakest first:
    /// <https://drafts.csswg.org/web-animations/#animation-class>
    pub fn order(&self) -> (u8, usize, u64) {
        match self.source {
            Source::Transition(_) if self.is_owned => (0, 0, self.id),
            Source::Style(_) if self.is_owned => (1, self.index, self.id),
            _ => (2, 0, self.id),
        }
    }

    pub fn has_timeline(&self) -> bool {
        self.has_timeline
    }

    /// Whether it takes its time from scrolling.
    pub fn is_scroll(&self) -> bool {
        self.scroll.is_some()
    }

    /// Gives it a scroll timeline, or another one, or none.
    pub fn set_scroll(&mut self, scroll: Option<ScrollTimeline>) {
        if self.scroll == scroll {
            return;
        }
        self.scroll = scroll;
        self.scroll_time = None;
        self.scroll_range = [0.0, 100.0];
        self.scroll_paused = false;
        self.start = None;
        self.hold = None;
        self.pending = None;
        self.is_done = false;
    }

    /// Tells it where the layout says its scroll timeline is. Returns whether
    /// what it does is different now.
    pub(crate) fn set_scroll_state(&mut self, state: ScrollState) -> bool {
        if self.scroll.is_none() {
            return false;
        }
        self.scroll_time = state.progress;
        self.scroll_range = state.range;
        if !self.scroll_paused {
            self.hold = None;
        }
        self.has_moved(0.0)
    }

    /// How its ranges map onto its time.
    fn scroll_timing(&self) -> Timing {
        let [start, end] = self.scroll_range;
        Timing {
            delay: start,
            duration: (end - start).max(0.0),
            fill: self.timing.fill,
            iteration_start: self.timing.iteration_start,
            iterations: self.timing.iterations,
            direction: self.timing.direction,
            easing: self.timing.easing.clone(),
            end_delay: 0.0,
        }
    }

    pub fn is_removed(&self) -> bool {
        self.is_removed
    }

    pub(crate) fn remove(&mut self) {
        self.is_removed = true;
        self.news.push(News::Removed);
    }

    /// Keeps it although others hide it.
    pub fn persist(&mut self) {
        self.persists = true;
        self.is_removed = false;
    }

    pub fn is_finished(&self) -> bool {
        self.is_done
    }

    pub(crate) fn is_replaceable(&self, now: f64) -> bool {
        self.is_done
            && !self.is_removed
            && !self.is_owned
            && self.has_timeline
            && self.is_in_effect(now)
            && self.target.is_some()
    }

    /// The name of the property that a transition is for.
    pub fn transitioned(&self) -> Option<String> {
        match &self.source {
            Source::Transition(Reversing { property, .. }) => property.name().map(str::to_owned),
            _ => None,
        }
    }

    /// The properties that it changes.
    pub fn properties(&self) -> Vec<Longhand> {
        match &self.content {
            Content::None => Vec::new(),
            Content::Transition { property, .. } => vec![*property],
            Content::Keyframes { frames, .. } => {
                let mut all: Vec<Longhand> = Vec::new();
                for declaration in frames.iter().flat_map(|frame| &*frame.declarations) {
                    if !all.contains(&declaration.property) {
                        all.push(declaration.property);
                    }
                }
                all
            }
        }
    }

    /// How many times as large as its box this can make something that stays
    /// around its place. `None` if it can take it anywhere.
    pub fn largest(&self) -> Option<f32> {
        match &self.content {
            Content::None => Some(1.0),
            Content::Transition { property, from, to } => {
                let ends = [from, to].map(|style| style.largest(*property));
                Some(ends[0]?.max(ends[1]?))
            }
            Content::Keyframes { frames, .. } => {
                let mut all = frames.iter().flat_map(|frame| &*frame.declarations);
                all.try_fold(1.0f32, |most, declaration| Some(most.max(declaration.largest()?)))
            }
        }
    }

    /// What it sets, in order.
    pub fn declarations(&self) -> Vec<spook_css::Declaration> {
        match &self.content {
            Content::Keyframes { frames, .. } => {
                frames.iter().flat_map(|frame| frame.declarations.iter().cloned()).collect()
            }
            _ => Vec::new(),
        }
    }

    /// Whether its effect is another one than when this was asked last.
    pub(crate) fn has_moved(&mut self, now: f64) -> bool {
        let moment = self.moment(now);
        let shown = (moment.progress, moment.iteration);
        std::mem::replace(&mut self.shown, shown) != shown
    }

    /// Whether events tell of something that is no longer so.
    pub(crate) fn owes_events(&self, now: f64) -> bool {
        !matches!(self.source, Source::Script) && self.told.0 != self.moment(now).phase
    }

    /// When it is at some time of its own.
    pub fn time_of(&self, own: f64) -> Option<f64> {
        if self.scroll.is_some() {
            return None;
        }
        let start = self.start?;
        Some(self.origin + if self.rate == 0.0 { start } else { start + own / self.rate })
    }

    /// Whether time changes anything about it.
    pub(crate) fn goes(&self) -> bool {
        self.scroll.is_none()
            && self.has_timeline
            && self.start.is_some()
            && self.hold.is_none()
            && self.rate != 0.0
    }

    /// Whether another one has the same times.
    pub(crate) fn goes_like(&self, other: &Self) -> bool {
        let times =
            |one: &Self| (one.has_timeline, one.scroll.is_none(), one.origin, one.start, one.hold, one.rate);
        let is_pending = self.is_pending() || other.is_pending();
        !is_pending && times(self) == times(other) && self.timing == other.timing
    }

    /// When one that is on its way ends, or starts over if that matters.
    pub(crate) fn next_event(&self, now: f64, has_listeners: bool) -> f64 {
        let [first, last] = self.timing.bounds();
        let end = self.time_of(if self.rate < 0.0 { first } else { last });
        let end = end.filter(|end| *end > now).unwrap_or(f64::INFINITY);
        if !has_listeners || !matches!(self.source, Source::Style(_)) || self.timing.duration <= 0.0 {
            return end;
        }
        let Some(current) = self.current_time(now) else { return end };
        let rounds = (current - self.timing.delay) / self.timing.duration + self.timing.iteration_start;
        let next = if self.rate < 0.0 { rounds.ceil() - 1.0 } else { rounds.floor() + 1.0 };
        let own = self.timing.delay + (next - self.timing.iteration_start) * self.timing.duration;
        // Rounding must not lead to a time that is over already.
        end.min(self.time_of(own).unwrap_or(f64::INFINITY).max(now + 1.0))
    }

    fn time(&self, now: f64) -> Option<f64> {
        self.has_timeline.then_some(now - self.origin)
    }

    pub fn end(&self) -> f64 {
        if matches!(self.content, Content::None) { 0.0 } else { self.timing.end() }
    }

    pub fn start_time(&self) -> Option<f64> {
        self.start
    }

    pub fn rate(&self) -> f64 {
        self.rate
    }

    /// The rate that it will have soon.
    pub fn effective_rate(&self) -> f64 {
        self.pending_rate.unwrap_or(self.rate)
    }

    pub fn is_pending(&self) -> bool {
        self.pending.is_some()
    }

    pub fn current_time(&self, now: f64) -> Option<f64> {
        if self.scroll.is_some() {
            return self.hold.or(self.scroll_time);
        }
        self.hold.or_else(|| Some((self.time(now)? - self.start?) * self.rate + 0.0))
    }

    pub fn play_state(&self, now: f64) -> PlayState {
        if self.scroll.is_some() {
            if self.scroll_paused {
                return PlayState::Paused;
            }
            return if self.scroll_time.is_some() { PlayState::Running } else { PlayState::Idle };
        }
        let Some(current) = self.current_time(now) else {
            return if self.start.is_none() && self.pending.is_none() {
                PlayState::Idle
            } else if self.pending == Some(Pending::Pause) {
                PlayState::Paused
            } else {
                PlayState::Running
            };
        };
        let rate = self.effective_rate();
        if self.pending == Some(Pending::Pause) || self.start.is_none() && self.pending.is_none() {
            PlayState::Paused
        } else if rate > 0.0 && current >= self.end() || rate < 0.0 && current <= 0.0 {
            PlayState::Finished
        } else {
            PlayState::Running
        }
    }

    pub fn moment(&self, now: f64) -> Moment {
        if self.scroll.is_some() {
            return self.scroll_timing().at(self.current_time(now), self.rate < 0.0);
        }
        self.timing.at(self.current_time(now), self.rate < 0.0)
    }

    /// Whether this can still do something, now or by itself later.
    pub fn is_relevant(&self, now: f64) -> bool {
        if self.scroll.is_some() {
            return !self.is_removed && !matches!(self.content, Content::None) && self.target.is_some();
        }
        if self.is_removed || matches!(self.content, Content::None) || self.target.is_none() {
            return self.pending.is_some() || self.play_state(now) == PlayState::Running;
        }
        self.pending.is_some() || self.is_current(now) || self.is_in_effect(now)
    }

    /// Whether it goes on by itself, even if only to its end.
    pub fn is_alive(&self, now: f64) -> bool {
        if self.scroll.is_some() {
            return self.is_relevant(now);
        }
        self.is_relevant(now)
            || !self.is_removed && self.has_timeline && self.play_state(now) == PlayState::Running
    }

    pub fn is_in_effect(&self, now: f64) -> bool {
        self.moment(now).progress.is_some()
    }

    /// Whether it is on its way or will be:
    /// <https://drafts.csswg.org/web-animations/#current>
    pub fn is_current(&self, now: f64) -> bool {
        match self.moment(now).phase {
            Phase::Active => true,
            Phase::Before => self.effective_rate() > 0.0 || self.is_pending() || self.rate > 0.0,
            Phase::After => self.rate < 0.0,
            Phase::Idle => false,
        }
    }

    /// What this does to its target now.
    pub fn effect(&self, now: f64) -> Option<Effect> {
        if self.is_removed { None } else { self.effect_at(self.moment(now)) }
    }

    /// What is kept of it: as if it filled both ways, and even if others hide
    /// it for good.
    pub(crate) fn effect_to_commit(&self, now: f64) -> Option<Effect> {
        let timing = Timing { fill: Fill::Both, ..self.timing.clone() };
        let timing =
            if self.scroll.is_some() { Timing { fill: Fill::Both, ..self.scroll_timing() } } else { timing };
        self.effect_at(timing.at(self.current_time(now), self.rate < 0.0))
    }

    fn effect_at(&self, moment: Moment) -> Option<Effect> {
        let at = moment.progress?;
        Some(match &self.content {
            Content::None => return None,
            Content::Keyframes { frames, easing, composite, accumulates } => Effect::Keyframes {
                frames: frames.clone(),
                easing: easing.clone(),
                composite: *composite,
                at,
                iterations: match accumulates {
                    true => moment.iteration.unwrap_or(0.0).clamp(0.0, 1e6) as u32,
                    false => 0,
                },
                is_before: moment.is_before,
            },
            Content::Transition { property, from, to } => {
                Effect::Transition { property: *property, from: from.clone(), to: to.clone(), at }
            }
        })
    }

    // <https://drafts.csswg.org/web-animations/#setting-the-current-time-of-an-animation>

    fn silently_seek(&mut self, to: f64, now: f64) {
        let time = self.time(now);
        if self.hold.is_some() || self.start.is_none() || time.is_none() || self.rate == 0.0 {
            self.hold = Some(to);
        } else {
            self.start = time.map(|time| time - to / self.rate);
        }
        if self.time(now).is_none() {
            self.start = None;
        }
        self.previous = None;
    }

    pub fn set_current_time(&mut self, to: Option<f64>, now: f64) -> Result<(), Fault> {
        let Some(to) = to else {
            return if self.current_time(now).is_some() { Err(Fault::Unresolved) } else { Ok(()) };
        };
        self.silently_seek(to, now);
        if self.pending == Some(Pending::Pause) {
            self.hold = Some(to);
            self.take_rate();
            self.start = None;
            self.pending = None;
            self.news.push(News::Ready);
        }
        self.update_finished(true, false, now);
        Ok(())
    }

    pub fn set_start_time(&mut self, to: Option<f64>, now: f64) {
        let time = self.time(now);
        if time.is_none() && to.is_some() {
            self.hold = None;
        }
        let before = self.current_time(now);
        self.take_rate();
        self.start = to;
        if to.is_some() {
            if self.rate != 0.0 {
                self.hold = None;
            }
        } else {
            self.hold = before;
        }
        if self.pending.take().is_some() {
            self.news.push(News::Ready);
        }
        self.update_finished(true, false, now);
    }

    fn take_rate(&mut self) {
        if let Some(rate) = self.pending_rate.take() {
            self.rate = rate;
        }
    }

    /// <https://drafts.csswg.org/web-animations/#playing-an-animation-section>
    pub fn play(&mut self, rewinds: bool, now: f64) -> Result<(), Fault> {
        if self.scroll.is_some() {
            self.scroll_paused = false;
            self.hold = None;
            self.pending = None;
            self.start = None;
            self.is_done = false;
            if rewinds {
                self.scroll_time = None;
            }
            return Ok(());
        }
        let was_pausing = self.pending == Some(Pending::Pause);
        let had_rate = self.pending_rate.is_some();
        let rate = self.effective_rate();
        let current = self.current_time(now);
        let mut seek = None;
        if rewinds {
            let end = self.end();
            let is_out = |least: f64, most: f64| current.is_none_or(|now| now < least || now > most);
            if rate >= 0.0 && (is_out(0.0, f64::INFINITY) || current.is_some_and(|now| now >= end)) {
                seek = Some(0.0);
            } else if rate < 0.0 && (is_out(0.0, end) || current.is_some_and(|now| now <= 0.0)) {
                if end.is_infinite() {
                    return Err(Fault::Endless);
                }
                seek = Some(end);
            }
        }
        if seek.is_none() && self.start.is_none() && current.is_none() {
            seek = Some(0.0);
        }
        if let Some(seek) = seek {
            (self.hold, self.start) = (Some(seek), None);
        }
        if self.hold.is_some() {
            self.start = None;
        }
        let had_task = self.pending.take().is_some();
        if self.hold.is_none() && seek.is_none() && !was_pausing && !had_rate {
            return Ok(());
        }
        if !had_task {
            self.news.push(News::Waits);
        }
        self.pending = Some(Pending::Play);
        self.update_finished(false, false, now);
        Ok(())
    }

    /// <https://drafts.csswg.org/web-animations/#pausing-an-animation-section>
    pub fn pause(&mut self, now: f64) -> Result<(), Fault> {
        if self.scroll.is_some() {
            if !self.scroll_paused {
                self.scroll_paused = true;
                self.hold = Some(self.scroll_time.unwrap_or(0.0));
            }
            self.pending = None;
            return Ok(());
        }
        if self.pending == Some(Pending::Pause) || self.play_state(now) == PlayState::Paused {
            return Ok(());
        }
        if self.current_time(now).is_none() {
            if self.effective_rate() >= 0.0 {
                self.hold = Some(0.0);
            } else {
                if self.end().is_infinite() {
                    return Err(Fault::Endless);
                }
                self.hold = Some(self.end());
            }
        }
        if self.pending.replace(Pending::Pause).is_none() {
            self.news.push(News::Waits);
        }
        self.update_finished(false, false, now);
        Ok(())
    }

    /// Does what waited for a frame.
    pub fn settle(&mut self, now: f64) {
        if self.scroll.is_some() {
            self.pending = None;
            return;
        }
        let Some(ready) = self.time(now) else { return };
        match self.pending {
            None => return,
            Some(Pending::Play) => {
                if let Some(hold) = self.hold {
                    self.take_rate();
                    self.start = Some(if self.rate == 0.0 { ready } else { ready - hold / self.rate });
                    if self.rate != 0.0 {
                        self.hold = None;
                    }
                } else if let Some(start) = self.start
                    && self.pending_rate.is_some()
                {
                    let current = (ready - start) * self.rate;
                    self.take_rate();
                    if self.rate == 0.0 {
                        (self.hold, self.start) = (Some(current), Some(ready));
                    } else {
                        self.start = Some(ready - current / self.rate);
                    }
                }
            }
            Some(Pending::Pause) => {
                if let Some(start) = self.start
                    && self.hold.is_none()
                {
                    self.hold = Some((ready - start) * self.rate);
                }
                self.take_rate();
                self.start = None;
            }
        }
        self.pending = None;
        self.news.push(News::Ready);
        self.update_finished(false, false, now);
    }

    /// <https://drafts.csswg.org/web-animations/#finishing-an-animation-section>
    pub fn finish(&mut self, now: f64) -> Result<(), Fault> {
        let rate = self.effective_rate();
        if rate == 0.0 {
            return Err(Fault::Standing);
        }
        if rate > 0.0 && self.end().is_infinite() {
            return Err(Fault::Endless);
        }
        self.take_rate();
        let limit = if self.rate > 0.0 { self.end() } else { 0.0 };
        self.silently_seek(limit, now);
        if self.start.is_none()
            && let Some(time) = self.time(now)
        {
            self.start = Some(time - limit / self.rate);
        }
        if self.pending == Some(Pending::Pause) && self.start.is_some() {
            self.hold = None;
        }
        if self.pending.is_some() && self.start.is_some() {
            self.pending = None;
            self.news.push(News::Ready);
        }
        self.update_finished(true, true, now);
        Ok(())
    }

    /// <https://drafts.csswg.org/web-animations/#canceling-an-animation-section>
    pub fn cancel(&mut self, now: f64) {
        if self.play_state(now) != PlayState::Idle {
            let time = self.current_time(now);
            let was_pending = self.pending.take().is_some();
            self.take_rate();
            self.canceled_at = time.map(|time| time - self.timing.delay);
            self.news.push(News::Canceled { was_pending });
        }
        if self.scroll.is_some() {
            self.scroll = None;
            self.scroll_time = None;
            self.scroll_paused = false;
        }
        (self.hold, self.start, self.is_done) = (None, None, false);
    }

    /// <https://drafts.csswg.org/web-animations/#reversing-an-animation-section>
    pub fn reverse(&mut self, now: f64) -> Result<(), Fault> {
        if !self.has_timeline {
            return Err(Fault::Inactive);
        }
        let before = self.pending_rate;
        self.pending_rate = Some(0.0 - self.effective_rate());
        let result = self.play(true, now);
        if result.is_err() {
            self.pending_rate = before;
        }
        result
    }

    pub fn set_rate(&mut self, rate: f64, now: f64) {
        self.pending_rate = None;
        let before = self.current_time(now);
        self.rate = rate;
        if let Some(before) = before {
            _ = self.set_current_time(Some(before), now);
        }
    }

    /// <https://drafts.csswg.org/web-animations/#seamlessly-updating-the-playback-rate-of-an-animation>
    pub fn update_rate(&mut self, rate: f64, now: f64) {
        let state = self.play_state(now);
        self.pending_rate = Some(rate);
        if self.pending.is_some() {
            return;
        }
        match state {
            PlayState::Idle | PlayState::Paused => self.take_rate(),
            PlayState::Running if self.current_time(now).is_none() => self.take_rate(),
            PlayState::Finished => {
                let current = self.current_time(now).unwrap_or(0.0);
                self.start = match rate {
                    0.0 => self.time(now),
                    _ => self.time(now).map(|time| time - current / rate),
                };
                self.take_rate();
                self.update_finished(false, false, now);
            }
            PlayState::Running => _ = self.play(false, now),
        }
    }

    /// Gives it another timeline, or none.
    pub fn set_timeline(&mut self, origin: Option<f64>, now: f64) {
        if (self.has_timeline, self.origin) == (origin.is_some(), origin.unwrap_or(0.0)) {
            return;
        }
        (self.has_timeline, self.origin) = (origin.is_some(), origin.unwrap_or(0.0));
        if self.start.is_some() {
            self.hold = None;
        }
        self.update_finished(false, false, now);
    }

    /// The timing or what it does is another one.
    pub fn changed(&mut self, now: f64) {
        self.update_finished(false, false, now);
    }

    /// <https://drafts.csswg.org/web-animations/#updating-the-finished-state>
    fn update_finished(&mut self, did_seek: bool, at_once: bool, now: f64) {
        if self.scroll.is_some() {
            self.previous = self.current_time(now);
            return;
        }
        let unbound = match (did_seek, self.time(now), self.start) {
            (false, Some(time), Some(start)) => Some((time - start) * self.rate + 0.0),
            (false, ..) => self.hold,
            (true, ..) => self.current_time(now),
        };
        if let (Some(current), Some(_)) = (unbound, self.start)
            && self.pending.is_none()
        {
            let end = self.end();
            if self.rate > 0.0 && current >= end {
                self.hold = Some(match (did_seek, self.previous) {
                    (true, _) => current,
                    (false, Some(previous)) => previous.max(end),
                    (false, None) => end,
                });
            } else if self.rate < 0.0 && current <= 0.0 {
                self.hold = Some(match (did_seek, self.previous) {
                    (true, _) => current,
                    (false, Some(previous)) => previous.min(0.0),
                    (false, None) => 0.0,
                });
            } else if self.rate != 0.0
                && let Some(time) = self.time(now)
            {
                if did_seek && let Some(hold) = self.hold {
                    self.start = Some(time - hold / self.rate);
                }
                self.hold = None;
            }
        }
        self.previous = self.current_time(now);
        let is_finished = self.play_state(now) == PlayState::Finished;
        if is_finished && (!self.is_done || at_once) {
            self.is_done = true;
            self.news.push(News::Finished { at_once });
        } else if !is_finished && self.is_done {
            self.is_done = false;
            self.news.push(News::Restarted);
        }
    }

    /// Moves on with the time.
    pub(crate) fn advance(&mut self, now: f64) {
        if self.scroll.is_some() {
            return;
        }
        self.settle(now);
        if self.start.is_some() && !self.is_done {
            self.update_finished(false, false, now);
        }
    }

    /// When something about it changes next: at once if it always does.
    pub(crate) fn next_change(&self, now: f64) -> Option<f64> {
        if self.scroll.is_some() {
            return None;
        }
        if self.pending.is_some() && self.has_timeline {
            return Some(now);
        }
        let (start, time) = (self.start?, self.time(now)?);
        if self.hold.is_some() || self.rate == 0.0 {
            return None;
        }
        let current = (time - start) * self.rate;
        let [first, last] = self.timing.bounds();
        let when = |at: f64| self.origin + start + at / self.rate;
        let end = self.end();
        match self.timing.at(Some(current), self.rate < 0.0).phase {
            Phase::Active => Some(now),
            Phase::Before if self.rate > 0.0 => Some(when(first)),
            Phase::Before => Some(when(0.0)),
            Phase::After if self.rate < 0.0 => Some(when(last)),
            Phase::After if current < end => Some(when(end)),
            _ => None,
        }
    }

    pub fn has_news(&self) -> bool {
        !self.news.is_empty()
    }

    pub fn take_news(&mut self) -> Vec<News> {
        std::mem::take(&mut self.news)
    }
}
