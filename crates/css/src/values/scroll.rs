//! How boxes scroll: <https://drafts.csswg.org/css-overscroll-1/>,
//! <https://drafts.csswg.org/css-scroll-snap-1/>,
//! <https://drafts.csswg.org/css-scrollbars-1/>,
//! <https://drafts.csswg.org/css-scroll-anchoring-1/> and `scroll-behavior`.

use super::property::{Longhand, Value, color, keyword, length, non_negative, simple_length};
use super::{Color, Length, LengthPercentage};
use crate::cascade::Edges;
use crate::syntax::{Cursor, Token, tokenize};
use std::rc::Rc;

/// The properties here. Sides count from the top, clockwise. This has one byte,
/// so that a [`Longhand`] has only two.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ScrollPart {
    OverscrollX,
    OverscrollY,
    Behavior,
    BarWidth,
    BarColor,
    Gutter,
    MarginTop,
    MarginRight,
    MarginBottom,
    MarginLeft,
    PaddingTop,
    PaddingRight,
    PaddingBottom,
    PaddingLeft,
    SnapType,
    SnapAlign,
    SnapStop,
    Anchor,
    /// Whether all scrollbars, the one on the side, the one at the bottom, or the
    /// arrows of a number are hidden. Only `::-webkit-scrollbar` and the like say it.
    NoBars,
    NoBarDown,
    NoBarAcross,
    NoSteps,
}

impl ScrollPart {
    const OVERSCROLL: [Self; 2] = [Self::OverscrollX, Self::OverscrollY];
    const MARGIN: [Self; 4] = [Self::MarginTop, Self::MarginRight, Self::MarginBottom, Self::MarginLeft];
    const PADDING: [Self; 4] = [Self::PaddingTop, Self::PaddingRight, Self::PaddingBottom, Self::PaddingLeft];

    /// The side of a margin.
    pub fn margin(self) -> Option<u8> {
        (self as u8).checked_sub(Self::MarginTop as u8).filter(|side| *side < 4)
    }

    pub fn padding(self) -> Option<u8> {
        (self as u8).checked_sub(Self::PaddingTop as u8).filter(|side| *side < 4)
    }

    /// Where this is among the hidden parts of a style.
    pub(crate) fn hidden(self) -> Option<usize> {
        (self as usize).checked_sub(Self::NoBars as usize)
    }

    /// Map logical sides and axes to the writing mode's physical ones.
    pub fn moved(self, to: impl Fn(u8) -> u8) -> Self {
        if matches!(self, Self::OverscrollX | Self::OverscrollY) && to(0) % 2 == 1 {
            return if self == Self::OverscrollX { Self::OverscrollY } else { Self::OverscrollX };
        }
        let sides = |all: [Self; 4], side: u8| all[usize::from(to(side) % 4)];
        let margin = self.margin().map(|side| sides(Self::MARGIN, side));
        margin.or_else(|| self.padding().map(|side| sides(Self::PADDING, side))).unwrap_or(self)
    }
}

/// What happens at the end of a box that is scrolled further.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Overscroll {
    #[default]
    Auto,
    /// The boxes around it stay where they are.
    Contain,
    None,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BarWidth {
    #[default]
    Auto,
    Thin,
    None,
}

/// Room for scrollbars that are not over the content.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Gutter {
    pub stable: bool,
    pub both: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SnapType {
    pub axis: SnapAxis,
    pub is_mandatory: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnapAxis {
    X,
    Y,
    Block,
    Inline,
    Both,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnapAlign {
    Start,
    Center,
    End,
}

/// A value that only properties in here have.
#[derive(Clone, Debug, PartialEq)]
pub enum ScrollValue {
    Overscroll(Overscroll),
    BarWidth(BarWidth),
    /// Those of the thumb and the track, or `None` for `auto`.
    BarColor(Option<Rc<[Value; 2]>>),
    Gutter(Gutter),
    SnapType(Option<SnapType>),
    /// In the block and the inline direction.
    SnapAlign([Option<SnapAlign>; 2]),
}

/// All of these but `scrollbar-color`, which is inherited.
#[derive(Clone, Debug, PartialEq)]
pub struct ScrollStyle {
    pub marker_group: super::ScrollMarkerGroup,
    pub overscroll: [Overscroll; 2],
    pub is_smooth: bool,
    pub bar_width: BarWidth,
    pub gutter: Gutter,
    /// Always in pixels.
    pub margin: Edges<LengthPercentage>,
    /// `auto` is zero.
    pub padding: Edges<Option<LengthPercentage>>,
    pub snap_type: Option<SnapType>,
    pub snap_align: [Option<SnapAlign>; 2],
    /// Whether nothing may scroll past this at once.
    pub snap_always: bool,
    /// Whether this may be what stays in place when something above changes.
    pub can_anchor: bool,
}

impl Default for ScrollStyle {
    fn default() -> Self {
        Self {
            marker_group: super::ScrollMarkerGroup::default(),
            overscroll: Default::default(),
            is_smooth: false,
            bar_width: BarWidth::Auto,
            gutter: Gutter::default(),
            margin: Edges::all(LengthPercentage::ZERO),
            padding: Edges::all(None),
            snap_type: None,
            snap_align: [None; 2],
            snap_always: false,
            can_anchor: true,
        }
    }
}

const SIDES: [&str; 4] = ["top", "right", "bottom", "left"];

/// Finds the properties that a name stands for. Names are physical ones.
pub(crate) fn longhands(name: &str) -> Option<Vec<ScrollPart>> {
    let sides = |rest: &str, all: [ScrollPart; 4]| match rest {
        "" => Some(all.into()),
        "-inline" => Some(vec![all[3], all[1]]),
        "-block" => Some(vec![all[0], all[2]]),
        rest => {
            let side = rest.strip_prefix('-')?;
            SIDES.iter().position(|s| *s == side).map(|side| vec![all[side]])
        }
    };
    Some(match name {
        "overflow-anchor" => vec![ScrollPart::Anchor],
        "overscroll-behavior" => ScrollPart::OVERSCROLL.into(),
        "overscroll-behavior-x" | "overscroll-behavior-inline" => vec![ScrollPart::OverscrollX],
        "overscroll-behavior-y" | "overscroll-behavior-block" => vec![ScrollPart::OverscrollY],
        "scroll-behavior" => vec![ScrollPart::Behavior],
        "scroll-snap-type" => vec![ScrollPart::SnapType],
        "scroll-snap-align" => vec![ScrollPart::SnapAlign],
        "scroll-snap-stop" => vec![ScrollPart::SnapStop],
        "scrollbar-width" => vec![ScrollPart::BarWidth],
        "scrollbar-color" => vec![ScrollPart::BarColor],
        "scrollbar-gutter" => vec![ScrollPart::Gutter],
        _ => {
            if let Some(rest) = name.strip_prefix("scroll-margin") {
                return sides(rest, ScrollPart::MARGIN);
            }
            return sides(name.strip_prefix("scroll-padding")?, ScrollPart::PADDING);
        }
    })
}

type Shorthand = Option<Vec<(Longhand, Value)>>;

/// Parses a shorthand, or returns `None` if the name is not one.
pub(crate) fn shorthand(name: &str, cursor: Cursor) -> Option<Shorthand> {
    let parse: fn(&mut Cursor) -> Option<Value> = match name {
        "scroll-margin" | "scroll-margin-inline" | "scroll-margin-block" => margin,
        "scroll-padding" | "scroll-padding-inline" | "scroll-padding-block" => padding,
        "overscroll-behavior" => overscroll,
        _ => return None,
    };
    let targets = longhands(name)?;
    Some(
        repeated(cursor, targets.len(), parse)
            .map(|values| targets.into_iter().map(Longhand::Scroll).zip(values).collect()),
    )
}

/// Values for two or four sides, of which the last ones can be left out.
fn repeated<T: Clone>(
    mut cursor: Cursor,
    count: usize,
    parse: fn(&mut Cursor) -> Option<T>,
) -> Option<Vec<T>> {
    let mut values = Vec::new();
    while !cursor.is_empty() {
        if values.len() == count {
            return None;
        }
        values.push(parse(&mut cursor)?);
        cursor.skip_whitespace();
    }
    for at in values.len()..count {
        // The left side is like the right one, and the bottom like the top.
        let like = at.saturating_sub(2);
        values.push(values.get(like)?.clone());
    }
    Some(values)
}

/// The offsets an intersection observer applies to a root or a scrollport.
/// <https://w3c.github.io/IntersectionObserver/#parse-a-margin>
pub struct ObserverMargin([LengthPercentage; 4]);

impl ObserverMargin {
    pub fn parse(text: &str) -> Option<Self> {
        let tokens = tokenize(text);
        let mut cursor = Cursor::new(&tokens);
        cursor.skip_whitespace();
        if cursor.is_empty() {
            return Some(Self([const { LengthPercentage::ZERO }; 4]));
        }
        let sides = repeated(cursor, 4, |cursor| {
            // A dimension or a percentage, even for zero. Relative units need
            // an element, which the observer does not have at construction.
            if !matches!(cursor.peek(), Some(Token::Dimension(..) | Token::Percentage(_))) {
                return None;
            }
            match simple_length(cursor)? {
                Length::Px(n) => Some(LengthPercentage::Px(n.trunc())),
                Length::Percent(n) => Some(LengthPercentage::Percent(n)),
                _ => None,
            }
        })?;
        Some(Self(sides.try_into().ok()?))
    }

    pub fn text(&self) -> String {
        self.0.each_ref().map(crate::cssom::length_text).join(" ")
    }

    /// Resolve against the original clip, before any offsets have been applied.
    pub fn resolve(&self, [width, height]: [f64; 2], zoom: f64) -> [f64; 4] {
        let basis = [height, width, height, width];
        std::array::from_fn(|i| match &self.0[i] {
            LengthPercentage::Px(px) => f64::from(*px) * zoom,
            side => f64::from(side.resolve(basis[i] as f32)),
        })
    }
}

fn margin(cursor: &mut Cursor) -> Option<Value> {
    length(cursor).filter(|length| !has_percentage(length)).map(Value::Length)
}

pub(super) fn has_percentage(length: &Length) -> bool {
    match length {
        Length::Percent(_) => true,
        Length::Calc(calc) => calc.has_percentage(),
        _ => false,
    }
}

fn padding(cursor: &mut Cursor) -> Option<Value> {
    keyword(cursor, &[("auto", Value::Auto)]).or_else(|| non_negative(cursor))
}

fn overscroll(cursor: &mut Cursor) -> Option<Value> {
    use Overscroll::{Auto, Contain, None};
    // Without an indicator at the end, `chain` is all that `auto` does.
    let value = keyword(cursor, &[("auto", Auto), ("contain", Contain), ("none", None)])?;
    Some(Value::Scroll(ScrollValue::Overscroll(value)))
}

/// Parses the start of a value for one property.
pub(crate) fn single(cursor: &mut Cursor, part: ScrollPart) -> Option<Value> {
    let flag =
        |cursor: &mut Cursor, off, on| keyword(cursor, &[(off, Value::Flag(false)), (on, Value::Flag(true))]);
    Some(match part {
        ScrollPart::OverscrollX | ScrollPart::OverscrollY => overscroll(cursor)?,
        ScrollPart::Behavior => flag(cursor, "auto", "smooth")?,
        ScrollPart::SnapStop => flag(cursor, "normal", "always")?,
        ScrollPart::Anchor => flag(cursor, "none", "auto")?,
        ScrollPart::BarWidth => {
            let widths = [("auto", BarWidth::Auto), ("thin", BarWidth::Thin), ("none", BarWidth::None)];
            Value::Scroll(ScrollValue::BarWidth(keyword(cursor, &widths)?))
        }
        ScrollPart::BarColor => {
            if keyword(cursor, &[("auto", ())]).is_some() {
                return Some(Value::Scroll(ScrollValue::BarColor(None)));
            }
            let thumb = color(cursor)?;
            cursor.skip_whitespace();
            let track = color(cursor)?;
            Value::Scroll(ScrollValue::BarColor(Some([thumb, track].into())))
        }
        ScrollPart::Gutter => {
            if keyword(cursor, &[("auto", ())]).is_some() {
                return Some(Value::Scroll(ScrollValue::Gutter(Gutter::default())));
            }
            let (mut stable, mut both) = (false, false);
            while !cursor.is_empty() {
                let is_both = keyword(cursor, &[("stable", false), ("both-edges", true)])?;
                let seen = if is_both { &mut both } else { &mut stable };
                if std::mem::replace(seen, true) {
                    return None;
                }
                cursor.skip_whitespace();
            }
            if !stable {
                return None;
            }
            Value::Scroll(ScrollValue::Gutter(Gutter { stable, both }))
        }
        ScrollPart::SnapType => {
            if keyword(cursor, &[("none", ())]).is_some() {
                return Some(Value::Scroll(ScrollValue::SnapType(None)));
            }
            use SnapAxis::{Block, Both, Inline, X, Y};
            let axes = [("x", X), ("y", Y), ("block", Block), ("inline", Inline), ("both", Both)];
            let axis = keyword(cursor, &axes)?;
            cursor.skip_whitespace();
            let strictness = keyword(cursor, &[("mandatory", true), ("proximity", false)]);
            let is_mandatory = strictness.unwrap_or(false);
            Value::Scroll(ScrollValue::SnapType(Some(SnapType { axis, is_mandatory })))
        }
        ScrollPart::SnapAlign => {
            let align = |cursor: &mut Cursor| {
                let names = [
                    ("none", None),
                    ("start", Some(SnapAlign::Start)),
                    ("center", Some(SnapAlign::Center)),
                    ("end", Some(SnapAlign::End)),
                ];
                keyword(cursor, &names)
            };
            let block = align(cursor)?;
            cursor.skip_whitespace();
            let inline = if cursor.is_empty() { block } else { align(cursor)? };
            Value::Scroll(ScrollValue::SnapAlign([block, inline]))
        }
        _ if part.margin().is_some() => margin(cursor)?,
        _ => padding(cursor)?,
    })
}

impl ScrollStyle {
    /// `length` resolves everything but percentages.
    pub(crate) fn set(
        &mut self,
        part: ScrollPart,
        value: &Value,
        length: &dyn Fn(&Length) -> LengthPercentage,
    ) {
        match (part, value) {
            (ScrollPart::Behavior, Value::Flag(on)) => self.is_smooth = *on,
            (ScrollPart::SnapStop, Value::Flag(on)) => self.snap_always = *on,
            (ScrollPart::Anchor, Value::Flag(on)) => self.can_anchor = *on,
            (_, Value::Length(given)) if let Some(side) = part.margin() => {
                *self.margin.side(side) = length(given)
            }
            (_, Value::Length(given)) if let Some(side) = part.padding() => {
                // Only a calculation can be less than nothing.
                *self.padding.side(side) = Some(match length(given) {
                    LengthPercentage::Px(n) => LengthPercentage::Px(n.max(0.0)),
                    other => other,
                });
            }
            (_, Value::Auto) if let Some(side) = part.padding() => *self.padding.side(side) = None,
            (_, Value::Scroll(ScrollValue::Overscroll(value))) => {
                self.overscroll[usize::from(part == ScrollPart::OverscrollY)] = *value;
            }
            (_, Value::Scroll(ScrollValue::BarWidth(width))) => self.bar_width = *width,
            (_, Value::Scroll(ScrollValue::Gutter(gutter))) => self.gutter = *gutter,
            (_, Value::Scroll(ScrollValue::SnapType(kind))) => self.snap_type = *kind,
            (_, Value::Scroll(ScrollValue::SnapAlign(align))) => self.snap_align = *align,
            _ => debug_assert!(false, "{part:?} cannot be {value:?}"),
        }
    }

    pub(crate) fn copy(&mut self, part: ScrollPart, from: &Self) {
        match part {
            ScrollPart::OverscrollX => self.overscroll[0] = from.overscroll[0],
            ScrollPart::OverscrollY => self.overscroll[1] = from.overscroll[1],
            ScrollPart::Behavior => self.is_smooth = from.is_smooth,
            ScrollPart::BarWidth => self.bar_width = from.bar_width,
            ScrollPart::BarColor => {}
            ScrollPart::Gutter => self.gutter = from.gutter,
            ScrollPart::SnapType => self.snap_type = from.snap_type,
            ScrollPart::SnapAlign => self.snap_align = from.snap_align,
            ScrollPart::SnapStop => self.snap_always = from.snap_always,
            ScrollPart::Anchor => self.can_anchor = from.can_anchor,
            _ => {
                if let Some(side) = part.margin() {
                    *self.margin.side(side) = from.margin.get(side).clone();
                } else if let Some(side) = part.padding() {
                    *self.padding.side(side) = from.padding.get(side).clone();
                }
            }
        }
    }

    /// The value of a property as scripts see it. `length` and `four` write
    /// lengths, and shorthands for the four sides.
    pub(crate) fn text(
        &self,
        name: &str,
        color: Option<&[Color; 2]>,
        length: &dyn Fn(&LengthPercentage) -> String,
        four: &dyn Fn([String; 4]) -> String,
    ) -> Option<String> {
        let one = |part: ScrollPart| match part {
            ScrollPart::OverscrollX | ScrollPart::OverscrollY => {
                match self.overscroll[usize::from(part == ScrollPart::OverscrollY)] {
                    Overscroll::Auto => "auto",
                    Overscroll::Contain => "contain",
                    Overscroll::None => "none",
                }
                .to_owned()
            }
            ScrollPart::Behavior => if self.is_smooth { "smooth" } else { "auto" }.to_owned(),
            ScrollPart::BarWidth => match self.bar_width {
                BarWidth::Auto => "auto",
                BarWidth::Thin => "thin",
                BarWidth::None => "none",
            }
            .to_owned(),
            ScrollPart::BarColor => color
                .map_or_else(|| "auto".to_owned(), |colors| colors.map(crate::cssom::color_text).join(" ")),
            ScrollPart::Gutter => match (self.gutter.stable, self.gutter.both) {
                (false, _) => "auto",
                (true, false) => "stable",
                (true, true) => "stable both-edges",
            }
            .to_owned(),
            ScrollPart::SnapType => self.snap_type.map_or_else(
                || "none".to_owned(),
                |SnapType { axis, is_mandatory }| {
                    let axis = match axis {
                        SnapAxis::X => "x",
                        SnapAxis::Y => "y",
                        SnapAxis::Block => "block",
                        SnapAxis::Inline => "inline",
                        SnapAxis::Both => "both",
                    };
                    // `proximity` goes without saying.
                    format!("{axis}{}", if is_mandatory { " mandatory" } else { "" })
                },
            ),
            ScrollPart::SnapAlign => {
                let [block, inline] = self.snap_align.map(|align| match align {
                    None => "none",
                    Some(SnapAlign::Start) => "start",
                    Some(SnapAlign::Center) => "center",
                    Some(SnapAlign::End) => "end",
                });
                if block == inline { block.to_owned() } else { format!("{block} {inline}") }
            }
            ScrollPart::SnapStop => if self.snap_always { "always" } else { "normal" }.to_owned(),
            ScrollPart::Anchor => if self.can_anchor { "auto" } else { "none" }.to_owned(),
            _ => match part.margin() {
                Some(side) => length(self.margin.get(side)),
                None => {
                    let side = part.padding().and_then(|side| self.padding.get(side).as_ref());
                    side.map_or_else(|| "auto".to_owned(), length)
                }
            },
        };
        let texts: Vec<String> = longhands(name)?.into_iter().map(one).collect();
        Some(match <[String; 4]>::try_from(texts) {
            Ok(sides) => four(sides),
            Err(mut texts) => {
                texts.dedup();
                texts.join(" ")
            }
        })
    }
}
