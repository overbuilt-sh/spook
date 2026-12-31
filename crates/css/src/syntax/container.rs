//! What `@container` asks:
//! <https://drafts.csswg.org/css-conditional-5/#container-rule>

use super::condition::{Condition, eat_word};
use super::{Cursor, Token};
use crate::cascade::{has_counts, with_counts};
use crate::values::container::is_container_name;
use crate::values::position_try::Try;
use crate::values::registered::is_custom_name;
use crate::values::{Length, calc, image, motion, number};
use std::cmp::Ordering;
use std::rc::Rc;

/// What a query can find out about an element.
pub trait Container: OwnStyle {
    /// Whether the element has this name.
    fn is_named(&self, name: &str) -> bool;
    /// Whether its lines go from top to bottom.
    fn is_vertical(&self) -> bool;
    /// Whether it can be asked for its size along its lines and across them.
    fn has_size(&self) -> [bool; 2];
    fn is_anchored(&self) -> bool {
        false
    }
    fn fallback(&self) -> Option<&Try> {
        None
    }
    /// The width and height of its content area, if it has a box.
    fn size(&self) -> Option<[f32; 2]>;
    fn length(&self, length: &Length) -> f32;
    fn sibling_counts(&self) -> [usize; 2];
}

/// The element that a `style()` condition asks about, in `@container` or `if()`.
pub trait OwnStyle {
    fn is_set(&self, property: &str, value: Option<&[Token]>) -> bool;
    fn numeric(&self, value: &[Token]) -> Option<Numeric>;
}

/// Keep the dimension so that a length never compares equal to a number.
#[derive(Clone, Copy)]
pub enum Numeric {
    /// A plain `0`, which is a length as well.
    Zero,
    Number(f32),
    Pixels(f32),
    Share(f32),
    Radians(f32),
    Milliseconds(f64),
    /// Dots for each pixel.
    Density(f32),
}

impl Numeric {
    pub fn read(tokens: &[Token], pixels: impl FnOnce(&Length) -> f32) -> Option<Self> {
        let mut value = Cursor::new(tokens);
        value.trim();
        if matches!(value.tokens(), [Token::Number(n)] if *n == 0.0) {
            return Some(Self::Zero);
        }
        let mut ahead = value;
        if let Some(n) = number(&mut ahead) {
            return ahead.is_empty().then_some(Self::Number(n));
        }
        let readers: [fn(&mut Cursor) -> Option<Self>; 4] = [
            |value| image::angle(value).map(Self::Radians),
            |value| motion::time(value).map(Self::Milliseconds),
            |value| calc::parse_resolution(value).map(Self::Density),
            |value| calc::share(value).map(Self::Share),
        ];
        for read in readers {
            let mut ahead = value;
            if let Some(found) = read(&mut ahead).filter(|_| ahead.is_empty()) {
                return Some(found);
            }
        }
        let length = Length::without_percentages(&mut value)?;
        (value.is_empty() && !length.has_anchor()).then(|| Self::Pixels(pixels(&length)))
    }

    /// `None` if these are not the same kind of thing.
    fn compare(self, other: Self) -> Option<Ordering> {
        use Numeric::{Density, Milliseconds, Number, Pixels, Radians, Share, Zero};
        // Different units of the same value do not come to quite the same.
        let close = |a: f64, b: f64| {
            let is_same = (a - b).abs() <= 1e-6 * a.abs().max(b.abs());
            if is_same { Some(Ordering::Equal) } else { a.partial_cmp(&b) }
        };
        match (self, other) {
            (Zero, Zero) => Some(Ordering::Equal),
            (Zero, Number(b) | Pixels(b)) => 0.0_f32.partial_cmp(&b),
            (Number(a) | Pixels(a), Zero) => a.partial_cmp(&0.0),
            (Number(a), Number(b)) | (Pixels(a), Pixels(b)) | (Share(a), Share(b)) => a.partial_cmp(&b),
            (Radians(a), Radians(b)) | (Density(a), Density(b)) => close(a.into(), b.into()),
            (Milliseconds(a), Milliseconds(b)) => close(a, b),
            _ => None,
        }
    }
}

/// Says whether a container will do.
pub type Test<'a, C> = &'a dyn Fn(&C) -> bool;

/// One of these has to match.
#[derive(Clone, Debug, PartialEq)]
pub struct ContainerQueries(Vec<ContainerQuery>);

#[derive(Clone, Debug, PartialEq)]
struct ContainerQuery {
    name: Option<Rc<str>>,
    condition: Option<Condition<Feature>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Quantity {
    Width,
    Height,
    Inline,
    Block,
    AspectRatio,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Limit {
    Length(Length),
    Number(f32),
}

/// How a quantity compares to something.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Comparison {
    order: Option<Ordering>,
    or_equal: bool,
}

impl Comparison {
    const EQUAL: Self = Self { order: None, or_equal: true };
    const AT_LEAST: Self = Self { order: Some(Ordering::Greater), or_equal: true };
    const AT_MOST: Self = Self { order: Some(Ordering::Less), or_equal: true };

    /// The same with its sides swapped.
    fn turned(self) -> Self {
        Self { order: self.order.map(Ordering::reverse), ..self }
    }

    fn allows(self, a: f32, b: f32) -> bool {
        // Sizes are not known to more than this.
        let order = if (a - b).abs() < 1.0 / 128.0 { Some(Ordering::Equal) } else { a.partial_cmp(&b) };
        self.accepts(order)
    }

    fn accepts(self, order: Option<Ordering>) -> bool {
        match order {
            Some(Ordering::Equal) => self.or_equal,
            order => order.is_some() && order == self.order,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Feature {
    /// Whether the quantity is there at all.
    Some(Quantity),
    Range(Quantity, Vec<(Comparison, Limit)>),
    /// The axis is known before we select the container and count its siblings.
    Counted(Quantity, Rc<[Token]>),
    Landscape(bool),
    Anchored(Condition<Option<Try>>),
    /// `style(--name: value)`
    Style {
        property: Rc<str>,
        value: Option<Rc<[Token]>>,
    },
    /// Numeric operands can themselves be functions or custom properties.
    StyleRange(Rc<[Token]>, Vec<(Comparison, Rc<[Token]>)>),
    /// A condition in a `style()`.
    Styles(Box<Condition<Feature>>),
}

impl ContainerQueries {
    /// `None` if the rule is not valid.
    pub fn parse(mut cursor: Cursor) -> Option<Self> {
        cursor.trim();
        cursor.split_commas().into_iter().map(query).collect::<Option<Vec<_>>>().map(Self)
    }

    /// Whether any of these is true. `find` looks for the closest element
    /// around that will do.
    pub fn matches<C: Container>(&self, find: &dyn Fn(Test<C>) -> Option<C>) -> bool {
        self.0.iter().any(|query| {
            // Then there is no container, even if the rest would be true.
            if query.condition.as_ref().is_some_and(|condition| condition.has_unknown(&Feature::is_unknown)) {
                return false;
            }
            let found = find(&|container| query.is_about(container));
            found.is_some_and(|container| match &query.condition {
                Some(condition) => condition.decide(&|feature| feature.matches(&container)) == Some(true),
                None => true,
            })
        })
    }
}

impl ContainerQuery {
    fn is_about(&self, container: &impl Container) -> bool {
        if self.name.as_ref().is_some_and(|name| !container.is_named(name)) {
            return false;
        }
        let Some(condition) = &self.condition else { return true };
        let has = container.has_size();
        let is_vertical = container.is_vertical();
        condition.all(&|feature| {
            (!matches!(feature, Feature::Anchored(_)) || container.is_anchored())
                && feature.axes(is_vertical).into_iter().zip(has).all(|(asks, has)| has || !asks)
        })
    }
}

impl Feature {
    /// The answer for an element itself, which cannot be asked for its size.
    pub(crate) fn decide(&self, own: &dyn OwnStyle) -> Option<bool> {
        match self {
            Self::Style { property, value } => Some(own.is_set(property, value.as_deref())),
            Self::StyleRange(first, rest) => {
                // What cannot be compared does not match, but that is an answer.
                let mut left = own.numeric(first);
                Some(rest.iter().all(|(comparison, tokens)| {
                    let right = own.numeric(tokens);
                    let order = left.zip(right).and_then(|(left, right)| left.compare(right));
                    left = right;
                    comparison.accepts(order)
                }))
            }
            Self::Styles(condition) => condition.decide(&|feature| feature.decide(own)),
            _ => None,
        }
    }

    fn is_unknown(&self) -> bool {
        match self {
            Self::Styles(condition) => condition.has_unknown(&Self::is_unknown),
            Self::Anchored(condition) => condition.has_unknown(&|_| false),
            _ => false,
        }
    }

    /// Whether it asks for the size along the lines, and across them.
    fn axes(&self, is_vertical: bool) -> [bool; 2] {
        match self {
            Self::Some(quantity) | Self::Range(quantity, _) | Self::Counted(quantity, _) => match quantity {
                Quantity::Inline => [true, false],
                Quantity::Block => [false, true],
                Quantity::Width => [!is_vertical, is_vertical],
                Quantity::Height => [is_vertical, !is_vertical],
                Quantity::AspectRatio => [true; 2],
            },
            Self::Landscape(_) => [true; 2],
            Self::Style { .. } | Self::StyleRange(..) | Self::Styles(_) | Self::Anchored(_) => [false; 2],
        }
    }

    /// `None` if there is no answer.
    fn matches(&self, container: &impl Container) -> Option<bool> {
        let quantity = |quantity: Quantity| {
            let [width, height] = container.size()?;
            Some(match quantity {
                Quantity::Width => width,
                Quantity::Height => height,
                Quantity::Inline => {
                    if container.is_vertical() {
                        height
                    } else {
                        width
                    }
                }
                Quantity::Block => {
                    if container.is_vertical() {
                        width
                    } else {
                        height
                    }
                }
                Quantity::AspectRatio => width / height,
            })
        };
        Some(match self {
            Self::Anchored(condition) => {
                return condition.evaluate(&|wanted| container.fallback() == wanted.as_ref());
            }
            Self::Some(asked) => quantity(*asked)? != 0.0,
            Self::Counted(_, tokens) => {
                let tokens = with_counts(tokens, container.sibling_counts());
                return size_feature(Cursor::new(&tokens))?.matches(container);
            }
            Self::Range(asked, limits) => {
                let actual = quantity(*asked)?;
                limits.iter().all(|(comparison, limit)| {
                    let limit = match limit {
                        Limit::Length(length) => container.length(length),
                        Limit::Number(number) => *number,
                    };
                    comparison.allows(actual, limit)
                })
            }
            Self::Landscape(wanted) => {
                let [width, height] = container.size()?;
                (width > height) == *wanted
            }
            Self::Style { .. } | Self::StyleRange(..) | Self::Styles(_) => return self.decide(container),
        })
    }
}

fn query(mut cursor: Cursor) -> Option<ContainerQuery> {
    cursor.trim();
    let mut ahead = cursor;
    let name = match ahead.next()? {
        Token::Ident(name) if is_container_name(name) => {
            ahead.skip_whitespace();
            cursor = ahead;
            Some(name.as_str().into())
        }
        _ => None,
    };
    let condition = match cursor.is_empty() {
        true => None,
        false => Some(Condition::parse(cursor, &feature)?),
    };
    Some(ContainerQuery { name, condition })
}

fn feature(function: Option<&str>, mut cursor: Cursor) -> Option<Feature> {
    cursor.trim();
    match function {
        None if has_counts(cursor.tokens()) => {
            // Check syntax and units now; only the selected container can
            // provide the numbers for the actual comparison.
            let checked = with_counts(cursor.tokens(), [1; 2]);
            let Feature::Range(asked, _) = size_feature(Cursor::new(&checked))? else { return None };
            Some(Feature::Counted(asked, cursor.tokens().into()))
        }
        None => size_feature(cursor),
        Some(name) if name.eq_ignore_ascii_case("style") => style_query(cursor),
        Some(name) if name.eq_ignore_ascii_case("anchored") => {
            let query = fallback(None, cursor)
                .map(Condition::Test)
                .or_else(|| Condition::parse(cursor, &fallback))?;
            Some(Feature::Anchored(query))
        }
        Some(_) => None,
    }
}

fn fallback(function: Option<&str>, mut cursor: Cursor) -> Option<Option<Try>> {
    cursor.trim();
    if function.is_some() || !eat_word(&mut cursor, "fallback") || !cursor.eat(&Token::Colon) {
        return None;
    }
    cursor.trim();
    if eat_word(&mut cursor, "none") {
        return cursor.is_empty().then_some(None);
    }
    match Try::parse(cursor)? {
        option @ Try::Turned(..) => Some(Some(option)),
        // Position areas require physical axis resolution and wildcard matching.
        Try::Area(_) => None,
    }
}

/// What is in a `style()`.
pub(crate) fn style_query(mut cursor: Cursor) -> Option<Feature> {
    cursor.trim();
    style_feature(None, cursor).or_else(|| {
        Condition::parse(cursor, &style_feature).map(|condition| Feature::Styles(condition.into()))
    })
}

fn style_feature(function: Option<&str>, mut cursor: Cursor) -> Option<Feature> {
    if function.is_some() {
        return None;
    }
    cursor.trim();
    let start = cursor;
    let Some(Token::Ident(name)) = cursor.next() else { return style_range(start) };
    if !is_custom_name(name) {
        return None;
    }
    cursor.skip_whitespace();
    let value = match cursor.is_empty() {
        true => None,
        false if cursor.eat(&Token::Colon) => {
            cursor.trim();
            // Importance does not matter here.
            let mut value = cursor.take_until(|token| matches!(token, Token::Delim('!') | Token::Semicolon));
            let has_mark = cursor.eat(&Token::Delim('!'));
            cursor.trim();
            let is_important = has_mark && eat_word(&mut cursor, "important");
            if !cursor.is_empty() || has_mark && !is_important {
                return None;
            }
            value.trim();
            Some(value.tokens().into())
        }
        false => return style_range(start),
    };
    Some(Feature::Style { property: name.as_str().into(), value })
}

fn style_range(mut cursor: Cursor) -> Option<Feature> {
    let operand = |cursor: &mut Cursor| -> Option<Rc<[Token]>> {
        let mut value = cursor.take_until(|token| matches!(token, Token::Delim('<' | '=' | '>')));
        value.trim();
        let tokens = value.tokens();
        match value.next()? {
            // Other words than names of properties are valid, but no numbers.
            Token::Ident(_) | Token::Number(_) | Token::Percentage(_) | Token::Dimension(..) => {}
            Token::Function(_) => _ = value.block(&Token::CloseParen),
            _ => return None,
        }
        value.is_empty().then(|| tokens.into())
    };
    let first = operand(&mut cursor)?;
    let op = comparison(&mut cursor)?;
    let mut rest = vec![(op, operand(&mut cursor)?)];
    if !cursor.is_empty() {
        let second = comparison(&mut cursor)?;
        if op.order.is_none() || op.order != second.order {
            return None;
        }
        rest.push((second, operand(&mut cursor)?));
    }
    cursor.is_empty().then_some(Feature::StyleRange(first, rest))
}

fn quantity(name: &str) -> Option<Quantity> {
    Some(match name.to_ascii_lowercase().as_str() {
        "width" => Quantity::Width,
        "height" => Quantity::Height,
        "inline-size" => Quantity::Inline,
        "block-size" => Quantity::Block,
        "aspect-ratio" => Quantity::AspectRatio,
        _ => return None,
    })
}

fn size_feature(cursor: Cursor) -> Option<Feature> {
    let mut ahead = cursor;
    if let Some(Token::Ident(name)) = ahead.next() {
        let name = name.to_ascii_lowercase();
        ahead.skip_whitespace();
        if ahead.is_empty() {
            return match name.as_str() {
                // One of its values is always right.
                "orientation" => Some(Feature::Some(Quantity::AspectRatio)),
                name => quantity(name).map(Feature::Some),
            };
        }
        if ahead.eat(&Token::Colon) {
            ahead.skip_whitespace();
            if name == "orientation" {
                let is_landscape = eat_word(&mut ahead, "landscape");
                let is_known = is_landscape || eat_word(&mut ahead, "portrait");
                return (is_known && ahead.is_empty()).then_some(Feature::Landscape(is_landscape));
            }
            let (comparison, base) = match (name.strip_prefix("min-"), name.strip_prefix("max-")) {
                (Some(base), _) => (Comparison::AT_LEAST, base),
                (_, Some(base)) => (Comparison::AT_MOST, base),
                _ => (Comparison::EQUAL, name.as_str()),
            };
            let quantity = quantity(base)?;
            let limit = limit(quantity, &mut ahead)?;
            return ahead.is_empty().then(|| Feature::Range(quantity, vec![(comparison, limit)]));
        }
    }
    range(cursor)
}

/// `(width >= 600px)` and `(400px < width <= 700px)`.
fn range(mut cursor: Cursor) -> Option<Feature> {
    let asked = cursor.tokens().iter().find_map(|token| match token {
        Token::Ident(name) => quantity(name),
        _ => None,
    })?;
    let mut limits = Vec::new();
    if !matches!(cursor.peek(), Some(Token::Ident(_))) {
        let limit = limit(asked, &mut cursor)?;
        limits.push((comparison(&mut cursor)?.turned(), limit));
    }
    let Some(Token::Ident(name)) = cursor.next() else { return None };
    quantity(name)?;
    cursor.skip_whitespace();
    if !cursor.is_empty() {
        let comparison = comparison(&mut cursor)?;
        limits.push((comparison, limit(asked, &mut cursor)?));
    }
    // Two have to be about both ends of a range.
    let is_range = match limits.as_slice() {
        [(first, _), (second, _)] => first.order.is_some() && first.turned().order == second.order,
        limits => !limits.is_empty(),
    };
    (is_range && cursor.is_empty()).then_some(Feature::Range(asked, limits))
}

/// Reads a value and the space after it.
fn limit(quantity: Quantity, cursor: &mut Cursor) -> Option<Limit> {
    let limit = match quantity {
        Quantity::AspectRatio => Limit::Number(ratio(cursor)?),
        _ => Limit::Length(Length::without_percentages(cursor)?),
    };
    cursor.skip_whitespace();
    Some(limit)
}

fn ratio(cursor: &mut Cursor) -> Option<f32> {
    let width = crate::values::number(cursor).filter(|width| *width >= 0.0)?;
    cursor.skip_whitespace();
    if !cursor.eat(&Token::Delim('/')) {
        return Some(width);
    }
    cursor.skip_whitespace();
    Some(width / crate::values::number(cursor).filter(|height| *height >= 0.0)?)
}

fn comparison(cursor: &mut Cursor) -> Option<Comparison> {
    let Token::Delim(sign) = cursor.next()? else { return None };
    let order = match sign {
        '<' => Some(Ordering::Less),
        '>' => Some(Ordering::Greater),
        '=' => None,
        _ => return None,
    };
    let or_equal = order.is_none() || cursor.eat(&Token::Delim('='));
    cursor.skip_whitespace();
    Some(Comparison { order, or_equal })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syntax::tokenize;

    /// Something 200 by 100 pixels with a font size of 10.
    struct Box {
        has: [bool; 2],
        vertical: bool,
    }

    impl Container for Box {
        fn is_named(&self, name: &str) -> bool {
            name == "card"
        }
        fn is_vertical(&self) -> bool {
            self.vertical
        }
        fn has_size(&self) -> [bool; 2] {
            self.has
        }
        fn size(&self) -> Option<[f32; 2]> {
            Some([200.0, 100.0])
        }
        fn sibling_counts(&self) -> [usize; 2] {
            [2, 3]
        }
        fn length(&self, length: &Length) -> f32 {
            match length {
                Length::Px(n) => *n,
                Length::Em(n) => n * 10.0,
                Length::Calc(calc) => calc.evaluate(&|leaf| self.length(leaf)),
                _ => 0.0,
            }
        }
    }

    impl OwnStyle for Box {
        fn is_set(&self, property: &str, value: Option<&[Token]>) -> bool {
            property == "--a" && value.is_none_or(|value| value == tokenize("1"))
        }
        fn numeric(&self, value: &[Token]) -> Option<Numeric> {
            Numeric::read(value, |length| self.length(length))
        }
    }

    fn parse(query: &str) -> Option<ContainerQueries> {
        ContainerQueries::parse(Cursor::new(&tokenize(query)))
    }

    fn asks(query: &str, has: [bool; 2], vertical: bool) -> bool {
        let find = |wanted: &dyn Fn(&Box) -> bool| Some(Box { has, vertical }).filter(|found| wanted(found));
        parse(query).expect(query).matches(&find)
    }

    #[test]
    fn sizes_and_names() {
        let is = |query: &str| asks(query, [true; 2], false);
        for query in [
            "(width)",
            "(min-width: 200px)",
            "(WIDTH <= 20em)",
            "(100px < width <= 200px)",
            "(300px > inline-size > 10px)",
            "card (height = 100px)",
            "card",
            "(min-aspect-ratio: 3/2)",
            "(orientation: landscape)",
            "not (width < 200px)",
            "(width < 0px) or (height)",
            "(width < 0px), card",
            "(color), card",
        ] {
            assert!(is(query), "{query}");
        }
        for query in [
            "(width > 200px)",
            "other",
            "other (width)",
            "(color)",
            "not (color)",
            "(width) or (color)",
            "not foo(a)",
        ] {
            assert!(!is(query), "{query}");
        }
    }

    #[test]
    fn only_containers_with_the_right_axes_answer() {
        let line = [true, false];
        assert!(asks("(width > 1px)", line, false));
        assert!(!asks("(height > 1px)", line, false));
        assert!(!asks("(width > 1px)", line, true));
        assert!(asks("(inline-size = 100px)", line, true));
        assert!(!asks("(width > 1px) or (height > 1px)", line, false));
    }

    #[test]
    fn sibling_queries_require_the_right_axis_and_dimension() {
        let line = [true, false];
        let query = "(width = calc(100px * sibling-index()))";
        assert!(asks(query, line, false));
        assert!(!asks(query, line, true));
        assert!(asks("(min-inline-size: calc(3em * sibling-count()))", line, true));
        assert!(asks("(aspect-ratio = sibling-index())", [true; 2], false));
        assert!(!asks("not (width: sibling-count())", line, false));
        assert!(!asks("not (width = calc(2px * sibling-index(1)))", line, false));
        assert!(!asks("style(1 = 1px)", line, false));
        assert!(!asks("style(1 < 2 > 1)", line, false));
    }

    #[test]
    fn styles() {
        let is = |query: &str| asks(query, [false; 2], false);
        assert!(is("style(--a: 1)") && is("style(--a)") && is("not style(--a: 2)") && is("style(--a:1 )"));
        assert!(is("style((--a: 2) or (--a: 1))") && is("style(not (--b))"));
        assert!(!is("style(--b)") && !is("style(color: red)") && !is("style(--a) and (width > 0px)"));
        assert!(is("style(--a: 1 ! important)"));
        for query in ["style(--a: 1;)", "style(--a: 1 !)", "style(--a: 1 !other)", "style(1px < 2px !)"] {
            assert!(!is(query) && !is(&format!("not {query}")), "{query}");
        }
    }

    #[test]
    fn ranges_of_styles() {
        let is = |query: &str| asks(query, [false; 2], false);
        for query in [
            "style(0 = 0px)",
            "style(0 < 3px)",
            "style(3px > 0)",
            "style(3turn > 3deg)",
            "style(1turn = 360deg)",
            "style(3% >= 3%)",
            "style(1s = 1000ms)",
            "style(1dppx = 96dpi)",
            "style(1px < 1em <= 10px)",
        ] {
            assert!(is(query), "{query}");
        }
        for query in [
            "style(0 = 0deg)",
            "style(3px > 3)",
            "style(1px >= 1%)",
            "style(3em > 3deg)",
            "style(1px < initial)",
            "style(--b >= --b)",
        ] {
            assert!(!is(query) && is(&format!("not {query}")), "{query}");
        }
    }

    #[test]
    fn what_is_not_valid() {
        for query in
            ["", "(width),", "screen and (width)", "a b", "none (width)", "And (width)", "foo (width) bar"]
        {
            assert_eq!(parse(query), None, "{query}");
        }
        // These are only unknown.
        for query in ["(100px < width > 200px)", "(100px = width = 200px)", "(width == 1px)", "(width: 5%)"] {
            assert!(!asks(query, [true; 2], false) && !asks(&format!("not {query}"), [true; 2], false));
        }
    }
}
