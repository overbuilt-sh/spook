//! What animations and transitions an element has:
//! <https://drafts.csswg.org/css-animations/>,
//! <https://drafts.csswg.org/css-transitions/>

use super::calc::{self, Calc};
use super::easing::Easing;
use super::property::{Longhand, Value, keyword, non_negative_number, wide_keyword};
use super::timeline::{self, Axis, Declared, Inset, RangeEdge, Scope, Timeline};
use super::{Length, longhands};
use crate::syntax::{Cursor, Token};
use std::rc::Rc;

/// The properties that describe motion, and what it can follow.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MotionPart {
    Name,
    Duration,
    Easing,
    Count,
    Direction,
    Fill,
    State,
    Delay,
    Composition,
    Timeline,
    RangeStart,
    RangeEnd,
    ScrollTimelineName,
    ScrollTimelineAxis,
    ViewTimelineName,
    ViewTimelineAxis,
    ViewTimelineInset,
    TimelineScope,
    TransitionProperty,
    TransitionDuration,
    TransitionEasing,
    TransitionDelay,
    TransitionBehavior,
}

use MotionPart as P;

impl MotionPart {
    /// Whether this makes timelines, rather than using them.
    fn is_declared(self) -> bool {
        matches!(
            self,
            P::ScrollTimelineName
                | P::ScrollTimelineAxis
                | P::ViewTimelineName
                | P::ViewTimelineAxis
                | P::ViewTimelineInset
                | P::TimelineScope
        )
    }

    /// Those that the shorthand `animation` sets.
    pub const ANIMATION: [Self; 11] = [
        P::Duration,
        P::Easing,
        P::Delay,
        P::Count,
        P::Direction,
        P::Fill,
        P::State,
        P::Name,
        P::Timeline,
        P::RangeStart,
        P::RangeEnd,
    ];
    pub const RANGE: [Self; 2] = [P::RangeStart, P::RangeEnd];
    pub const SCROLL_TIMELINE: [Self; 2] = [P::ScrollTimelineName, P::ScrollTimelineAxis];
    pub const VIEW_TIMELINE: [Self; 3] = [P::ViewTimelineName, P::ViewTimelineAxis, P::ViewTimelineInset];
    pub const TRANSITION: [Self; 5] = [
        P::TransitionProperty,
        P::TransitionDuration,
        P::TransitionEasing,
        P::TransitionDelay,
        P::TransitionBehavior,
    ];

    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "animation-name" => P::Name,
            "animation-duration" => P::Duration,
            "animation-timing-function" => P::Easing,
            "animation-iteration-count" => P::Count,
            "animation-direction" => P::Direction,
            "animation-fill-mode" => P::Fill,
            "animation-play-state" => P::State,
            "animation-delay" => P::Delay,
            "animation-composition" => P::Composition,
            "animation-timeline" => P::Timeline,
            "animation-range-start" => P::RangeStart,
            "animation-range-end" => P::RangeEnd,
            "scroll-timeline-name" => P::ScrollTimelineName,
            "scroll-timeline-axis" => P::ScrollTimelineAxis,
            "view-timeline-name" => P::ViewTimelineName,
            "view-timeline-axis" => P::ViewTimelineAxis,
            "view-timeline-inset" => P::ViewTimelineInset,
            "timeline-scope" => P::TimelineScope,
            "transition-property" => P::TransitionProperty,
            "transition-duration" => P::TransitionDuration,
            "transition-timing-function" => P::TransitionEasing,
            "transition-delay" => P::TransitionDelay,
            "transition-behavior" => P::TransitionBehavior,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Direction {
    #[default]
    Normal,
    Reverse,
    Alternate,
    AlternateReverse,
}

/// Whether an effect lasts before it starts and after it ends.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Fill {
    #[default]
    None,
    Forwards,
    Backwards,
    Both,
}

/// How a value goes together with the one below it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Composite {
    #[default]
    Replace,
    Add,
    Accumulate,
}

/// What a transition is for.
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    All,
    /// Any name, also of properties that do not exist.
    Named(Rc<str>),
}

pub const DIRECTIONS: [(&str, Direction); 4] = [
    ("normal", Direction::Normal),
    ("reverse", Direction::Reverse),
    ("alternate", Direction::Alternate),
    ("alternate-reverse", Direction::AlternateReverse),
];
pub const FILLS: [(&str, Fill); 4] = [
    ("none", Fill::None),
    ("forwards", Fill::Forwards),
    ("backwards", Fill::Backwards),
    ("both", Fill::Both),
];
pub const COMPOSITES: [(&str, Composite); 3] =
    [("replace", Composite::Replace), ("add", Composite::Add), ("accumulate", Composite::Accumulate)];
/// Whether an animation is paused.
pub const STATES: [(&str, bool); 2] = [("running", false), ("paused", true)];
/// Whether values that cannot be mixed have transitions too.
pub const BEHAVIORS: [(&str, bool); 2] = [("normal", false), ("allow-discrete", true)];

/// The value of one of the properties, with an item for each animation.
#[derive(Clone, Debug, PartialEq)]
pub enum MotionValues {
    Names(Vec<Option<Rc<str>>>),
    /// In milliseconds. `None` is `auto`.
    Times(Vec<Option<f64>>),
    Easings(Vec<Easing>),
    Counts(Vec<f64>),
    Directions(Vec<Direction>),
    Fills(Vec<Fill>),
    Flags(Vec<bool>),
    Composites(Vec<Composite>),
    Targets(Vec<Target>),
    Timelines(Vec<Timeline>),
    Ranges(Vec<RangeEdge>),
    Axes(Vec<Axis>),
    Insets(Vec<Inset>),
    Scope(Scope),
}

/// Lists other than those of names repeat until they are long enough.
#[derive(Clone, Debug, PartialEq)]
pub struct MotionStyle {
    pub names: Vec<Option<Rc<str>>>,
    pub durations: Vec<Option<f64>>,
    pub easings: Vec<Easing>,
    pub counts: Vec<f64>,
    pub directions: Vec<Direction>,
    pub fills: Vec<Fill>,
    pub paused: Vec<bool>,
    pub delays: Vec<Option<f64>>,
    pub composites: Vec<Composite>,
    pub timelines: Vec<Timeline>,
    /// Where animations start and end in their timelines.
    pub range_starts: Vec<RangeEdge>,
    pub range_ends: Vec<RangeEdge>,
    /// The timelines that this makes, if it says anything about them.
    pub declared: Option<Rc<Declared>>,
    /// Empty for `none`.
    pub targets: Vec<Target>,
    pub target_durations: Vec<Option<f64>>,
    pub target_easings: Vec<Easing>,
    pub target_delays: Vec<Option<f64>>,
    pub discrete: Vec<bool>,
}

impl Default for MotionStyle {
    fn default() -> Self {
        Self {
            names: vec![None],
            durations: vec![None],
            easings: vec![Easing::EASE],
            counts: vec![1.0],
            directions: vec![Direction::Normal],
            fills: vec![Fill::None],
            paused: vec![false],
            delays: vec![Some(0.0)],
            composites: vec![Composite::Replace],
            timelines: vec![Timeline::Auto],
            range_starts: vec![None],
            range_ends: vec![None],
            declared: None,
            targets: vec![Target::All],
            target_durations: vec![Some(0.0)],
            target_easings: vec![Easing::EASE],
            target_delays: vec![Some(0.0)],
            discrete: vec![false],
        }
    }
}

/// An item of a list that repeats.
pub fn cycled<T: Clone>(list: &[T], index: usize) -> Option<T> {
    list.get(index % list.len().max(1)).cloned()
}

impl MotionValues {
    /// Whether there may be lengths in here, which mean nothing without an element.
    pub(crate) fn has_lengths(&self) -> bool {
        matches!(self, Self::Timelines(_) | Self::Ranges(_) | Self::Insets(_))
    }

    /// Each item by itself.
    pub fn split(&self) -> Vec<Self> {
        fn all<T: Clone>(list: &[T], wrap: fn(Vec<T>) -> MotionValues) -> Vec<MotionValues> {
            list.iter().map(|item| wrap(vec![item.clone()])).collect()
        }
        match self {
            Self::Names(list) => all(list, Self::Names),
            Self::Times(list) => all(list, Self::Times),
            Self::Easings(list) => all(list, Self::Easings),
            Self::Counts(list) => all(list, Self::Counts),
            Self::Directions(list) => all(list, Self::Directions),
            Self::Fills(list) => all(list, Self::Fills),
            Self::Flags(list) => all(list, Self::Flags),
            Self::Composites(list) => all(list, Self::Composites),
            Self::Targets(list) => all(list, Self::Targets),
            Self::Timelines(list) => all(list, Self::Timelines),
            Self::Ranges(list) => all(list, Self::Ranges),
            Self::Axes(list) => all(list, Self::Axes),
            Self::Insets(list) => all(list, Self::Insets),
            Self::Scope(_) => vec![self.clone()],
        }
    }
}

impl MotionStyle {
    pub fn set(&mut self, part: MotionPart, values: &MotionValues) {
        if part.is_declared() {
            return self.declare(part, values);
        }
        match (part, values) {
            (_, MotionValues::Names(names)) => self.names.clone_from(names),
            (P::Duration, MotionValues::Times(times)) => self.durations.clone_from(times),
            (P::Delay, MotionValues::Times(times)) => self.delays.clone_from(times),
            (P::TransitionDuration, MotionValues::Times(times)) => self.target_durations.clone_from(times),
            (_, MotionValues::Times(times)) => self.target_delays.clone_from(times),
            (P::Easing, MotionValues::Easings(easings)) => self.easings.clone_from(easings),
            (_, MotionValues::Easings(easings)) => self.target_easings.clone_from(easings),
            (_, MotionValues::Counts(counts)) => self.counts.clone_from(counts),
            (_, MotionValues::Directions(directions)) => self.directions.clone_from(directions),
            (_, MotionValues::Fills(fills)) => self.fills.clone_from(fills),
            (_, MotionValues::Composites(composites)) => self.composites.clone_from(composites),
            (P::State, MotionValues::Flags(flags)) => self.paused.clone_from(flags),
            (P::RangeStart, MotionValues::Ranges(edges)) => self.range_starts.clone_from(edges),
            (_, MotionValues::Ranges(edges)) => self.range_ends.clone_from(edges),
            (_, MotionValues::Timelines(timelines)) => self.timelines.clone_from(timelines),
            (_, MotionValues::Flags(flags)) => self.discrete.clone_from(flags),
            (_, MotionValues::Targets(targets)) => self.targets.clone_from(targets),
            (_, MotionValues::Axes(_) | MotionValues::Insets(_) | MotionValues::Scope(_)) => {
                debug_assert!(false, "{part:?} cannot be {values:?}");
            }
        }
    }

    fn declare(&mut self, part: MotionPart, values: &MotionValues) {
        let own = Rc::make_mut(self.declared.get_or_insert_default());
        match (part, values) {
            (P::ScrollTimelineName, MotionValues::Names(names)) => own.scroll_names.clone_from(names),
            (P::ViewTimelineName, MotionValues::Names(names)) => own.view_names.clone_from(names),
            (P::ScrollTimelineAxis, MotionValues::Axes(axes)) => own.scroll_axes.clone_from(axes),
            (P::ViewTimelineAxis, MotionValues::Axes(axes)) => own.view_axes.clone_from(axes),
            (P::ViewTimelineInset, MotionValues::Insets(insets)) => own.view_insets.clone_from(insets),
            (P::TimelineScope, MotionValues::Scope(scope)) => own.scope.clone_from(scope),
            _ => debug_assert!(false, "{part:?} cannot be {values:?}"),
        }
    }

    pub fn get(&self, part: MotionPart) -> MotionValues {
        match part {
            P::Name => MotionValues::Names(self.names.clone()),
            P::Duration => MotionValues::Times(self.durations.clone()),
            P::Easing => MotionValues::Easings(self.easings.clone()),
            P::Count => MotionValues::Counts(self.counts.clone()),
            P::Direction => MotionValues::Directions(self.directions.clone()),
            P::Fill => MotionValues::Fills(self.fills.clone()),
            P::State => MotionValues::Flags(self.paused.clone()),
            P::Delay => MotionValues::Times(self.delays.clone()),
            P::Composition => MotionValues::Composites(self.composites.clone()),
            P::Timeline => MotionValues::Timelines(self.timelines.clone()),
            P::RangeStart => MotionValues::Ranges(self.range_starts.clone()),
            P::RangeEnd => MotionValues::Ranges(self.range_ends.clone()),
            P::ScrollTimelineName => MotionValues::Names(self.declared().scroll_names.clone()),
            P::ScrollTimelineAxis => MotionValues::Axes(self.declared().scroll_axes.clone()),
            P::ViewTimelineName => MotionValues::Names(self.declared().view_names.clone()),
            P::ViewTimelineAxis => MotionValues::Axes(self.declared().view_axes.clone()),
            P::ViewTimelineInset => MotionValues::Insets(self.declared().view_insets.clone()),
            P::TimelineScope => MotionValues::Scope(self.declared().scope.clone()),
            P::TransitionProperty => MotionValues::Targets(self.targets.clone()),
            P::TransitionDuration => MotionValues::Times(self.target_durations.clone()),
            P::TransitionEasing => MotionValues::Easings(self.target_easings.clone()),
            P::TransitionDelay => MotionValues::Times(self.target_delays.clone()),
            P::TransitionBehavior => MotionValues::Flags(self.discrete.clone()),
        }
    }

    fn declared(&self) -> Rc<Declared> {
        self.declared.clone().unwrap_or_default()
    }

    /// Makes the lengths in here this many times as long.
    pub(crate) fn zoom(motion: &mut Rc<Self>, by: f32) {
        let has_inset = |inset: &Inset| *inset != [None, None];
        let in_timeline = |timeline: &Timeline| matches!(timeline, Timeline::View(_, i) if has_inset(i));
        let is_declared = motion.declared.as_ref().is_some_and(|own| own.view_insets.iter().any(has_inset));
        let has_range = motion.range_starts.iter().chain(&motion.range_ends).any(Option::is_some);
        if !is_declared && !has_range && !motion.timelines.iter().any(in_timeline) {
            return;
        }
        let own = Rc::make_mut(motion);
        let zoom = |inset: &mut Inset| inset.iter_mut().flatten().for_each(|side| side.zoom(by));
        for timeline in &mut own.timelines {
            if let Timeline::View(_, inset) = timeline {
                zoom(inset);
            }
        }
        let points = own.range_starts.iter_mut().chain(&mut own.range_ends).flatten();
        points.for_each(|point| point.offset.zoom(by));
        if let Some(declared) = own.declared.as_mut().filter(|_| is_declared) {
            Rc::make_mut(declared).view_insets.iter_mut().for_each(zoom);
        }
    }

    /// Whether any change could start a transition.
    pub fn has_transitions(&self) -> bool {
        let is_long = |time: &Option<f64>| time.is_some_and(|time| time > 0.0);
        !self.targets.is_empty()
            && (self.target_durations.iter().any(is_long) || self.target_delays.iter().any(is_long))
    }
}

/// A time in milliseconds.
pub(crate) fn time(cursor: &mut Cursor) -> Option<f64> {
    let scale = |unit: &str| match unit {
        "s" => Some(1000.0),
        "ms" => Some(1.0),
        _ => None,
    };
    match cursor.peek()? {
        Token::Dimension(n, unit) => {
            let time = scale(&unit.to_ascii_lowercase()).map(|scale| decimal(*n) * scale)?;
            cursor.next();
            Some(time)
        }
        // Math functions know lengths, and times are added up in the same way.
        Token::Function(_) => {
            let mut ahead = *cursor;
            let start = cursor.tokens();
            ahead.next();
            ahead.block(&Token::CloseParen);
            let used = &start[..start.len() - ahead.tokens().len()];
            let tokens: Option<Vec<Token>> = used
                .iter()
                .map(|token| match token {
                    Token::Dimension(n, unit) => {
                        Some(Token::Dimension(n * scale(&unit.to_ascii_lowercase())? as f32, "px".to_owned()))
                    }
                    Token::Percentage(_) => None,
                    other => Some(other.clone()),
                })
                .collect();
            let time = match calc::parse_length(&mut Cursor::new(&tokens?))? {
                Length::Px(time) => time,
                Length::Calc(calc) => Calc::evaluate(&calc, &|leaf| match leaf {
                    Length::Px(time) => *time,
                    _ => 0.0,
                }),
                _ => return None,
            };
            *cursor = ahead;
            Some(f64::from(time))
        }
        _ => None,
    }
}

/// A duration: literals must not be negative, and the results of math functions
/// are clamped.
fn non_negative_time(cursor: &mut Cursor) -> Option<f64> {
    let mut ahead = *cursor;
    let is_plain = matches!(ahead.peek(), Some(Token::Dimension(..)));
    let time = time(&mut ahead)?;
    if is_plain && time < 0.0 {
        return None;
    }
    *cursor = ahead;
    Some(time.max(0.0))
}

/// The number that was most likely written, as `0.1` has no exact value.
fn decimal(n: f32) -> f64 {
    n.to_string().parse().unwrap_or(f64::from(n))
}

fn count(cursor: &mut Cursor) -> Option<f64> {
    keyword(cursor, &[("infinite", f64::INFINITY)]).or_else(|| non_negative_number(cursor).map(decimal))
}

fn name(cursor: &mut Cursor) -> Option<Option<Rc<str>>> {
    let name = match cursor.peek()? {
        Token::Ident(word) if word.eq_ignore_ascii_case("none") => None,
        Token::Ident(word) if !is_reserved(word) => Some(word.as_str().into()),
        Token::String(text) if !text.is_empty() => Some(text.as_str().into()),
        _ => return None,
    };
    cursor.next();
    Some(name)
}

/// Whether something has a name that is only one in quotes.
pub(crate) fn needs_quotes(name: &str) -> bool {
    name.is_empty() || name.eq_ignore_ascii_case("none") || is_reserved(name)
}

/// Whether `animation` takes a word for the value of a part before the name.
pub(crate) fn is_taken(part: MotionPart, word: &str) -> bool {
    let tokens = [Token::Ident(word.to_owned())];
    let cursor = &mut Cursor::new(&tokens);
    match part {
        P::Duration => keyword(cursor, &[("auto", ())]).is_some(),
        P::Easing => Easing::parse(cursor).is_some(),
        P::Count => count(cursor).is_some(),
        P::Direction => keyword(cursor, &DIRECTIONS).is_some(),
        P::Fill => keyword(cursor, &FILLS).is_some(),
        P::State => keyword(cursor, &STATES).is_some(),
        _ => false,
    }
}

/// Whether a word means the same everywhere, so that nothing is called that.
fn is_reserved(word: &str) -> bool {
    word.eq_ignore_ascii_case("default")
        || wide_keyword(Cursor::new(&[Token::Ident(word.to_owned())])).is_some()
}

fn target(cursor: &mut Cursor) -> Option<Target> {
    let Token::Ident(word) = cursor.peek()? else { return None };
    if is_reserved(word) || word.eq_ignore_ascii_case("none") {
        return None;
    }
    cursor.next();
    let is_all = word.eq_ignore_ascii_case("all");
    Some(if is_all { Target::All } else { Target::Named(word.as_str().into()) })
}

fn is_none(mut cursor: Cursor) -> bool {
    keyword(&mut cursor, &[("none", ())]).is_some() && cursor.is_empty()
}

pub fn longhand(cursor: Cursor, part: MotionPart) -> Option<Value> {
    fn all<T>(cursor: Cursor, read: impl Fn(&mut Cursor) -> Option<T>) -> Option<Vec<T>> {
        let one = |mut part: Cursor| {
            part.trim();
            read(&mut part).filter(|_| part.is_empty())
        };
        cursor.split_commas().into_iter().map(one).collect()
    }
    let duration = non_negative_time;
    let values = match part {
        P::Name => MotionValues::Names(all(cursor, name)?),
        P::Duration => MotionValues::Times(all(cursor, |cursor| {
            keyword(cursor, &[("auto", None)]).or_else(|| duration(cursor).map(Some))
        })?),
        P::TransitionDuration => MotionValues::Times(all(cursor, |cursor| duration(cursor).map(Some))?),
        P::Delay | P::TransitionDelay => MotionValues::Times(all(cursor, |cursor| time(cursor).map(Some))?),
        P::Easing | P::TransitionEasing => MotionValues::Easings(all(cursor, Easing::parse)?),
        P::Count => MotionValues::Counts(all(cursor, count)?),
        P::Direction => MotionValues::Directions(all(cursor, |cursor| keyword(cursor, &DIRECTIONS))?),
        P::Fill => MotionValues::Fills(all(cursor, |cursor| keyword(cursor, &FILLS))?),
        P::Composition => MotionValues::Composites(all(cursor, |cursor| keyword(cursor, &COMPOSITES))?),
        P::State => MotionValues::Flags(all(cursor, |cursor| keyword(cursor, &STATES))?),
        P::Timeline => MotionValues::Timelines(all(cursor, timeline::timeline)?),
        P::RangeStart => MotionValues::Ranges(all(cursor, |cursor| timeline::range_edge(cursor, 0.0))?),
        P::RangeEnd => MotionValues::Ranges(all(cursor, |cursor| timeline::range_edge(cursor, 100.0))?),
        P::ScrollTimelineName | P::ViewTimelineName => MotionValues::Names(all(cursor, timeline::name)?),
        P::ScrollTimelineAxis | P::ViewTimelineAxis => {
            MotionValues::Axes(all(cursor, |cursor| keyword(cursor, &timeline::AXES))?)
        }
        P::ViewTimelineInset => MotionValues::Insets(all(cursor, timeline::inset)?),
        P::TimelineScope => MotionValues::Scope(timeline::scope(cursor)?),
        P::TransitionBehavior => MotionValues::Flags(all(cursor, |cursor| keyword(cursor, &BEHAVIORS))?),
        P::TransitionProperty if is_none(cursor) => MotionValues::Targets(Vec::new()),
        P::TransitionProperty => MotionValues::Targets(all(cursor, target)?),
    };
    Some(Value::Motion(values.into()))
}

/// Sets something that a shorthand can only have once.
fn once<T>(place: &mut Option<T>, value: Option<T>) -> bool {
    if place.is_some() || value.is_none() {
        return false;
    }
    *place = value;
    true
}

type Parsed = Option<Vec<(Longhand, Value)>>;

fn parsed(style: &MotionStyle, parts: &[MotionPart]) -> Parsed {
    let one = |part: &MotionPart| (Longhand::Motion(*part), Value::Motion(style.get(*part).into()));
    Some(parts.iter().map(one).collect())
}

pub fn animation(cursor: Cursor) -> Parsed {
    let mut style = MotionStyle::default();
    let own = &mut style;
    own.names.clear();
    own.durations.clear();
    own.easings.clear();
    own.counts.clear();
    own.directions.clear();
    own.fills.clear();
    own.paused.clear();
    own.delays.clear();
    for mut item in cursor.split_commas() {
        item.trim();
        if item.is_empty() {
            return None;
        }
        let (mut duration, mut delay, mut easing, mut times) = (None, None, None, None);
        let (mut direction, mut fill, mut state, mut named) = (None, None, None, None);
        while !item.is_empty() {
            let found = if duration.is_none() {
                let time = non_negative_time(&mut item).map(Some);
                once(&mut duration, time.or_else(|| keyword(&mut item, &[("auto", None)])))
            } else {
                delay.is_none() && once(&mut delay, time(&mut item).map(Some))
            };
            let found = found
                || easing.is_none() && once(&mut easing, Easing::parse(&mut item))
                || times.is_none() && once(&mut times, count(&mut item))
                || direction.is_none() && once(&mut direction, keyword(&mut item, &DIRECTIONS))
                || fill.is_none() && once(&mut fill, keyword(&mut item, &FILLS))
                || state.is_none() && once(&mut state, keyword(&mut item, &STATES))
                || named.is_none() && once(&mut named, name(&mut item));
            if !found {
                return None;
            }
            item.skip_whitespace();
        }
        own.names.push(named.flatten());
        own.durations.push(duration.flatten());
        own.delays.push(delay.unwrap_or(Some(0.0)));
        own.easings.push(easing.unwrap_or(Easing::EASE));
        own.counts.push(times.unwrap_or(1.0));
        own.directions.push(direction.unwrap_or_default());
        own.fills.push(fill.unwrap_or_default());
        own.paused.push(state.unwrap_or_default());
    }
    parsed(&style, &P::ANIMATION)
}

/// Reads items that must each use up all between two commas.
fn items<T>(cursor: Cursor, read: fn(&mut Cursor) -> Option<T>) -> Option<Vec<T>> {
    let one = |mut item: Cursor| {
        item.trim();
        read(&mut item).filter(|_| item.is_empty())
    };
    cursor.split_commas().into_iter().map(one).collect()
}

pub fn animation_range(cursor: Cursor) -> Parsed {
    let (range_starts, range_ends) =
        items(cursor, timeline::range)?.into_iter().map(|[start, end]| (start, end)).unzip();
    parsed(&MotionStyle { range_starts, range_ends, ..MotionStyle::default() }, &P::RANGE)
}

pub fn scroll_timeline(cursor: Cursor) -> Parsed {
    let one = |cursor: &mut Cursor| {
        let name = timeline::name(cursor)?;
        cursor.skip_whitespace();
        let axis = if cursor.is_empty() { Axis::default() } else { keyword(cursor, &timeline::AXES)? };
        Some((name, axis))
    };
    let (scroll_names, scroll_axes) = items(cursor, one)?.into_iter().unzip();
    let declared = Declared { scroll_names, scroll_axes, ..Declared::default() };
    parsed(&MotionStyle { declared: Some(declared.into()), ..MotionStyle::default() }, &P::SCROLL_TIMELINE)
}

pub fn view_timeline(cursor: Cursor) -> Parsed {
    let one = |cursor: &mut Cursor| Some((timeline::name(cursor)?, timeline::axis_and_inset(cursor)?));
    let mut own =
        Declared { view_names: vec![], view_axes: vec![], view_insets: vec![], ..Declared::default() };
    for (name, (axis, inset)) in items(cursor, one)? {
        own.view_names.push(name);
        own.view_axes.push(axis);
        own.view_insets.push(inset);
    }
    parsed(&MotionStyle { declared: Some(own.into()), ..MotionStyle::default() }, &P::VIEW_TIMELINE)
}

pub fn transition(cursor: Cursor) -> Parsed {
    let mut style = MotionStyle::default();
    let items = cursor.split_commas();
    let count = items.len();
    let own = &mut style;
    own.targets.clear();
    own.target_durations.clear();
    own.target_easings.clear();
    own.target_delays.clear();
    own.discrete.clear();
    for mut item in items {
        item.trim();
        if item.is_empty() {
            return None;
        }
        let (mut duration, mut delay, mut easing) = (None, None, None);
        let (mut behavior, mut named) = (None, None);
        while !item.is_empty() {
            let found = if duration.is_none() {
                once(&mut duration, non_negative_time(&mut item))
            } else {
                delay.is_none() && once(&mut delay, time(&mut item))
            };
            let none = |cursor: &mut Cursor| keyword(cursor, &[("none", None)]);
            let found = found
                || easing.is_none() && once(&mut easing, Easing::parse(&mut item))
                || behavior.is_none() && once(&mut behavior, keyword(&mut item, &BEHAVIORS))
                || named.is_none()
                    && once(&mut named, none(&mut item).or_else(|| target(&mut item).map(Some)));
            if !found {
                return None;
            }
            item.skip_whitespace();
        }
        match named {
            // This is only for all of them.
            Some(None) if count > 1 => return None,
            Some(target) => own.targets.extend(target),
            None => own.targets.push(Target::All),
        }
        own.target_durations.push(Some(duration.unwrap_or(0.0)));
        own.target_delays.push(Some(delay.unwrap_or(0.0)));
        own.target_easings.push(easing.unwrap_or(Easing::EASE));
        own.discrete.push(behavior.unwrap_or_default());
    }
    parsed(&style, &P::TRANSITION)
}

impl Target {
    /// The same for a custom property.
    pub fn covers_custom(&self, property: &str) -> bool {
        match self {
            Self::All => true,
            Self::Named(name) => **name == *property,
        }
    }

    /// Whether this names a property, or a shorthand for it. To ask for many of
    /// them, take [`Self::covered`] once.
    pub fn covers(&self, property: Longhand) -> bool {
        self.covered().covers(property)
    }

    /// The properties that this is for.
    pub fn covered(&self) -> Covered<'_> {
        match self {
            Self::All => Covered::All,
            Self::Named(name) => {
                Covered::Named(name, longhands(&name.to_ascii_lowercase()).unwrap_or_default())
            }
        }
    }
}

/// What a [`Target`] stands for, looked up by its name.
pub enum Covered<'a> {
    All,
    Named(&'a str, Vec<Longhand>),
}

impl Covered<'_> {
    pub fn covers(&self, property: Longhand) -> bool {
        match self {
            Self::All => true,
            Self::Named(name, _) if let Longhand::Named(id) = property => {
                id.name().is_some_and(|own| *own == **name)
            }
            Self::Named(_, all) => all.contains(&property),
        }
    }
}
