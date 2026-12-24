//! What `@container` asks:
//! <https://drafts.csswg.org/css-conditional-5/#container-rule>

use super::condition::{Condition, eat_word};
use super::{Cursor, Token};
use crate::values::Length;
use crate::values::container::is_container_name;
use std::cmp::Ordering;
use std::rc::Rc;

/// What a query can find out about an element.
pub trait Container {
    /// Whether the element has this name.
    fn is_named(&self, name: &str) -> bool;
    /// Whether its lines go from top to bottom.
    fn is_vertical(&self) -> bool;
    /// Whether it can be asked for its size along its lines and across them.
    fn has_size(&self) -> [bool; 2];
    /// The width and height of its content area, if it has a box.
    fn size(&self) -> Option<[f32; 2]>;
    fn length(&self, length: &Length) -> f32;
    /// Whether a custom property has a value, or this one.
    fn is_set(&self, property: &str, value: Option<&[Token]>) -> bool;
}

/// Something with custom properties.
pub(crate) trait OwnStyle {
    fn is_set(&self, property: &str, value: Option<&[Token]>) -> bool;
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
    Landscape(bool),
    /// `style(--name: value)`
    Style {
        property: Rc<str>,
        value: Option<Rc<[Token]>>,
    },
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
        condition
            .all(&|feature| feature.axes(is_vertical).into_iter().zip(has).all(|(asks, has)| has || !asks))
    }
}

impl Feature {
    /// The answer for an element itself, which cannot be asked for its size.
    pub(crate) fn decide(&self, own: &dyn OwnStyle) -> Option<bool> {
        match self {
            Self::Style { property, value } => Some(own.is_set(property, value.as_deref())),
            Self::Styles(condition) => condition.decide(&|feature| feature.decide(own)),
            _ => None,
        }
    }

    fn is_unknown(&self) -> bool {
        matches!(self, Self::Styles(condition) if condition.has_unknown(&Self::is_unknown))
    }

    /// Whether it asks for the size along the lines, and across them.
    fn axes(&self, is_vertical: bool) -> [bool; 2] {
        match self {
            Self::Some(quantity) | Self::Range(quantity, _) => match quantity {
                Quantity::Inline => [true, false],
                Quantity::Block => [false, true],
                Quantity::Width => [!is_vertical, is_vertical],
                Quantity::Height => [is_vertical, !is_vertical],
                Quantity::AspectRatio => [true; 2],
            },
            Self::Landscape(_) => [true; 2],
            Self::Style { .. } | Self::Styles(_) => [false; 2],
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
            Self::Some(asked) => quantity(*asked)? != 0.0,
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
            Self::Style { property, value } => container.is_set(property, value.as_deref()),
            Self::Styles(condition) => return condition.decide(&|feature| feature.matches(container)),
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
        None => size_feature(cursor),
        Some(name) if name.eq_ignore_ascii_case("style") => style_query(cursor),
        Some(_) => None,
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
    cursor.trim();
    let Some(Token::Ident(name)) = cursor.next().filter(|_| function.is_none()) else { return None };
    if !name.starts_with("--") {
        return None;
    }
    cursor.skip_whitespace();
    let value = match cursor.is_empty() {
        true => None,
        false if cursor.eat(&Token::Colon) => {
            cursor.trim();
            // Importance does not matter here.
            let mut value = cursor.take_until(|token| *token == Token::Delim('!'));
            value.trim();
            Some(value.tokens().into())
        }
        false => return None,
    };
    Some(Feature::Style { property: name.as_str().into(), value })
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
        fn length(&self, length: &Length) -> f32 {
            match length {
                Length::Px(n) => *n,
                Length::Em(n) => n * 10.0,
                _ => 0.0,
            }
        }
        fn is_set(&self, property: &str, value: Option<&[Token]>) -> bool {
            property == "--a" && value.is_none_or(|value| value == tokenize("1"))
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
    fn styles() {
        let is = |query: &str| asks(query, [false; 2], false);
        assert!(is("style(--a: 1)") && is("style(--a)") && is("not style(--a: 2)") && is("style(--a:1 )"));
        assert!(is("style((--a: 2) or (--a: 1))") && is("style(not (--b))"));
        assert!(!is("style(--b)") && !is("style(color: red)") && !is("style(--a) and (width > 0px)"));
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
