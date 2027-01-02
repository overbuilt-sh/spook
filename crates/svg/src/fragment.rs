//! What the end of an address says about how to show an SVG document:
//! <https://svgwg.org/svg2-draft/linking.html#SVGFragmentIdentifiers>

use crate::matrix::Matrix;
use crate::measure::Area;
use crate::scene::view_box;
use crate::smil::{Time, clock_value};
use spook_css::svg::{numbers, transform_attribute};
use spook_dom::{Document, NodeId};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Fragment {
    /// The element that it names.
    pub target: Option<NodeId>,
    pub view_box: Option<String>,
    pub ratio: Option<String>,
    pub transform: Option<Matrix>,
    /// Part of the picture, and whether it is given in percent.
    pub region: Option<(Area, bool)>,
    /// How far its animations are at first, in seconds.
    pub time: f64,
    /// Where they stop.
    pub end: Option<f64>,
}

impl Fragment {
    pub fn parse(fragment: &str, document: &Document, root: NodeId) -> Self {
        // Directives are for the browser, not for the document.
        let fragment = fragment.split(":~:").next().unwrap_or(fragment);
        let text = percent_decode(fragment);
        if let Some(rest) = text.strip_prefix("svgView(") {
            return Self::view(rest).unwrap_or_default();
        }
        let (region, time) = (region(fragment), time(fragment));
        if region.is_some() || time.is_some() {
            let (time, end) = time.unwrap_or_default();
            return Self { region, time, end, ..Self::default() };
        }
        let Some(target) = document.element_by_id(root, &text) else { return Self::default() };
        let element = document.element(target).filter(|element| element.name == "view");
        let own = |name: &str| element?.attr(name).map(str::to_owned);
        let is_valid = element.is_some_and(|element| view_box(element).is_some());
        Self {
            target: Some(target),
            view_box: own("viewBox").filter(|_| is_valid),
            ratio: own("preserveAspectRatio"),
            ..Self::default()
        }
    }

    /// The part of the user space that shows, if the `viewBox` or that of the
    /// document is `all`, and it has a size of its own. `None` if that is
    /// outside of the picture, or if it does not ask for a part.
    pub fn part(&self, all: Option<Area>, natural: Option<[f32; 2]>) -> Option<Area> {
        let ([mut x, mut y, mut width, mut height], percent) = self.region?;
        let own = natural.or(all.map(|all| [all[2], all[3]])).unwrap_or([300.0, 150.0]);
        let all = all.unwrap_or([0.0, 0.0, own[0], own[1]]);
        if percent {
            [x, width] = [x, width].map(|n| n * own[0] / 100.0);
            [y, height] = [y, height].map(|n| n * own[1] / 100.0);
        }
        if x >= own[0] || y >= own[1] {
            return None;
        }
        (width, height) = (width.min(own[0] - x), height.min(own[1] - y));
        let units = [all[2] / own[0], all[3] / own[1]];
        Some([all[0] + x * units[0], all[1] + y * units[1], width * units[0], height * units[1]])
    }

    /// Reads what is inside of an `svgView()`.
    fn view(text: &str) -> Option<Self> {
        let mut depth = 1;
        let end = text.char_indices().find_map(|(at, c)| {
            depth += i32::from(c == '(') - i32::from(c == ')');
            (depth == 0).then_some(at)
        })?;
        let after = &text[end + 1..];
        if !after.is_empty() && !after.strip_prefix("&t=").is_some_and(|time| !time.contains('&')) {
            return None;
        }
        let mut view = Self::default();
        for part in text[..end].split(';').filter(|part| !part.is_empty()) {
            let (name, value) = part.strip_suffix(')')?.split_once('(')?;
            if name.contains(char::is_whitespace) {
                return None;
            }
            match name {
                "viewBox" => {
                    let sizes = numbers(value).filter(|n| n.len() == 4 && n[2] >= 0.0 && n[3] >= 0.0);
                    view.view_box = sizes.map(|_| value.to_owned());
                }
                "preserveAspectRatio" => view.ratio = Some(value.to_owned()),
                "transform" => view.transform = transform_attribute(value),
                _ => {}
            }
        }
        Some(view)
    }
}

/// The last region of a media fragment: <https://www.w3.org/TR/media-frags/#naming-space>
fn region(fragment: &str) -> Option<(Area, bool)> {
    let mut found = None;
    for part in fragment.split('&') {
        let (name, value) = part.split_once('=')?;
        if percent_decode(name) != "xywh" {
            continue;
        }
        let value = percent_decode(value);
        let (value, percent) = match value.strip_prefix("percent:") {
            Some(value) => (value, true),
            None => (value.strip_prefix("pixel:").unwrap_or(&value), false),
        };
        let number = |text: &str| {
            let plain = text.bytes().all(|b| b.is_ascii_digit());
            text.parse::<f32>().ok().filter(|_| plain)
        };
        let sides: Option<Vec<f32>> = value.split(',').map(number).collect();
        let Some([x, y, width, height]) = sides.and_then(|sides| Area::try_from(sides).ok()) else {
            continue;
        };
        let fits = !percent || x + width <= 100.0 && y + height <= 100.0;
        if width > 0.0 && height > 0.0 && fits {
            found = Some(([x, y, width, height], percent));
        }
    }
    found
}

/// The start of the last time range, and its end if it has one:
/// <https://www.w3.org/TR/media-frags/#naming-time>
fn time(fragment: &str) -> Option<(f64, Option<f64>)> {
    let mut parts = fragment.split('&').filter_map(|part| part.split_once('='));
    let value = percent_decode(parts.rfind(|(name, _)| percent_decode(name) == "t")?.1);
    let value = value.strip_prefix("npt:").unwrap_or(&value);
    let (start, end) = value.split_once(',').unwrap_or((value, ""));
    let read = |text: &str| clock_value(text).map(Time::seconds);
    let start = if start.is_empty() && !end.is_empty() { 0.0 } else { read(start)? };
    if end.is_empty() {
        return Some((start, None));
    }
    read(end).filter(|end| *end > start).map(|end| (start, Some(end)))
}

/// Bytes that are written with a percent sign.
pub fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let digit = |at: usize| bytes.get(at).and_then(|b| char::from(*b).to_digit(16));
    let (mut out, mut at) = (Vec::with_capacity(bytes.len()), 0);
    while at < bytes.len() {
        if let (b'%', Some(high), Some(low)) = (bytes[at], digit(at + 1), digit(at + 2)) {
            out.push((high * 16 + low) as u8);
            at += 3;
        } else {
            out.push(bytes[at]);
            at += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn regions_are_strict() {
        assert_eq!(region("xywh=1,2,3,4&t=1"), Some(([1.0, 2.0, 3.0, 4.0], false)));
        assert_eq!(region("xywh=percent:50,50,60,1"), None);
        assert_eq!(region("name&xywh=1,2,3,4"), None);
        assert_eq!(region("xywh=+1,2,3,4"), None);
    }

    #[test]
    fn times_can_have_an_end() {
        assert_eq!(time("t=npt:3,3.5"), Some((3.0, Some(3.5))));
        assert_eq!(time("t=,2"), Some((0.0, Some(2.0))));
        assert_eq!(time("t=1"), Some((1.0, None)));
        assert_eq!(time("t=2,1"), None);
    }

    #[test]
    fn views_can_say_several_things() {
        let view = Fragment::view("viewBox(0,0,1,2);transform(scale(2)))&t=0").unwrap();
        assert_eq!(view.view_box.as_deref(), Some("0,0,1,2"));
        assert_eq!(view.transform, Some([2.0, 0.0, 0.0, 2.0, 0.0, 0.0]));
        assert_eq!(Fragment::view("viewBox(0,0,1,2))&xywh=1,2,3,4"), None);
    }
}
