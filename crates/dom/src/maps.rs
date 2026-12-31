//! Parts of images that are links of their own:
//! <https://html.spec.whatwg.org/multipage/image-maps.html#image-map-processing-model>

use crate::forms::number;
use crate::{Document, Element, NodeId};

impl Document {
    /// The `<map>` that says what the parts of an image are:
    /// <https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#rules-for-parsing-a-hash-name-reference>
    pub fn map_of(&self, image: NodeId) -> Option<NodeId> {
        let element = self.element(image).filter(|element| element.is_html("img"))?;
        let (_, name) = element.attr("usemap")?.split_once('#')?;
        if name.is_empty() {
            return None;
        }
        let is_map = |id: &NodeId| self.element(*id).is_some_and(|element| element.is_html("map"));
        self.elements_named(self.root_of(image), name).into_iter().find(is_map)
    }

    /// The `<area>` at a point of an image. Both the point and the size of the
    /// image are in CSS pixels, from the corner of what it shows.
    pub fn area_at(&self, image: NodeId, point: [f64; 2], size: [f64; 2]) -> Option<NodeId> {
        let map = self.map_of(image)?;
        if !(0..2).all(|axis| (0.0..=size[axis]).contains(&point[axis])) {
            return None;
        }
        // The first ones are above those that come later.
        self.descendants(map).find(|id| {
            self.element(*id).is_some_and(|element| element.is_html("area") && has_inside(element, point))
        })
    }
}

/// Whether the shape of an `<area>` has a point in it.
fn has_inside(area: &Element, [x, y]: [f64; 2]) -> bool {
    let shape = area.attr("shape").unwrap_or("").to_ascii_lowercase();
    if shape == "default" {
        return true;
    }
    let coords = numbers(area.attr("coords").unwrap_or(""));
    match (&*shape, &*coords) {
        ("circle" | "circ", [left, top, radius, ..]) => *radius > 0.0 && (x - left).hypot(y - top) <= *radius,
        ("poly" | "polygon", coords) if coords.len() >= 6 => {
            let corners = coords.as_chunks::<2>().0;
            let before = corners.iter().cycle().skip(corners.len() - 1);
            let is_crossed = |([ax, ay], [bx, by]): &(&[f64; 2], &[f64; 2])| {
                (*ay > y) != (*by > y) && x < (bx - ax) * (y - ay) / (by - ay) + ax
            };
            // As for the other shapes, the edges belong to it.
            let is_on = |([ax, ay], [bx, by]): (&[f64; 2], &[f64; 2])| {
                let is_between = |a: f64, b: f64, at: f64| (a.min(b)..=a.max(b)).contains(&at);
                let away = (bx - ax) * (y - ay) - (by - ay) * (x - ax);
                is_between(*ax, *bx, x)
                    && is_between(*ay, *by, y)
                    && away.abs() <= 1e-6 * (bx - ax).hypot(by - ay)
            };
            corners.iter().zip(before.clone()).any(is_on)
                || corners.iter().zip(before).filter(is_crossed).count() % 2 == 1
        }
        ("circle" | "circ" | "poly" | "polygon", _) => false,
        // This is what anything unknown means as well.
        (_, [left, top, right, bottom, ..]) => {
            (left.min(*right)..=left.max(*right)).contains(&x)
                && (top.min(*bottom)..=top.max(*bottom)).contains(&y)
        }
        _ => false,
    }
}

/// <https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#rules-for-parsing-a-list-of-floating-point-numbers>
fn numbers(text: &str) -> Vec<f64> {
    let is_between = |c: char| c.is_ascii_whitespace() || matches!(c, ',' | ';');
    let words = text.split(is_between).filter(|word| !word.is_empty());
    let number = |word: &str| {
        let start = word.find(|c: char| c.is_ascii_digit() || matches!(c, '.' | '-'));
        start.and_then(|start| number::parse_start(&word[start..])).unwrap_or(0.0)
    };
    words.map(number).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Attribute;

    #[test]
    fn the_edges_of_a_polygon_belong_to_it() {
        let attributes = [("shape", "poly"), ("coords", "100,100,120,100,100,120")];
        let attributes = attributes.map(|(name, value)| Attribute::new(name, value));
        let area = Element::new("area", attributes.into());
        for (point, is_inside) in [
            ([101.0, 101.0], true),
            ([119.0, 101.0], true),
            ([101.0, 119.0], true),
            ([120.0, 100.0], true),
            ([100.0, 110.0], true),
            ([118.0, 118.0], false),
            ([121.0, 100.0], false),
            ([99.0, 110.0], false),
        ] {
            assert_eq!(has_inside(&area, point), is_inside, "{point:?}");
        }
    }

    #[test]
    fn coordinates_are_read_as_far_as_they_make_sense() {
        let cases: &[(&str, &[f64])] = &[
            ("2,2,10,10", &[2.0, 2.0, 10.0, 10.0]),
            (",,2;,;2,;,10 \t\r\n10;;", &[2.0, 2.0, 10.0, 10.0]),
            ("='2.5,-2,1e1,10' ", &[2.5, -2.0, 10.0, 10.0]),
            ("2a2b20c20,2%,10cm,.4", &[2.0, 2.0, 10.0, 0.4]),
            ("2,,10,x", &[2.0, 10.0, 0.0]),
            ("2\u{b}2\u{2000}10", &[2.0]),
            ("", &[]),
        ];
        for (text, wanted) in cases {
            assert_eq!(numbers(text), *wanted, "{text}");
        }
    }
}
