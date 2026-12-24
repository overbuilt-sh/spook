//! What animations and transitions an element has:
//! <https://drafts.csswg.org/css-animations/>,
//! <https://drafts.csswg.org/css-transitions/>

use super::calc::{self, Calc};
use super::easing::Easing;
use super::property::{Longhand, Value, keyword, number, wide_keyword};
use super::timeline::{Axis, Inset, RangeBound, Timeline, TimelineScope};
use super::{Length, LengthPercentage, longhands};
use crate::syntax::{Cursor, Token};
use std::rc::Rc;

/// The properties that describe motion.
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
    ScrollName,
    ScrollAxis,
    ViewName,
    ViewAxis,
    ViewInset,
    Scope,
    TransitionProperty,
    TransitionDuration,
    TransitionEasing,
    TransitionDelay,
    TransitionBehavior,
}

use MotionPart as P;

impl MotionPart {
    /// Those that the shorthand `animation` sets.
    pub const ANIMATION: [Self; 12] = [
        P::Duration,
        P::Easing,
        P::Delay,
        P::Count,
        P::Direction,
        P::Fill,
        P::State,
        P::Name,
        P::Composition,
        P::Timeline,
        P::RangeStart,
        P::RangeEnd,
    ];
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
            "scroll-timeline-name" => P::ScrollName,
            "scroll-timeline-axis" => P::ScrollAxis,
            "view-timeline-name" => P::ViewName,
            "view-timeline-axis" => P::ViewAxis,
            "view-timeline-inset" => P::ViewInset,
            "timeline-scope" => P::Scope,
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
    Timelines(Vec<Timeline<Length>>),
    Ranges(Vec<RangeBound<Length>>),
    Axes(Vec<Axis>),
    Insets(Vec<[Inset<Length>; 2]>),
    Scopes(TimelineScope),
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
    /// These start empty, which stands for the initial value.
    pub timelines: Vec<Timeline<LengthPercentage>>,
    pub ranges_start: Vec<RangeBound<LengthPercentage>>,
    pub ranges_end: Vec<RangeBound<LengthPercentage>>,
    pub scroll_names: Vec<Option<Rc<str>>>,
    pub scroll_axes: Vec<Axis>,
    pub view_names: Vec<Option<Rc<str>>>,
    pub view_axes: Vec<Axis>,
    pub view_insets: Vec<[Inset<LengthPercentage>; 2]>,
    pub scope: TimelineScope,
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
            timelines: Vec::new(),
            ranges_start: Vec::new(),
            ranges_end: Vec::new(),
            scroll_names: Vec::new(),
            scroll_axes: Vec::new(),
            view_names: Vec::new(),
            view_axes: Vec::new(),
            view_insets: Vec::new(),
            scope: TimelineScope::None,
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
            Self::Timelines(list) => list.iter().cloned().map(|item| Self::Timelines(vec![item])).collect(),
            Self::Ranges(list) => list.iter().cloned().map(|item| Self::Ranges(vec![item])).collect(),
            Self::Axes(list) => list.iter().copied().map(|item| Self::Axes(vec![item])).collect(),
            Self::Insets(list) => list.iter().cloned().map(|item| Self::Insets(vec![item])).collect(),
            Self::Scopes(scope) => vec![Self::Scopes(scope.clone())],
        }
    }
}

impl MotionStyle {
    /// Applies a value from a style, resolving lengths for the computed value.
    pub fn apply(
        &mut self,
        part: MotionPart,
        values: &MotionValues,
        resolve: &dyn Fn(&Length) -> LengthPercentage,
    ) {
        use MotionPart as P;
        match (part, values) {
            (P::Name, MotionValues::Names(names)) => self.names.clone_from(names),
            (P::ScrollName, MotionValues::Names(names)) => self.scroll_names.clone_from(names),
            (P::ViewName, MotionValues::Names(names)) => self.view_names.clone_from(names),
            (P::Duration, MotionValues::Times(times)) => self.durations.clone_from(times),
            (P::Delay, MotionValues::Times(times)) => self.delays.clone_from(times),
            (P::TransitionDuration, MotionValues::Times(times)) => self.target_durations.clone_from(times),
            (P::TransitionDelay, MotionValues::Times(times)) => self.target_delays.clone_from(times),
            (P::Easing, MotionValues::Easings(easings)) => self.easings.clone_from(easings),
            (P::TransitionEasing, MotionValues::Easings(easings)) => self.target_easings.clone_from(easings),
            (P::Count, MotionValues::Counts(counts)) => self.counts.clone_from(counts),
            (P::Direction, MotionValues::Directions(directions)) => self.directions.clone_from(directions),
            (P::Fill, MotionValues::Fills(fills)) => self.fills.clone_from(fills),
            (P::Composition, MotionValues::Composites(composites)) => self.composites.clone_from(composites),
            (P::State, MotionValues::Flags(flags)) => self.paused.clone_from(flags),
            (P::TransitionBehavior, MotionValues::Flags(flags)) => self.discrete.clone_from(flags),
            (P::TransitionProperty, MotionValues::Targets(targets)) => self.targets.clone_from(targets),
            (P::Timeline, MotionValues::Timelines(list)) => {
                self.timelines = list.iter().cloned().map(|item| item.map(resolve)).collect();
            }
            (P::RangeStart, MotionValues::Ranges(list)) => {
                self.ranges_start = list.iter().cloned().map(|item| item.map(resolve)).collect();
            }
            (P::RangeEnd, MotionValues::Ranges(list)) => {
                self.ranges_end = list.iter().cloned().map(|item| item.map(resolve)).collect();
            }
            (P::ScrollAxis, MotionValues::Axes(list)) => self.scroll_axes.clone_from(list),
            (P::ViewAxis, MotionValues::Axes(list)) => self.view_axes.clone_from(list),
            (P::ViewInset, MotionValues::Insets(list)) => {
                self.view_insets = list
                    .iter()
                    .map(|[start, end]| [start.clone().map(resolve), end.clone().map(resolve)])
                    .collect();
            }
            (P::Scope, MotionValues::Scopes(scope)) => self.scope.clone_from(scope),
            _ => debug_assert!(false, "{part:?} cannot be {values:?}"),
        }
    }

    /// Copies one property from another style.
    pub fn copy_part(&mut self, part: MotionPart, from: &Self) {
        use MotionPart as P;
        match part {
            P::Name => self.names.clone_from(&from.names),
            P::ScrollName => self.scroll_names.clone_from(&from.scroll_names),
            P::ViewName => self.view_names.clone_from(&from.view_names),
            P::Duration => self.durations.clone_from(&from.durations),
            P::Delay => self.delays.clone_from(&from.delays),
            P::TransitionDuration => self.target_durations.clone_from(&from.target_durations),
            P::TransitionDelay => self.target_delays.clone_from(&from.target_delays),
            P::Easing => self.easings.clone_from(&from.easings),
            P::TransitionEasing => self.target_easings.clone_from(&from.target_easings),
            P::Count => self.counts.clone_from(&from.counts),
            P::Direction => self.directions.clone_from(&from.directions),
            P::Fill => self.fills.clone_from(&from.fills),
            P::Composition => self.composites.clone_from(&from.composites),
            P::State => self.paused.clone_from(&from.paused),
            P::TransitionBehavior => self.discrete.clone_from(&from.discrete),
            P::TransitionProperty => self.targets.clone_from(&from.targets),
            P::Timeline => self.timelines.clone_from(&from.timelines),
            P::RangeStart => self.ranges_start.clone_from(&from.ranges_start),
            P::RangeEnd => self.ranges_end.clone_from(&from.ranges_end),
            P::ScrollAxis => self.scroll_axes.clone_from(&from.scroll_axes),
            P::ViewAxis => self.view_axes.clone_from(&from.view_axes),
            P::ViewInset => self.view_insets.clone_from(&from.view_insets),
            P::Scope => self.scope.clone_from(&from.scope),
        }
    }

    /// Puts one property back to its initial value.
    pub fn reset_part(&mut self, part: MotionPart) {
        let initial = Self::default();
        self.copy_part(part, &initial);
    }

    /// Whether any change could start a transition.
    pub fn has_transitions(&self) -> bool {
        let is_long = |time: &Option<f64>| time.is_some_and(|time| time > 0.0);
        !self.targets.is_empty()
            && (self.target_durations.iter().any(is_long) || self.target_delays.iter().any(is_long))
    }
}

/// A time in milliseconds.
fn time(cursor: &mut Cursor) -> Option<f64> {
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

/// The number that was most likely written, as `0.1` has no exact value.
fn decimal(n: f32) -> f64 {
    n.to_string().parse().unwrap_or(f64::from(n))
}

fn count(cursor: &mut Cursor) -> Option<f64> {
    keyword(cursor, &[("infinite", f64::INFINITY)])
        .or_else(|| number(cursor).filter(|n| *n >= 0.0).map(decimal))
}

fn name(cursor: &mut Cursor) -> Option<Option<Rc<str>>> {
    let name = match cursor.peek()? {
        Token::Ident(word) if word.eq_ignore_ascii_case("none") => None,
        Token::Ident(word) if !is_reserved(word) => Some(word.as_str().into()),
        Token::String(text) => Some(text.as_str().into()),
        _ => return None,
    };
    cursor.next();
    Some(name)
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
    let duration = |cursor: &mut Cursor| time(cursor).filter(|time| *time >= 0.0);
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
        P::TransitionBehavior => MotionValues::Flags(all(cursor, |cursor| keyword(cursor, &BEHAVIORS))?),
        P::TransitionProperty if is_none(cursor) => MotionValues::Targets(Vec::new()),
        P::TransitionProperty => MotionValues::Targets(all(cursor, target)?),
        P::Timeline
        | P::RangeStart
        | P::RangeEnd
        | P::ScrollName
        | P::ScrollAxis
        | P::ViewName
        | P::ViewAxis
        | P::ViewInset
        | P::Scope => return super::timeline::longhand(cursor, part),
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

/// The value of a property as it is written.
pub(crate) fn values(style: &MotionStyle, part: MotionPart) -> MotionValues {
    match part {
        P::Name => MotionValues::Names(style.names.clone()),
        P::Duration => MotionValues::Times(style.durations.clone()),
        P::Delay => MotionValues::Times(style.delays.clone()),
        P::TransitionDuration => MotionValues::Times(style.target_durations.clone()),
        P::TransitionDelay => MotionValues::Times(style.target_delays.clone()),
        P::Easing => MotionValues::Easings(style.easings.clone()),
        P::TransitionEasing => MotionValues::Easings(style.target_easings.clone()),
        P::Count => MotionValues::Counts(style.counts.clone()),
        P::Direction => MotionValues::Directions(style.directions.clone()),
        P::Fill => MotionValues::Fills(style.fills.clone()),
        P::Composition => MotionValues::Composites(style.composites.clone()),
        P::State => MotionValues::Flags(style.paused.clone()),
        P::TransitionBehavior => MotionValues::Flags(style.discrete.clone()),
        P::TransitionProperty => MotionValues::Targets(style.targets.clone()),
        P::Timeline => MotionValues::Timelines(vec![Timeline::Auto]),
        P::RangeStart | P::RangeEnd => MotionValues::Ranges(vec![RangeBound::Normal]),
        P::ScrollName | P::ViewName => MotionValues::Names(vec![None]),
        P::ScrollAxis | P::ViewAxis => MotionValues::Axes(vec![Axis::Block]),
        P::ViewInset => MotionValues::Insets(vec![[Inset::Auto, Inset::Auto]]),
        P::Scope => MotionValues::Scopes(TimelineScope::None),
    }
}

fn parsed(style: &MotionStyle, parts: &[MotionPart]) -> Parsed {
    let one = |part: &MotionPart| (Longhand::Motion(*part), Value::Motion(values(style, *part).into()));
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
                let time = time(&mut item).filter(|time| *time >= 0.0).map(Some);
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
                once(&mut duration, time(&mut item).filter(|time| *time >= 0.0))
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
    /// Whether this names a property, or a shorthand for it.
    pub fn covers(&self, property: Longhand) -> bool {
        match self {
            Self::All => true,
            Self::Named(name) => {
                longhands(&name.to_ascii_lowercase()).is_some_and(|all| all.contains(&property))
            }
        }
    }
}
