//! Boxes that are placed next to others:
//! <https://drafts.csswg.org/css-anchor-position/>

use super::position_try::{self, Hides, MostSpace, Tries};
use super::property::{Value, keyword, length};
use super::{Length, LengthPercentage, WritingMode};
use crate::cascade::ComputedStyle;
use crate::syntax::{Cursor, Token};
use std::rc::Rc;

/// How text runs somewhere.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Flow {
    pub writing: WritingMode,
    pub rtl: bool,
}

impl Flow {
    /// Whether it starts at the right, and at the bottom.
    pub fn ends(self) -> [bool; 2] {
        let line = self.writing.side(if self.rtl { 1 } else { 3 });
        let starts = [line, self.writing.side(0)];
        [starts.contains(&1), starts.contains(&2)]
    }
}

/// The properties about anchors.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AnchorPart {
    Name,
    Scope,
    /// `position-anchor`
    Default,
    /// `position-area`
    Area,
    /// `position-try-fallbacks`
    Tries,
    /// `position-try-order`
    Order,
    /// `position-visibility`
    Hides,
}

pub const PROPERTIES: [(&str, AnchorPart); 7] = [
    ("anchor-name", AnchorPart::Name),
    ("anchor-scope", AnchorPart::Scope),
    ("position-anchor", AnchorPart::Default),
    ("position-area", AnchorPart::Area),
    ("position-try-fallbacks", AnchorPart::Tries),
    ("position-try-order", AnchorPart::Order),
    ("position-visibility", AnchorPart::Hides),
];

pub type Names = Rc<[Rc<str>]>;

/// Which names inside of an element nobody outside of it finds.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum AnchorScope {
    #[default]
    None,
    All,
    Names(Names),
}

/// What a box is placed next to if nothing else is said.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum DefaultAnchor {
    /// `Auto` if there is an area, or else `None`.
    #[default]
    Normal,
    None,
    /// What the document knows to belong to the element.
    Auto,
    Name(Rc<str>),
    /// The same as for the element around it.
    Parent,
}

/// How deep in shadow trees the rules are that a style has something from.
/// Names only mean something to rules from the same tree.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Depths {
    pub names: u32,
    pub scope: u32,
    pub anchor: u32,
    pub functions: u32,
    pub tries: u32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct AnchorStyle {
    pub names: Option<Names>,
    pub scope: AnchorScope,
    pub anchor: DefaultAnchor,
    pub area: Option<PositionArea>,
    /// Whether a size or a place may have one of the functions in it.
    pub has_functions: bool,
    pub depths: Depths,
    pub tries: Tries,
    pub order: Option<MostSpace>,
    pub hides: Hides,
    /// The styles with the rules that the tries name, in the same order.
    pub options: Option<Rc<[Option<Rc<ComputedStyle>>]>>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum AnchorValue {
    Names(Option<Names>),
    Scope(AnchorScope),
    Default(DefaultAnchor),
    Area(Option<PositionArea>),
    Tries(Tries),
    Order(Option<MostSpace>),
    Hides(Hides),
}

impl AnchorStyle {
    pub fn set(&mut self, value: &AnchorValue) {
        match value {
            AnchorValue::Names(names) => self.names.clone_from(names),
            AnchorValue::Scope(scope) => self.scope.clone_from(scope),
            AnchorValue::Default(anchor) => self.anchor.clone_from(anchor),
            AnchorValue::Area(area) => self.area = *area,
            AnchorValue::Tries(tries) => self.tries.clone_from(tries),
            AnchorValue::Order(order) => self.order = *order,
            AnchorValue::Hides(hides) => self.hides = *hides,
        }
    }

    pub fn copy(&mut self, part: AnchorPart, from: &Self) {
        match part {
            AnchorPart::Name => self.names.clone_from(&from.names),
            AnchorPart::Scope => self.scope.clone_from(&from.scope),
            AnchorPart::Default => self.anchor.clone_from(&from.anchor),
            AnchorPart::Area => self.area = from.area,
            AnchorPart::Tries => self.tries.clone_from(&from.tries),
            AnchorPart::Order => self.order = from.order,
            AnchorPart::Hides => self.hides = from.hides,
        }
    }

    /// Whether the box can depend on where others are.
    pub fn is_placed(&self) -> bool {
        self.has_functions
            || self.area.is_some()
            || self.tries.is_some()
            || self.hides.when_too_large
            || !matches!(self.anchor, DefaultAnchor::Normal)
    }

    pub fn text(&self, part: AnchorPart) -> String {
        match part {
            AnchorPart::Name => self.names.as_ref().map_or_else(|| "none".to_owned(), list),
            AnchorPart::Scope => match &self.scope {
                AnchorScope::None => "none".to_owned(),
                AnchorScope::All => "all".to_owned(),
                AnchorScope::Names(names) => list(names),
            },
            AnchorPart::Default => match &self.anchor {
                DefaultAnchor::Normal => "normal".to_owned(),
                DefaultAnchor::None => "none".to_owned(),
                DefaultAnchor::Auto => "auto".to_owned(),
                DefaultAnchor::Parent => "match-parent".to_owned(),
                DefaultAnchor::Name(name) => identifier(name),
            },
            AnchorPart::Area => self.area.map_or_else(|| "none".to_owned(), PositionArea::text),
            AnchorPart::Tries => position_try::tries_text(&self.tries),
            AnchorPart::Order => position_try::order_text(self.order),
            AnchorPart::Hides => self.hides.text(),
        }
    }
}

pub(super) fn identifier(name: &str) -> String {
    crate::cssom::write_tokens(&[Token::Ident(name.to_owned())])
}

fn list(names: &Names) -> String {
    names.iter().map(|name| identifier(name)).collect::<Vec<_>>().join(", ")
}

/// A name that starts with two dashes.
pub(super) fn dashed(cursor: &mut Cursor) -> Option<Rc<str>> {
    let Some(Token::Ident(name)) = cursor.peek() else { return None };
    let name = name.strip_prefix("--").filter(|rest| !rest.is_empty()).map(|_| name.as_str().into());
    if name.is_some() {
        cursor.next();
    }
    name
}

fn names(cursor: &mut Cursor) -> Option<Names> {
    let mut names = vec![dashed(cursor)?];
    loop {
        let mut ahead = *cursor;
        ahead.skip_whitespace();
        if !ahead.eat(&Token::Comma) {
            return Some(names.into());
        }
        ahead.skip_whitespace();
        names.push(dashed(&mut ahead)?);
        *cursor = ahead;
    }
}

pub fn longhand(cursor: &mut Cursor, part: AnchorPart) -> Option<Value> {
    let is_none = keyword(cursor, &[("none", ())]).is_some();
    let value = match part {
        AnchorPart::Name if is_none => AnchorValue::Names(None),
        AnchorPart::Name => AnchorValue::Names(Some(names(cursor)?)),
        AnchorPart::Scope if is_none => AnchorValue::Scope(AnchorScope::None),
        AnchorPart::Scope => AnchorValue::Scope(match keyword(cursor, &[("all", ())]) {
            Some(()) => AnchorScope::All,
            None => AnchorScope::Names(names(cursor)?),
        }),
        AnchorPart::Default if is_none => AnchorValue::Default(DefaultAnchor::None),
        AnchorPart::Default => AnchorValue::Default(
            keyword(
                cursor,
                &[
                    ("normal", DefaultAnchor::Normal),
                    ("auto", DefaultAnchor::Auto),
                    ("match-parent", DefaultAnchor::Parent),
                ],
            )
            .or_else(|| dashed(cursor).map(DefaultAnchor::Name))?,
        ),
        AnchorPart::Area if is_none => AnchorValue::Area(None),
        AnchorPart::Area => AnchorValue::Area(Some(PositionArea::parse(cursor)?.0)),
        AnchorPart::Tries if is_none => AnchorValue::Tries(None),
        AnchorPart::Tries => AnchorValue::Tries(position_try::tries(cursor)?),
        AnchorPart::Order | AnchorPart::Hides if is_none => return None,
        AnchorPart::Order => AnchorValue::Order(position_try::order(cursor)?),
        AnchorPart::Hides => AnchorValue::Hides(Hides::parse(cursor)?),
    };
    Some(Value::Anchor(value.into()))
}

/// Which of the three rows or columns around an anchor something takes up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Track {
    Start,
    End,
    SpanStart,
    SpanEnd,
    Center,
    All,
}

impl Track {
    /// The same for those who start at the other end.
    pub fn reversed(self) -> Self {
        match self {
            Self::Start => Self::End,
            Self::End => Self::Start,
            Self::SpanStart => Self::SpanEnd,
            Self::SpanEnd => Self::SpanStart,
            same => same,
        }
    }

    fn spans(self) -> bool {
        matches!(self, Self::SpanStart | Self::SpanEnd)
    }
}

/// What says where something starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Base {
    /// The page, which starts at the top left.
    Page,
    /// The containing block.
    Flow,
    /// The box itself.
    Own,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Axis {
    X,
    Y,
    Block,
    Inline,
    Any,
}

/// A word of `position-area`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Word {
    axis: Axis,
    base: Base,
    track: Track,
}

impl Word {
    const ALL: Self = Self { axis: Axis::Any, base: Base::Flow, track: Track::All };

    fn parse(word: &str) -> Option<Self> {
        let word = word.to_ascii_lowercase();
        match word.as_str() {
            "center" => return Some(Self { track: Track::Center, ..Self::ALL }),
            "span-all" => return Some(Self::ALL),
            _ => {}
        }
        let (spans, rest) = word.strip_prefix("span-").map_or((false, &*word), |rest| (true, rest));
        let track = |is_end: bool| match (spans, is_end) {
            (true, true) => Track::SpanEnd,
            (true, false) => Track::SpanStart,
            (false, true) => Track::End,
            (false, false) => Track::Start,
        };
        let side = |axis, is_end| Some(Self { axis, base: Base::Page, track: track(is_end) });
        match rest {
            "left" => return side(Axis::X, false),
            "right" => return side(Axis::X, true),
            "top" => return side(Axis::Y, false),
            "bottom" => return side(Axis::Y, true),
            _ => {}
        }
        let (base, rest) = rest.strip_prefix("self-").map_or((Base::Flow, rest), |rest| (Base::Own, rest));
        let axes = [("x-", Axis::X), ("y-", Axis::Y), ("block-", Axis::Block), ("inline-", Axis::Inline)];
        let axis = axes.iter().find_map(|(name, axis)| Some((*axis, rest.strip_prefix(name)?)));
        let (axis, end) = axis.unwrap_or((Axis::Any, rest));
        let is_end = match end {
            "start" => false,
            "end" => true,
            _ => return None,
        };
        Some(Self { axis, base, track: track(is_end) })
    }

    /// Whether this goes with any axis and any base.
    fn is_neutral(self) -> bool {
        matches!(self.track, Track::Center | Track::All)
    }

    fn text(self) -> String {
        let is_end = matches!(self.track, Track::End | Track::SpanEnd);
        let end = match (self.track, self.base, self.axis) {
            (Track::Center, ..) => return "center".to_owned(),
            (Track::All, ..) => return "span-all".to_owned(),
            (_, Base::Page, Axis::X) => ["left", "right"][usize::from(is_end)],
            (_, Base::Page, _) => ["top", "bottom"][usize::from(is_end)],
            _ => ["start", "end"][usize::from(is_end)],
        };
        let span = if self.track.spans() { "span-" } else { "" };
        let own = if self.base == Base::Own { "self-" } else { "" };
        let axis = match self.axis {
            _ if self.base == Base::Page => "",
            Axis::X => "x-",
            Axis::Y => "y-",
            Axis::Block => "block-",
            Axis::Inline => "inline-",
            Axis::Any => "",
        };
        format!("{span}{own}{axis}{end}")
    }
}

/// A part of the area around an anchor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PositionArea {
    /// Whether this is about rows and columns, and not about blocks and lines.
    pub is_physical: bool,
    /// From left to right, or in the direction of blocks.
    pub first: (Base, Track),
    pub second: (Base, Track),
}

impl PositionArea {
    /// Reads one or two words, which also come in their usual order.
    pub(super) fn parse(cursor: &mut Cursor) -> Option<(Self, Vec<Word>)> {
        let mut words = Vec::new();
        while let Some(Token::Ident(word)) = cursor.peek() {
            words.push(Word::parse(word).filter(|_| words.len() < 2)?);
            cursor.next();
            cursor.skip_whitespace();
        }
        let first = *words.first()?;
        let second = match words.get(1) {
            Some(second) => *second,
            None if first.axis == Axis::Any => first,
            None => Word::ALL,
        };
        let is_right = match (first.axis, second.axis) {
            (Axis::X, Axis::Y) | (Axis::Y, Axis::X) => true,
            (Axis::Block, Axis::Inline) | (Axis::Inline, Axis::Block) => first.base == second.base,
            (Axis::Any, Axis::Any) => first.is_neutral() || second.is_neutral() || first.base == second.base,
            (Axis::Any, _) => first.is_neutral(),
            (_, Axis::Any) => second.is_neutral(),
            _ => false,
        };
        if !is_right {
            return None;
        }
        let is_swapped =
            matches!(first.axis, Axis::Y | Axis::Inline) || matches!(second.axis, Axis::X | Axis::Block);
        let [first, second] = if is_swapped { [second, first] } else { [first, second] };
        let is_physical = [first.axis, second.axis].iter().any(|axis| matches!(axis, Axis::X | Axis::Y));
        let area =
            Self { is_physical, first: (first.base, first.track), second: (second.base, second.track) };
        let mut words = vec![first, second];
        if first == second {
            words.pop();
        } else if [first, second].iter().any(|word| word.axis != Axis::Any) {
            words.retain(|word| word.track != Track::All);
        }
        Some((area, words))
    }

    pub(super) fn text(self) -> String {
        // One word that says its axis is enough if the other axis is taken up.
        let is_whole = |(_, track)| track == Track::All;
        let is_side = |(_, track)| !matches!(track, Track::All | Track::Center);
        let is_short =
            is_whole(self.first) && is_side(self.second) || is_side(self.first) && is_whole(self.second);
        let axes = match (self.is_physical, is_short) {
            (true, _) => [Axis::X, Axis::Y],
            (false, true) => [Axis::Block, Axis::Inline],
            (false, false) => [Axis::Any; 2],
        };
        let word = |(base, track), axis| Word { axis, base, track };
        let mut words = vec![word(self.first, axes[0]).text(), word(self.second, axes[1]).text()];
        if words[0] == words[1] {
            words.pop();
        } else if self.is_physical || is_short {
            words.retain(|word| word != "span-all");
        }
        words.join(" ")
    }

    /// The columns and the rows as they are on the page.
    pub fn tracks(self, around: Flow, own: Flow) -> [Track; 2] {
        let on_page = |(base, track): (Base, Track), axis: usize| {
            let starts = match base {
                Base::Page => [false; 2],
                Base::Flow => around.ends(),
                Base::Own => own.ends(),
            };
            if starts[axis] { track.reversed() } else { track }
        };
        // For blocks and lines, which axis that is depends on who says so.
        let flow = if [self.first.0, self.second.0].contains(&Base::Own) { own } else { around };
        if self.is_physical || flow.writing.is_vertical() {
            [on_page(self.first, 0), on_page(self.second, 1)]
        } else {
            [on_page(self.second, 0), on_page(self.first, 1)]
        }
    }
}

/// A value of `position-area` that somebody wrote, in its usual form.
pub fn area_text(value: &str) -> Option<String> {
    let tokens = crate::syntax::tokenize(value);
    let (_, words) = PositionArea::parse(&mut Cursor::new(&tokens))?;
    Some(words.into_iter().map(Word::text).collect::<Vec<_>>().join(" "))
}

/// Which line of an anchor `anchor()` is about.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AnchorSide {
    Inside,
    Outside,
    /// Clockwise from the top.
    Side(u8),
    /// How much of the anchor is before it.
    Part(f32, Base),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnchorLength {
    Width,
    Height,
    Block(Base),
    Inline(Base),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AnchorAsk {
    Place(AnchorSide),
    /// The one that the property is about if there is none.
    Size(Option<AnchorLength>),
}

/// `anchor()` or `anchor-size()`
#[derive(Clone, Debug, PartialEq)]
pub struct AnchorFunction {
    pub name: Option<Rc<str>>,
    pub ask: AnchorAsk,
    pub fallback: Option<Length>,
}

impl AnchorFunction {
    /// Reads what is in the parentheses.
    pub(super) fn parse(name: &str, mut body: Cursor) -> Option<Self> {
        let is_size = name == "anchor-size";
        let (mut name, mut ask) = (None, None);
        body.trim();
        if matches!(body.peek(), Some(Token::Comma)) {
            return None;
        }
        while !body.is_empty() && !matches!(body.peek(), Some(Token::Comma)) {
            if name.is_none()
                && let Some(found) = dashed(&mut body)
            {
                name = Some(found);
            } else if ask.is_none() {
                ask = Some(if is_size { size(&mut body)? } else { AnchorAsk::Place(side(&mut body)?) });
            } else {
                return None;
            }
            body.skip_whitespace();
        }
        let has_fallback = !body.is_empty();
        let mut fallback = None;
        if has_fallback {
            body.next();
            body.skip_whitespace();
            fallback = Some(length(&mut body)?);
            body.skip_whitespace();
        }
        let ask = ask.or(is_size.then_some(AnchorAsk::Size(None)))?;
        body.is_empty().then_some(Self { name, ask, fallback })
    }

    /// The same for something this many times as large.
    pub fn zoomed(&self, by: f32) -> Self {
        self.with_fallback(|fallback| match fallback {
            Length::Px(px) => Length::Px(px * by),
            Length::Calc(calc) => Length::Calc(calc.zoomed(by).into()),
            other => other.clone(),
        })
    }

    /// The same with another value for when there is no anchor.
    pub fn with_fallback(&self, change: impl Fn(&Length) -> Length) -> Self {
        Self { name: self.name.clone(), ask: self.ask, fallback: self.fallback.as_ref().map(change) }
    }
}

fn side(cursor: &mut Cursor) -> Option<AnchorSide> {
    let words = [
        ("inside", AnchorSide::Inside),
        ("outside", AnchorSide::Outside),
        ("top", AnchorSide::Side(0)),
        ("right", AnchorSide::Side(1)),
        ("bottom", AnchorSide::Side(2)),
        ("left", AnchorSide::Side(3)),
        ("start", AnchorSide::Part(0.0, Base::Flow)),
        ("center", AnchorSide::Part(0.5, Base::Flow)),
        ("end", AnchorSide::Part(1.0, Base::Flow)),
        ("self-start", AnchorSide::Part(0.0, Base::Own)),
        ("self-end", AnchorSide::Part(1.0, Base::Own)),
    ];
    keyword(cursor, &words).or_else(|| {
        let percentage = match length(cursor)? {
            Length::Percent(percent) => percent,
            Length::Calc(calc) if calc.is_percentage() => calc.evaluate(&|leaf| match leaf {
                Length::Percent(percent) => *percent,
                _ => 0.0,
            }),
            _ => return None,
        };
        Some(AnchorSide::Part(percentage / 100.0, Base::Flow))
    })
}

fn size(cursor: &mut Cursor) -> Option<AnchorAsk> {
    let words = [
        ("width", AnchorLength::Width),
        ("height", AnchorLength::Height),
        ("block", AnchorLength::Block(Base::Flow)),
        ("inline", AnchorLength::Inline(Base::Flow)),
        ("self-block", AnchorLength::Block(Base::Own)),
        ("self-inline", AnchorLength::Inline(Base::Own)),
    ];
    keyword(cursor, &words).map(|length| AnchorAsk::Size(Some(length)))
}

/// Puts names in front in the functions, and gives zeros their unit.
pub(crate) fn order_functions(tokens: &mut Vec<Token>) {
    let mut next = 0;
    // They can get shorter.
    while next < tokens.len() {
        let at = next;
        next += 1;
        let is_ours = |token: &Token| matches!(token, Token::Function(name) if matches!(&**name, "anchor" | "anchor-size"));
        if !is_ours(&tokens[at]) {
            continue;
        }
        let body = Cursor::new(&tokens[at + 1..]).block(&Token::CloseParen).tokens().len();
        let mut cursor = Cursor::new(&tokens[at + 1..=at + body]);
        let mut words = cursor.take_until(|token| *token == Token::Comma);
        let length = words.tokens().len();
        words.trim();
        let is_name = |token: &Token| matches!(token, Token::Ident(name) if name.starts_with("--"));
        let mut words = words.tokens().to_vec();
        if words.last().is_some_and(is_name) && words.len() > 1 {
            words.rotate_right(1);
            words.pop_if(|token| *token == Token::Whitespace);
            words.insert(1, Token::Whitespace);
        }
        cursor.next();
        cursor.trim();
        if *cursor.tokens() == [Token::Number(0.0)] {
            let zero = Token::Dimension(0.0, "px".to_owned());
            words.extend([Token::Comma, Token::Whitespace, zero]);
            tokens.splice(at + 1..=at + body, words);
        } else {
            tokens.splice(at + 1..=at + length, words);
        }
    }
}

/// Whether a property can have the functions in these tokens.
pub fn may_have(name: &str, tokens: &[Token]) -> bool {
    let has = |own: &str| {
        tokens.iter().any(|token| matches!(token, Token::Function(name) if name.eq_ignore_ascii_case(own)))
    };
    let is_inset =
        matches!(name, "top" | "right" | "bottom" | "left") || name == "inset" || name.starts_with("inset-");
    let is_size = || {
        ["width", "height", "inline-size", "block-size"].iter().any(|size| {
            let start = name.strip_suffix(size);
            matches!(start, Some("" | "min-" | "max-"))
        })
    };
    let is_margin = || name == "margin" || name.starts_with("margin-") && name != "margin-trim";
    is_inset || !has("anchor") && (is_size() || is_margin() || !has("anchor-size"))
}

impl LengthPercentage {
    /// Whether this is about an anchor.
    pub fn has_anchor(&self) -> bool {
        matches!(self, Self::Calc(calc) if calc.has_anchor())
    }

    /// Replaces what is about anchors. `None` if there is something for which
    /// there is no replacement.
    pub fn anchored(&self, find: &impl Fn(&AnchorFunction) -> Option<f32>) -> Option<Self> {
        let Self::Calc(calc) = self else { return Some(self.clone()) };
        let is_missing = std::cell::Cell::new(false);
        let calc = calc.map(&|leaf| {
            replaced(leaf, find).unwrap_or_else(|| {
                is_missing.set(true);
                Length::Px(0.0)
            })
        });
        if is_missing.get() {
            return None;
        }
        if calc.is_percentage() {
            let percent = |leaf: &Length| if let Length::Percent(percent) = leaf { *percent } else { 0.0 };
            return Some(Self::Percent(calc.evaluate(&percent)));
        }
        let calc = Self::Calc(calc.into());
        Some(if calc.has_percentage() { calc } else { Self::Px(calc.resolve(0.0)) })
    }
}

fn replaced(leaf: &Length, find: &impl Fn(&AnchorFunction) -> Option<f32>) -> Option<Length> {
    let Length::Anchor(function) = leaf else { return Some(leaf.clone()) };
    if let Some(found) = find(function) {
        return Some(Length::Px(found));
    }
    Some(match function.fallback.as_ref()? {
        Length::Calc(calc) => match LengthPercentage::Calc(calc.clone()).anchored(find)? {
            LengthPercentage::Px(n) => Length::Px(n),
            LengthPercentage::Percent(n) => Length::Percent(n),
            LengthPercentage::Calc(calc) => Length::Calc(calc),
        },
        other => replaced(other, find)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syntax::tokenize;

    fn area(css: &str) -> Option<PositionArea> {
        let tokens = tokenize(css);
        let mut cursor = Cursor::new(&tokens);
        PositionArea::parse(&mut cursor).filter(|_| cursor.is_empty()).map(|(area, _)| area)
    }

    #[test]
    fn areas_have_an_order() {
        for (css, written, computed) in [
            ("top left", "left top", "left top"),
            ("span-all top", "top", "top"),
            ("center left", "left center", "left center"),
            ("center", "center", "center"),
            ("inline-end block-start", "block-start inline-end", "start end"),
            ("block-start", "block-start", "block-start"),
            ("start start", "start", "start"),
            ("span-self-x-end span-y-start", "span-self-x-end span-y-start", "span-self-x-end span-y-start"),
        ] {
            assert_eq!(area_text(css).as_deref(), Some(written));
            assert_eq!(area(css).unwrap().text(), computed);
        }
        for css in [
            "",
            "left left",
            "left start",
            "start self-start",
            "block-start self-inline-end",
            "x",
            "top left top",
        ] {
            assert_eq!(area(css), None, "{css}");
        }
    }

    #[test]
    fn functions_start_with_names() {
        for (css, written) in [
            ("anchor(inside --Foo)", "anchor(--Foo inside)"),
            ("anchor(  left   --a , anchor(top --b, 0) )", "anchor(--a left, anchor(--b top, 0px))"),
            ("calc(1px + anchor(left))", "calc(1px + anchor(left))"),
        ] {
            assert_eq!(crate::cssom::value_text("left", css).as_deref(), Some(written));
        }
        for css in ["anchor()", "anchor(, 1px)", "anchor(left right)", "anchor-size(top)"] {
            assert_eq!(crate::cssom::value_text("left", css), None, "{css}");
        }
        assert!(crate::cssom::value_text("width", "anchor(left)").is_none());
    }

    #[test]
    fn areas_follow_the_text() {
        let flow = |writing, rtl| Flow { writing, rtl };
        let tracks =
            |css: &str, around| area(css).unwrap().tracks(around, flow(WritingMode::HorizontalTb, false));
        let rtl = flow(WritingMode::HorizontalTb, true);
        assert_eq!(tracks("start end", rtl), [Track::Start, Track::Start]);
        assert_eq!(tracks("x-start top", rtl), [Track::End, Track::Start]);
        assert_eq!(tracks("self-start span-self-end", rtl), [Track::SpanEnd, Track::Start]);
        let vertical = flow(WritingMode::VerticalRl, false);
        assert_eq!(tracks("start end", vertical), [Track::End, Track::End]);
    }
}
