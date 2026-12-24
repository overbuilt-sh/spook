//! How boxes scroll: <https://drafts.csswg.org/css-overscroll-1/>,
//! <https://drafts.csswg.org/css-scroll-snap-1/>,
//! <https://drafts.csswg.org/css-scrollbars-1/>,
//! <https://drafts.csswg.org/css-scroll-anchoring-1/> and `scroll-behavior`.

use super::property::{Longhand, Value, color, keyword, length, non_negative};
use super::{Color, Length, LengthPercentage};
use crate::cascade::Edges;
use crate::syntax::Cursor;
use std::rc::Rc;

/// The properties here. Sides count from the top, clockwise.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ScrollPart {
    /// 0 is horizontal and 1 vertical.
    Overscroll(u8),
    Behavior,
    BarWidth,
    BarColor,
    Gutter,
    Margin(u8),
    Padding(u8),
    SnapType,
    SnapAlign,
    SnapStop,
    Anchor,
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
///
/// Known gap: anchoring, whose property has no name until it does something.
pub(crate) fn longhands(name: &str) -> Option<Vec<ScrollPart>> {
    let sides = |rest: &str, part: fn(u8) -> ScrollPart| match rest {
        "" => Some((0..4).map(part).collect()),
        "-inline" => Some(vec![part(3), part(1)]),
        "-block" => Some(vec![part(0), part(2)]),
        rest => {
            let side = rest.strip_prefix('-')?;
            SIDES.iter().position(|s| *s == side).map(|side| vec![part(side as u8)])
        }
    };
    Some(match name {
        "overscroll-behavior" => vec![ScrollPart::Overscroll(0), ScrollPart::Overscroll(1)],
        "overscroll-behavior-x" | "overscroll-behavior-inline" => vec![ScrollPart::Overscroll(0)],
        "overscroll-behavior-y" | "overscroll-behavior-block" => vec![ScrollPart::Overscroll(1)],
        "scroll-behavior" => vec![ScrollPart::Behavior],
        "scroll-snap-type" => vec![ScrollPart::SnapType],
        "scroll-snap-align" => vec![ScrollPart::SnapAlign],
        "scroll-snap-stop" => vec![ScrollPart::SnapStop],
        "scrollbar-width" => vec![ScrollPart::BarWidth],
        "scrollbar-color" => vec![ScrollPart::BarColor],
        "scrollbar-gutter" => vec![ScrollPart::Gutter],
        _ => {
            if let Some(rest) = name.strip_prefix("scroll-margin") {
                return sides(rest, ScrollPart::Margin);
            }
            return sides(name.strip_prefix("scroll-padding")?, ScrollPart::Padding);
        }
    })
}

type Shorthand = Option<Vec<(Longhand, Value)>>;

/// Parses a shorthand, or returns `None` if the name is not one.
pub(crate) fn shorthand(name: &str, cursor: Cursor) -> Option<Shorthand> {
    type Kind = (fn(u8) -> ScrollPart, fn(&mut Cursor) -> Option<Value>);
    let (part, parse): Kind = match name {
        "scroll-margin" | "scroll-margin-inline" | "scroll-margin-block" => (ScrollPart::Margin, margin),
        "scroll-padding" | "scroll-padding-inline" | "scroll-padding-block" => (ScrollPart::Padding, padding),
        "overscroll-behavior" => (ScrollPart::Overscroll, overscroll),
        _ => return None,
    };
    let targets = longhands(name)?;
    Some(repeated(cursor, targets.len(), parse).map(|values| {
        let order: Vec<Longhand> = match targets.len() {
            4 => (0..4).map(|side| Longhand::Scroll(part(side))).collect(),
            _ => targets.into_iter().map(Longhand::Scroll).collect(),
        };
        order.into_iter().zip(values).collect()
    }))
}

/// Values for two or four sides, of which the last ones can be left out.
fn repeated(mut cursor: Cursor, count: usize, parse: fn(&mut Cursor) -> Option<Value>) -> Option<Vec<Value>> {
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

fn margin(cursor: &mut Cursor) -> Option<Value> {
    length(cursor).filter(|length| !has_percentage(length)).map(Value::Length)
}

fn has_percentage(length: &Length) -> bool {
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
        ScrollPart::Overscroll(_) => overscroll(cursor)?,
        ScrollPart::Behavior => flag(cursor, "auto", "smooth")?,
        ScrollPart::SnapStop => flag(cursor, "normal", "always")?,
        ScrollPart::Anchor => flag(cursor, "none", "auto")?,
        ScrollPart::Margin(_) => margin(cursor)?,
        ScrollPart::Padding(_) => padding(cursor)?,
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
            (ScrollPart::Margin(side), Value::Length(given)) => *self.margin.side(side) = length(given),
            (ScrollPart::Padding(side), Value::Length(given)) => {
                *self.padding.side(side) = Some(length(given));
            }
            (ScrollPart::Padding(side), _) => *self.padding.side(side) = None,
            (ScrollPart::Overscroll(axis), Value::Scroll(ScrollValue::Overscroll(value))) => {
                self.overscroll[usize::from(axis)] = *value;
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
            ScrollPart::Overscroll(axis) => {
                self.overscroll[usize::from(axis)] = from.overscroll[usize::from(axis)];
            }
            ScrollPart::Behavior => self.is_smooth = from.is_smooth,
            ScrollPart::BarWidth => self.bar_width = from.bar_width,
            ScrollPart::BarColor => {}
            ScrollPart::Gutter => self.gutter = from.gutter,
            ScrollPart::Margin(side) => *self.margin.side(side) = from.margin.get(side).clone(),
            ScrollPart::Padding(side) => *self.padding.side(side) = from.padding.get(side).clone(),
            ScrollPart::SnapType => self.snap_type = from.snap_type,
            ScrollPart::SnapAlign => self.snap_align = from.snap_align,
            ScrollPart::SnapStop => self.snap_always = from.snap_always,
            ScrollPart::Anchor => self.can_anchor = from.can_anchor,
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
            ScrollPart::Overscroll(axis) => match self.overscroll[usize::from(axis)] {
                Overscroll::Auto => "auto",
                Overscroll::Contain => "contain",
                Overscroll::None => "none",
            }
            .to_owned(),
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
            ScrollPart::Margin(side) => length(self.margin.get(side)),
            ScrollPart::Padding(side) => {
                self.padding.get(side).as_ref().map_or_else(|| "auto".to_owned(), length)
            }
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
