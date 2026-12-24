//! Scrolling as a timeline for animations:
//! <https://drafts.csswg.org/scroll-animations-1/>

use super::Length;
use super::motion::{MotionPart, MotionValues};
use super::property::{Longhand, Value, keyword, length};
use crate::syntax::{Cursor, Token};
use std::rc::Rc;

/// Along which axis progress is measured.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Axis {
    #[default]
    Block,
    Inline,
    X,
    Y,
}

/// Which box scrolls for `scroll()`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Scroller {
    #[default]
    Nearest,
    Root,
    SelfBox,
}

/// A start or end inset of a view progress visibility range.
#[derive(Clone, Debug, PartialEq)]
pub enum Inset<L> {
    /// The scroll padding of the scroller.
    Auto,
    Offset(L),
}

impl<L> Inset<L> {
    pub fn map<M>(self, f: &dyn Fn(&L) -> M) -> Inset<M> {
        match self {
            Self::Auto => Inset::Auto,
            Self::Offset(length) => Inset::Offset(f(&length)),
        }
    }
}

/// What `view()` says.
#[derive(Clone, Debug, PartialEq)]
pub struct ViewFunction<L> {
    pub axis: Axis,
    pub start: Inset<L>,
    pub end: Inset<L>,
}

/// A value of `animation-timeline`.
#[derive(Clone, Debug, PartialEq)]
pub enum Timeline<L> {
    Auto,
    None,
    Named(Rc<str>),
    Scroll { scroller: Scroller, axis: Axis },
    View(ViewFunction<L>),
}

impl<L> Timeline<L> {
    pub fn map<M>(self, f: &dyn Fn(&L) -> M) -> Timeline<M> {
        match self {
            Self::Auto => Timeline::Auto,
            Self::None => Timeline::None,
            Self::Named(name) => Timeline::Named(name),
            Self::Scroll { scroller, axis } => Timeline::Scroll { scroller, axis },
            Self::View(view) => Timeline::View(ViewFunction {
                axis: view.axis,
                start: view.start.map(f),
                end: view.end.map(f),
            }),
        }
    }
}

/// A named timeline range of a view progress timeline.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RangeName {
    Cover,
    Contain,
    Entry,
    Exit,
    EntryCrossing,
    ExitCrossing,
    Scroll,
}

pub const RANGE_NAMES: [(&str, RangeName); 7] = [
    ("cover", RangeName::Cover),
    ("contain", RangeName::Contain),
    ("entry", RangeName::Entry),
    ("exit", RangeName::Exit),
    ("entry-crossing", RangeName::EntryCrossing),
    ("exit-crossing", RangeName::ExitCrossing),
    ("scroll", RangeName::Scroll),
];

/// Where an animation's attachment range starts or ends.
#[derive(Clone, Debug, PartialEq)]
pub enum RangeBound<L> {
    Normal,
    /// A point on the whole timeline.
    Offset(L),
    /// A point within a named range, or of the whole timeline with a named range.
    Named {
        name: RangeName,
        offset: L,
    },
}

impl<L> RangeBound<L> {
    pub fn map<M>(self, f: &dyn Fn(&L) -> M) -> RangeBound<M> {
        match self {
            Self::Normal => RangeBound::Normal,
            Self::Offset(offset) => RangeBound::Offset(f(&offset)),
            Self::Named { name, offset } => RangeBound::Named { name, offset: f(&offset) },
        }
    }
}

/// What `timeline-scope` says.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum TimelineScope {
    #[default]
    None,
    All,
    Names(Vec<Rc<str>>),
}

fn axis(cursor: &mut Cursor) -> Option<Axis> {
    keyword(cursor, &[("block", Axis::Block), ("inline", Axis::Inline), ("x", Axis::X), ("y", Axis::Y)])
}

fn dashed(cursor: &mut Cursor) -> Option<Rc<str>> {
    let Some(Token::Ident(name)) = cursor.peek() else { return None };
    if name.len() <= 2 || !name.starts_with("--") {
        return None;
    }
    let name: Rc<str> = name.as_str().into();
    cursor.next();
    Some(name)
}

fn name_or_none(cursor: &mut Cursor) -> Option<Option<Rc<str>>> {
    if keyword(cursor, &[("none", ())]).is_some() {
        return Some(None);
    }
    dashed(cursor).map(Some)
}

fn list<T>(cursor: Cursor, read: fn(&mut Cursor) -> Option<T>) -> Option<Vec<T>> {
    let one = |mut item: Cursor| {
        item.trim();
        let value = read(&mut item)?;
        item.skip_whitespace();
        item.is_empty().then_some(value)
    };
    cursor.split_commas().into_iter().map(one).collect()
}

fn scroll_function(cursor: &mut Cursor) -> Option<(Scroller, Axis)> {
    let Some(Token::Function(name)) = cursor.peek() else { return None };
    if !name.eq_ignore_ascii_case("scroll") {
        return None;
    }
    cursor.next();
    let mut inner = cursor.block(&Token::CloseParen);
    inner.trim();
    let mut scroller = None;
    let mut own_axis = None;
    while !inner.is_empty() {
        if scroller.is_none()
            && let Some(found) = keyword(
                &mut inner,
                &[("nearest", Scroller::Nearest), ("root", Scroller::Root), ("self", Scroller::SelfBox)],
            )
        {
            scroller = Some(found);
        } else if own_axis.is_none()
            && let Some(found) = axis(&mut inner)
        {
            own_axis = Some(found);
        } else {
            return None;
        }
        inner.skip_whitespace();
    }
    Some((scroller.unwrap_or_default(), own_axis.unwrap_or_default()))
}

fn inset_one(cursor: &mut Cursor) -> Option<Inset<Length>> {
    if keyword(cursor, &[("auto", ())]).is_some() {
        return Some(Inset::Auto);
    }
    length(cursor).map(Inset::Offset)
}

fn inset_pair(cursor: &mut Cursor) -> Option<[Inset<Length>; 2]> {
    let first = inset_one(cursor)?;
    let before = *cursor;
    cursor.skip_whitespace();
    match inset_one(cursor) {
        Some(second) => Some([first, second]),
        None => {
            *cursor = before;
            Some([first.clone(), first])
        }
    }
}

fn view_function(cursor: &mut Cursor) -> Option<ViewFunction<Length>> {
    let Some(Token::Function(name)) = cursor.peek() else { return None };
    if !name.eq_ignore_ascii_case("view") {
        return None;
    }
    cursor.next();
    let mut inner = cursor.block(&Token::CloseParen);
    inner.trim();
    let mut own_axis = None;
    let mut insets = None;
    while !inner.is_empty() {
        if own_axis.is_none()
            && let Some(found) = axis(&mut inner)
        {
            own_axis = Some(found);
        } else if insets.is_none() {
            insets = Some(inset_pair(&mut inner)?);
        } else {
            return None;
        }
        inner.skip_whitespace();
    }
    let [start, end] = insets.unwrap_or([Inset::Auto, Inset::Auto]);
    Some(ViewFunction { axis: own_axis.unwrap_or_default(), start, end })
}

fn timeline(cursor: &mut Cursor) -> Option<Timeline<Length>> {
    if let Some(value) = keyword(cursor, &[("auto", Timeline::Auto), ("none", Timeline::None)]) {
        return Some(value);
    }
    if let Some(name) = dashed(cursor) {
        return Some(Timeline::Named(name));
    }
    if let Some((scroller, own_axis)) = scroll_function(cursor) {
        return Some(Timeline::Scroll { scroller, axis: own_axis });
    }
    view_function(cursor).map(Timeline::View)
}

fn range_bound(cursor: &mut Cursor, default_percent: f32) -> Option<RangeBound<Length>> {
    if keyword(cursor, &[("normal", ())]).is_some() {
        return Some(RangeBound::Normal);
    }
    let before = *cursor;
    if let Some(name) = keyword(cursor, &RANGE_NAMES) {
        let after = *cursor;
        cursor.skip_whitespace();
        let offset = match length(cursor) {
            Some(offset) => offset,
            None => {
                *cursor = after;
                Length::Percent(default_percent)
            }
        };
        return Some(RangeBound::Named { name, offset });
    }
    *cursor = before;
    length(cursor).map(RangeBound::Offset)
}

fn range_start(cursor: &mut Cursor) -> Option<RangeBound<Length>> {
    range_bound(cursor, 0.0)
}

fn range_end(cursor: &mut Cursor) -> Option<RangeBound<Length>> {
    range_bound(cursor, 100.0)
}

fn scope(cursor: Cursor) -> Option<TimelineScope> {
    let mut cursor = cursor;
    cursor.trim();
    if keyword(&mut cursor, &[("none", ())]).is_some() {
        cursor.skip_whitespace();
        return cursor.is_empty().then_some(TimelineScope::None);
    }
    if keyword(&mut cursor, &[("all", ())]).is_some() {
        cursor.skip_whitespace();
        return cursor.is_empty().then_some(TimelineScope::All);
    }
    list(cursor, dashed).map(TimelineScope::Names)
}

/// A longhand property in here, as specified.
pub(crate) fn longhand(cursor: Cursor, part: MotionPart) -> Option<Value> {
    use MotionPart as P;
    let values = match part {
        P::Timeline => MotionValues::Timelines(list(cursor, timeline)?),
        P::RangeStart => MotionValues::Ranges(list(cursor, range_start)?),
        P::RangeEnd => MotionValues::Ranges(list(cursor, range_end)?),
        P::ScrollName | P::ViewName => MotionValues::Names(list(cursor, name_or_none)?),
        P::ScrollAxis | P::ViewAxis => MotionValues::Axes(list(cursor, axis)?),
        P::ViewInset => MotionValues::Insets(list(cursor, inset_pair)?),
        P::Scope => MotionValues::Scopes(scope(cursor)?),
        _ => return None,
    };
    Some(Value::Motion(values.into()))
}

/// `scroll-timeline: <name> <axis>?#`
pub(crate) fn scroll_timeline(cursor: Cursor) -> Option<Vec<(Longhand, Value)>> {
    let mut names = Vec::new();
    let mut axes = Vec::new();
    for mut item in cursor.split_commas() {
        item.trim();
        let name = name_or_none(&mut item)?;
        item.skip_whitespace();
        let own_axis = if item.is_empty() {
            Axis::Block
        } else {
            let found = axis(&mut item)?;
            item.skip_whitespace();
            if !item.is_empty() {
                return None;
            }
            found
        };
        names.push(name);
        axes.push(own_axis);
    }
    Some(vec![
        (Longhand::Motion(MotionPart::ScrollName), Value::Motion(MotionValues::Names(names).into())),
        (Longhand::Motion(MotionPart::ScrollAxis), Value::Motion(MotionValues::Axes(axes).into())),
    ])
}

/// `view-timeline: <name> <axis>? <inset>?#`
pub(crate) fn view_timeline(cursor: Cursor) -> Option<Vec<(Longhand, Value)>> {
    let mut names = Vec::new();
    let mut axes = Vec::new();
    let mut insets = Vec::new();
    for mut item in cursor.split_commas() {
        item.trim();
        let name = name_or_none(&mut item)?;
        let (mut own_axis, mut own_insets) = (None, None);
        item.skip_whitespace();
        while !item.is_empty() {
            if own_axis.is_none()
                && let Some(found) = axis(&mut item)
            {
                own_axis = Some(found);
            } else if own_insets.is_none() {
                own_insets = Some(inset_pair(&mut item)?);
            } else {
                return None;
            }
            item.skip_whitespace();
        }
        names.push(name);
        axes.push(own_axis.unwrap_or_default());
        insets.push(own_insets.unwrap_or([Inset::Auto, Inset::Auto]));
    }
    Some(vec![
        (Longhand::Motion(MotionPart::ViewName), Value::Motion(MotionValues::Names(names).into())),
        (Longhand::Motion(MotionPart::ViewAxis), Value::Motion(MotionValues::Axes(axes).into())),
        (Longhand::Motion(MotionPart::ViewInset), Value::Motion(MotionValues::Insets(insets).into())),
    ])
}

/// `animation-range: <start> <end>?#`
pub(crate) fn animation_range(cursor: Cursor) -> Option<Vec<(Longhand, Value)>> {
    let mut starts = Vec::new();
    let mut ends = Vec::new();
    for mut item in cursor.split_commas() {
        item.trim();
        let start = range_bound(&mut item, 0.0)?;
        item.skip_whitespace();
        let end = if item.is_empty() {
            match &start {
                RangeBound::Named { name, .. } => {
                    RangeBound::Named { name: *name, offset: Length::Percent(100.0) }
                }
                _ => RangeBound::Normal,
            }
        } else {
            let end = range_bound(&mut item, 100.0)?;
            item.skip_whitespace();
            if !item.is_empty() {
                return None;
            }
            end
        };
        starts.push(start);
        ends.push(end);
    }
    Some(vec![
        (Longhand::Motion(MotionPart::RangeStart), Value::Motion(MotionValues::Ranges(starts).into())),
        (Longhand::Motion(MotionPart::RangeEnd), Value::Motion(MotionValues::Ranges(ends).into())),
    ])
}
