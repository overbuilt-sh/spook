//! What animations follow other than time:
//! <https://drafts.csswg.org/scroll-animations-1/>

use super::property::{keyword, length};
use super::{Length, LengthPercentage, calc, mix};
use crate::cssom::write_calculated;
use crate::syntax::{Cursor, Token};
use std::cell::Cell;
use std::rc::Rc;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Axis {
    #[default]
    Block,
    Inline,
    X,
    Y,
}

/// Which box around an element `scroll()` is about.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Scroller {
    #[default]
    Nearest,
    Root,
    Own,
}

pub const AXES: [(&str, Axis); 4] =
    [("block", Axis::Block), ("inline", Axis::Inline), ("x", Axis::X), ("y", Axis::Y)];
pub const SCROLLERS: [(&str, Scroller); 3] =
    [("nearest", Scroller::Nearest), ("root", Scroller::Root), ("self", Scroller::Own)];

/// A part of the way of a box through the one that scrolls it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RangeName {
    Cover,
    Contain,
    Entry,
    Exit,
    EntryCrossing,
    ExitCrossing,
    /// All that the box around it scrolls.
    Scroll,
}

pub const RANGES: [(&str, RangeName); 7] = [
    ("cover", RangeName::Cover),
    ("contain", RangeName::Contain),
    ("entry", RangeName::Entry),
    ("exit", RangeName::Exit),
    ("entry-crossing", RangeName::EntryCrossing),
    ("exit-crossing", RangeName::ExitCrossing),
    ("scroll", RangeName::Scroll),
];

/// A length or percentage, which remembers how it was written until an element
/// gives it a meaning.
#[derive(Clone, Debug, PartialEq)]
pub struct Extent {
    length: Length,
    written: Option<Rc<str>>,
}

impl Extent {
    pub const fn percent(percent: f32) -> Self {
        Self { length: Length::Percent(percent), written: None }
    }

    fn parse(cursor: &mut Cursor) -> Option<Self> {
        let start = *cursor;
        let length = length(cursor)?;
        let used = start.tokens().len() - cursor.tokens().len();
        let tokens = &start.tokens()[..used];
        let is_plain = match tokens {
            [Token::Dimension(_, unit)] => unit == "px",
            [_] => true,
            _ => false,
        };
        let written = (!is_plain).then(|| write_calculated(tokens).into());
        Some(Self { length, written })
    }

    /// The same without how it was written, unless it depends on an element.
    fn absolute(&self) -> Option<Self> {
        let is_absolute = match &self.length {
            Length::Px(_) | Length::Percent(_) => true,
            Length::Calc(calc) => calc.is_absolute(),
            _ => false,
        };
        is_absolute.then(|| self.computed().into())
    }

    /// The length once nothing but percentages is left to resolve.
    pub fn computed(&self) -> LengthPercentage {
        match &self.length {
            Length::Px(px) => LengthPercentage::Px(*px),
            Length::Percent(percent) => LengthPercentage::Percent(*percent),
            Length::Calc(calc) => LengthPercentage::Calc(calc.clone()),
            _ => LengthPercentage::ZERO,
        }
    }

    fn compute(&self, length: &dyn Fn(&Length) -> LengthPercentage) -> Self {
        length(&self.length).into()
    }

    pub(crate) fn zoom(&mut self, by: f32) {
        *self = self.computed().zoomed(by).into();
    }

    pub fn text(&self) -> String {
        match &self.written {
            Some(written) => written.to_string(),
            None => crate::cssom::length_percentage_text(&self.computed()),
        }
    }

    fn is_percent(&self, percent: f32) -> bool {
        *self == Self::percent(percent)
    }
}

impl From<LengthPercentage> for Extent {
    fn from(length: LengthPercentage) -> Self {
        let length = match length {
            LengthPercentage::Px(px) => Length::Px(px),
            LengthPercentage::Percent(percent) => Length::Percent(percent),
            LengthPercentage::Calc(calc) => Length::Calc(calc),
        };
        // A sum of nothing but percentages is one.
        let length = match mix::sum(&Self { length: length.clone(), written: None }.computed()) {
            Some([0.0, percent]) if matches!(length, Length::Calc(_)) => Length::Percent(percent),
            _ => length,
        };
        Self { length, written: None }
    }
}

/// How far inside of the edges a box is in view, at the start and at the end.
/// `None` is `auto`.
pub type Inset = [Option<Extent>; 2];

/// What makes an animation go on.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Timeline {
    /// The time of the document.
    #[default]
    Auto,
    None,
    Named(Rc<str>),
    Scroll(Scroller, Axis),
    View(Axis, Inset),
}

/// One end of the part of a timeline that an animation takes.
#[derive(Clone, Debug, PartialEq)]
pub struct RangePoint {
    /// Which part `offset` is in, if not the whole.
    pub name: Option<RangeName>,
    pub offset: Extent,
}

impl RangePoint {
    /// Whether a keyframe can be there, which only percentages of a part say.
    pub fn is_for_keyframes(&self) -> bool {
        self.name.is_some() && matches!(self.offset.length, Length::Percent(percent) if percent.is_finite())
    }
}

/// `None` is `normal`.
pub type RangeEdge = Option<RangePoint>;

/// Which names of timelines nobody outside of an element can see.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Scope {
    #[default]
    None,
    All,
    Names(Rc<[Rc<str>]>),
}

impl Scope {
    pub fn covers(&self, name: &str) -> bool {
        match self {
            Self::None => false,
            Self::All => true,
            Self::Names(names) => names.iter().any(|own| **own == *name),
        }
    }
}

/// The timelines that an element makes for others.
#[derive(Clone, Debug, PartialEq)]
pub struct Declared {
    pub scroll_names: Vec<Option<Rc<str>>>,
    pub scroll_axes: Vec<Axis>,
    pub view_names: Vec<Option<Rc<str>>>,
    pub view_axes: Vec<Axis>,
    pub view_insets: Vec<Inset>,
    pub scope: Scope,
}

impl Default for Declared {
    fn default() -> Self {
        Self {
            scroll_names: vec![None],
            scroll_axes: vec![Axis::Block],
            view_names: vec![None],
            view_axes: vec![Axis::Block],
            view_insets: vec![[None, None]],
            scope: Scope::None,
        }
    }
}

impl Declared {
    /// What a name stands for in this element. Those of boxes that scroll win.
    pub fn find(&self, name: &str) -> Option<Timeline> {
        let last = |names: &[Option<Rc<str>>]| names.iter().rposition(|own| own.as_deref() == Some(name));
        if let Some(index) = last(&self.scroll_names) {
            let axis = super::motion::cycled(&self.scroll_axes, index).unwrap_or_default();
            return Some(Timeline::Scroll(Scroller::Own, axis));
        }
        let index = last(&self.view_names)?;
        let axis = super::motion::cycled(&self.view_axes, index).unwrap_or_default();
        let inset = super::motion::cycled(&self.view_insets, index).unwrap_or_default();
        Some(Timeline::View(axis, inset))
    }

    /// Whether there is any name to find.
    pub fn has_names(&self) -> bool {
        self.scroll_names.iter().chain(&self.view_names).any(Option::is_some)
    }
}

/// An identifier that starts with two dashes.
pub fn dashed(cursor: &mut Cursor) -> Option<Rc<str>> {
    let Token::Ident(name) = cursor.peek()? else { return None };
    let name = name.strip_prefix("--").is_some_and(|rest| !rest.is_empty()).then(|| name.as_str().into())?;
    cursor.next();
    Some(name)
}

/// `none`, or the name of a timeline.
pub fn name(cursor: &mut Cursor) -> Option<Option<Rc<str>>> {
    keyword(cursor, &[("none", None)]).or_else(|| dashed(cursor).map(Some))
}

/// The first of the two can stand for both.
pub fn inset(cursor: &mut Cursor) -> Option<Inset> {
    let side =
        |cursor: &mut Cursor| keyword(cursor, &[("auto", None)]).or_else(|| Extent::parse(cursor).map(Some));
    let start = side(cursor)?;
    let mut ahead = *cursor;
    ahead.skip_whitespace();
    let end = match side(&mut ahead) {
        Some(end) => {
            *cursor = ahead;
            end
        }
        None => start.clone(),
    };
    Some([start, end])
}

/// Reads both, in any order. Each can be left out.
pub fn axis_and_inset(cursor: &mut Cursor) -> Option<(Axis, Inset)> {
    let (mut axis, mut inset_found) = (None, None);
    cursor.skip_whitespace();
    while !cursor.is_empty() {
        if axis.is_none()
            && let Some(found) = keyword(cursor, &AXES)
        {
            axis = Some(found);
        } else if inset_found.is_none() {
            inset_found = Some(inset(cursor)?);
        } else {
            return None;
        }
        cursor.skip_whitespace();
    }
    Some((axis.unwrap_or_default(), inset_found.unwrap_or_default()))
}

pub fn timeline(cursor: &mut Cursor) -> Option<Timeline> {
    if let Some(word) = keyword(cursor, &[("auto", Timeline::Auto), ("none", Timeline::None)]) {
        return Some(word);
    }
    if let Some(name) = dashed(cursor) {
        return Some(Timeline::Named(name));
    }
    let Token::Function(function) = cursor.peek()? else { return None };
    let is_view = function.eq_ignore_ascii_case("view");
    if !is_view && !function.eq_ignore_ascii_case("scroll") {
        return None;
    }
    cursor.next();
    let mut inside = cursor.block(&Token::CloseParen);
    if is_view {
        let (axis, inset) = axis_and_inset(&mut inside)?;
        return Some(Timeline::View(axis, inset));
    }
    let (mut scroller, mut axis) = (None, None);
    inside.skip_whitespace();
    while !inside.is_empty() {
        if axis.is_none()
            && let Some(found) = keyword(&mut inside, &AXES)
        {
            axis = Some(found);
        } else if scroller.is_none() {
            scroller = Some(keyword(&mut inside, &SCROLLERS)?);
        } else {
            return None;
        }
        inside.skip_whitespace();
    }
    Some(Timeline::Scroll(scroller.unwrap_or_default(), axis.unwrap_or_default()))
}

/// `usual` is the percentage of a part that is only named.
pub fn range_edge(cursor: &mut Cursor, usual: f32) -> Option<RangeEdge> {
    if keyword(cursor, &[("normal", ())]).is_some() {
        return Some(None);
    }
    let Some(name) = keyword(cursor, &RANGES) else {
        return Some(Some(RangePoint { name: None, offset: Extent::parse(cursor)? }));
    };
    let mut ahead = *cursor;
    ahead.skip_whitespace();
    let offset = match Extent::parse(&mut ahead) {
        Some(offset) => {
            *cursor = ahead;
            offset
        }
        None => Extent::percent(usual),
    };
    Some(Some(RangePoint { name: Some(name), offset }))
}

/// The start and the end of `animation-range` for one animation.
pub fn range(cursor: &mut Cursor) -> Option<[RangeEdge; 2]> {
    let start = range_edge(cursor, 0.0)?;
    cursor.skip_whitespace();
    if !cursor.is_empty() {
        return Some([start, range_edge(cursor, 100.0)?]);
    }
    let name = start.as_ref().and_then(|point| point.name);
    let end = name.map(|name| RangePoint { name: Some(name), offset: Extent::percent(100.0) });
    Some([start, end])
}

/// The place of a keyframe in a part of a timeline, which needs both a name and
/// a percentage: <https://drafts.csswg.org/scroll-animations-1/#named-range-keyframes>
pub fn keyframe_point(mut cursor: Cursor) -> Option<RangePoint> {
    cursor.trim();
    let point = range_edge(&mut cursor, f32::NAN)??;
    (cursor.is_empty() && point.is_for_keyframes()).then_some(point)
}

/// See [`keyframe_point`].
pub fn keyframe_point_of(text: &str) -> Option<RangePoint> {
    keyframe_point(Cursor::new(&crate::typed::tokens_for_value(text)?))
}

pub fn keyframe_point_text(point: &RangePoint) -> String {
    // The percentage never goes without saying.
    range_edge_text(&Some(point.clone()), f32::NAN)
}

/// Reads all that a script says with something, where nothing may depend on an
/// element.
fn read_all<T>(text: &str, read: impl FnOnce(&mut Cursor) -> Option<T>) -> Option<T> {
    let tokens = crate::typed::tokens_for_value(text)?;
    let depends = Cell::new(false);
    let sign = |length: &Length| match length {
        Length::Px(px) => *px,
        Length::Calc(calc) if calc.is_absolute() => LengthPercentage::Calc(calc.clone()).resolve(1.0),
        _ => {
            depends.set(true);
            0.0
        }
    };
    let tokens = calc::with_signs(&tokens, &sign)?;
    if depends.get() {
        return None;
    }
    let mut cursor = Cursor::new(&tokens);
    cursor.trim();
    let found = read(&mut cursor)?;
    cursor.skip_whitespace();
    cursor.is_empty().then_some(found)
}

pub fn extent_of(text: &str) -> Option<Extent> {
    read_all(text, Extent::parse)?.absolute()
}

/// See [`range_edge`].
pub fn range_edge_of(text: &str, usual: f32) -> Option<RangeEdge> {
    let Some(mut point) = read_all(text, |cursor| range_edge(cursor, usual))? else { return Some(None) };
    point.offset = point.offset.absolute()?;
    Some(Some(point))
}

pub fn inset_of(text: &str) -> Option<Inset> {
    let mut found = read_all(text, inset)?;
    for side in found.iter_mut().flatten() {
        *side = side.absolute()?;
    }
    Some(found)
}

/// The same point for something this many times as large.
pub fn zoomed_edge(edge: &RangeEdge, by: f32) -> RangeEdge {
    edge.as_ref().map(|RangePoint { name, offset }| {
        let mut offset = offset.clone();
        if by != 1.0 {
            offset.zoom(by);
        }
        RangePoint { name: *name, offset }
    })
}

pub fn scope(mut cursor: Cursor) -> Option<Scope> {
    cursor.trim();
    let mut ahead = cursor;
    if let Some(word) = keyword(&mut ahead, &[("none", Scope::None), ("all", Scope::All)]) {
        return ahead.is_empty().then_some(word);
    }
    let one = |mut part: Cursor| {
        part.trim();
        dashed(&mut part).filter(|_| part.is_empty())
    };
    let names: Option<Vec<Rc<str>>> = cursor.split_commas().into_iter().map(one).collect();
    Some(Scope::Names(names?.into()))
}

fn word<T: PartialEq>(words: &[(&'static str, T)], value: &T) -> &'static str {
    words.iter().find(|(_, known)| known == value).map_or("", |(name, _)| name)
}

pub fn axis_text(axis: Axis) -> &'static str {
    word(&AXES, &axis)
}

pub fn range_name_text(name: RangeName) -> &'static str {
    word(&RANGES, &name)
}

/// Looks a part of a timeline up by its name.
pub fn range_name(text: &str) -> Option<RangeName> {
    RANGES.iter().find(|(name, _)| name.eq_ignore_ascii_case(text)).map(|(_, range)| *range)
}

pub fn inset_text([start, end]: &Inset) -> String {
    let side = |side: &Option<Extent>| side.as_ref().map_or_else(|| "auto".to_owned(), Extent::text);
    if start == end { side(start) } else { format!("{} {}", side(start), side(end)) }
}

/// What is not as usual, in the order of the grammar.
pub fn axis_and_inset_text(axis: Axis, inset: &Inset) -> Vec<String> {
    let mut words = Vec::new();
    if axis != Axis::Block {
        words.push(axis_text(axis).to_owned());
    }
    if *inset != [None, None] {
        words.push(inset_text(inset));
    }
    words
}

/// `name` writes identifiers.
pub fn timeline_text(timeline: &Timeline, name: fn(&str) -> String) -> String {
    match timeline {
        Timeline::Auto => "auto".to_owned(),
        Timeline::None => "none".to_owned(),
        Timeline::Named(own) => name(own),
        Timeline::Scroll(scroller, axis) => {
            let mut words = Vec::new();
            if *scroller != Scroller::Nearest {
                words.push(word(&SCROLLERS, scroller));
            }
            if *axis != Axis::Block {
                words.push(axis_text(*axis));
            }
            format!("scroll({})", words.join(" "))
        }
        Timeline::View(axis, inset) => format!("view({})", axis_and_inset_text(*axis, inset).join(" ")),
    }
}

/// `usual` is the percentage that goes without saying after a name.
pub fn range_edge_text(edge: &RangeEdge, usual: f32) -> String {
    match edge {
        None => "normal".to_owned(),
        Some(RangePoint { name: None, offset }) => offset.text(),
        Some(RangePoint { name: Some(name), offset }) if offset.is_percent(usual) => {
            range_name_text(*name).to_owned()
        }
        Some(RangePoint { name: Some(name), offset }) => {
            format!("{} {}", range_name_text(*name), offset.text())
        }
    }
}

pub fn range_text(start: &RangeEdge, end: &RangeEdge) -> String {
    let goes_without_saying = match (start, end) {
        (None, None) => true,
        (Some(start), None) => start.name.is_none(),
        (Some(start), Some(end)) => start.name == end.name && end.offset.is_percent(100.0),
        (None, Some(_)) => false,
    };
    let text = range_edge_text(start, 0.0);
    if goes_without_saying { text } else { format!("{text} {}", range_edge_text(end, 100.0)) }
}

fn compute_inset(inset: &mut Inset, length: &dyn Fn(&Length) -> LengthPercentage) {
    inset.iter_mut().flatten().for_each(|side| *side = side.compute(length));
}

/// Resolves everything but percentages in values for an element.
pub fn compute(values: &mut super::motion::MotionValues, length: &dyn Fn(&Length) -> LengthPercentage) {
    use super::motion::MotionValues;
    match values {
        MotionValues::Timelines(all) => {
            for timeline in all {
                if let Timeline::View(_, inset) = timeline {
                    compute_inset(inset, length);
                }
            }
        }
        MotionValues::Ranges(all) => {
            all.iter_mut().flatten().for_each(|point| point.offset = point.offset.compute(length));
        }
        MotionValues::Insets(all) => all.iter_mut().for_each(|inset| compute_inset(inset, length)),
        _ => {}
    }
}
