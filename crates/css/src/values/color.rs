//! <https://drafts.csswg.org/css-color/>

use super::calc;
use super::color_space::{AnyColor, HueMethod, Space};
use crate::syntax::{Cursor, Token, tokenize};

/// A non-premultiplied sRGB color.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    pub const TRANSPARENT: Self = Self { r: 0, g: 0, b: 0, a: 0 };
    pub const BLACK: Self = Self::rgb(0, 0, 0);
    pub const WHITE: Self = Self::rgb(255, 255, 255);

    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    const fn hex(rgb: u32) -> Self {
        Self::rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
    }

    /// Parses text that is a single color and nothing else.
    pub fn from_css(text: &str) -> Option<Self> {
        let tokens = tokenize(text.trim());
        let mut cursor = Cursor::new(&tokens);
        Self::parse(&mut cursor).filter(|_| cursor.is_empty())
    }

    /// Reads one color, or leaves the cursor where it was. `currentcolor` is
    /// not a color by itself and is left to the caller.
    pub fn parse(cursor: &mut Cursor) -> Option<Self> {
        parse_any(cursor, None, 0).map(AnyColor::to_srgb)
    }

    /// The same, for text in the color `current`.
    pub fn parse_with(cursor: &mut Cursor, current: Self) -> Option<Self> {
        parse_any(cursor, Some(current), 0).map(AnyColor::to_srgb)
    }

    /// What this looks like in front of a color that hides everything.
    pub fn over(self, behind: Self) -> Self {
        let mix = |own: u8, other: u8| {
            let share = u32::from(self.a);
            ((u32::from(own) * share + u32::from(other) * (255 - share) + 127) / 255) as u8
        };
        Self::rgb(mix(self.r, behind.r), mix(self.g, behind.g), mix(self.b, behind.b))
    }

    fn from_hex(digits: &str) -> Option<Self> {
        let digits: Vec<u8> =
            digits.chars().map(|c| c.to_digit(16).map(|d| d as u8)).collect::<Option<_>>()?;
        let channels: Vec<u8> = match digits.len() {
            3 | 4 => digits.iter().map(|d| d * 17).collect(),
            6 | 8 => digits.chunks(2).map(|d| d[0] * 16 + d[1]).collect(),
            _ => return None,
        };
        let a = channels.get(3).copied().unwrap_or(255);
        Some(Self { r: channels[0], g: channels[1], b: channels[2], a })
    }

    /// What an old attribute stands for, which nearly any text does:
    /// <https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#rules-for-parsing-a-legacy-colour-value>
    pub(crate) fn from_attribute(value: &str) -> Option<Self> {
        let name = value.trim_ascii();
        if value.is_empty() || name.eq_ignore_ascii_case("transparent") {
            return None;
        }
        if let Some((_, rgb)) = NAMED.iter().find(|(known, _)| known.eq_ignore_ascii_case(name)) {
            return Some(Self::hex(*rgb));
        }
        if let Some(short) = name.strip_prefix('#').filter(|digits| digits.len() == 3)
            && let Some(color) = Self::from_hex(short)
        {
            return Some(color);
        }
        // Those outside of the basic plane count twice.
        let units = name.chars().flat_map(|c| std::iter::repeat_n(c, c.len_utf16())).take(128);
        let mut digits: Vec<u8> = units.map(|c| c.to_digit(16).map_or(0, |digit| digit as u8)).collect();
        if name.starts_with('#') {
            digits.remove(0);
        }
        while digits.is_empty() || digits.len() % 3 != 0 {
            digits.push(0);
        }
        let length = digits.len() / 3;
        let mut parts = [0, 1, 2].map(|at| &digits[at * length..(at + 1) * length]);
        parts = parts.map(|part| &part[length.saturating_sub(8)..]);
        while parts[0].len() > 2 && parts.iter().all(|part| part[0] == 0) {
            parts = parts.map(|part| &part[1..]);
        }
        let [r, g, b] = parts.map(|part| part.iter().take(2).fold(0, |value, digit| value * 16 + digit));
        Some(Self::rgb(r, g, b))
    }

    fn from_name(name: &str) -> Option<Self> {
        if name == "transparent" {
            return Some(Self::TRANSPARENT);
        }
        let is_name = |(n, _): &&(&str, u32)| *n == name;
        NAMED.iter().find(is_name).or_else(|| SYSTEM.iter().find(is_name)).map(|(_, rgb)| Self::hex(*rgb))
    }
}

impl AnyColor {
    /// White or black, whichever is easier to read on this.
    pub fn contrasting(self) -> Color {
        let light = self.convert(Space::XyzD65).values[1] + 0.05;
        if 1.05 / light >= light / 0.05 { Color::WHITE } else { Color::BLACK }
    }

    /// Parses text that is a single color in any space and nothing else, where `currentcolor` is `current`.
    pub fn from_css(text: &str, current: Color) -> Option<Self> {
        let tokens = tokenize(text.trim());
        let mut color = whole(Cursor::new(&tokens), Some(current), 0)?;
        // Mixing makes a color of the new kind, even from old ones.
        let is_mixed =
            matches!(tokens.first(), Some(Token::Function(name)) if name.eq_ignore_ascii_case("color-mix"));
        color.legacy &= !is_mixed;
        Some(color)
    }
}

/// Whether a name is one of the browser's system colors.
pub fn is_system_color(name: &str) -> bool {
    SYSTEM.iter().any(|(known, _)| known.eq_ignore_ascii_case(name))
}

/// How deeply colors may be made of others.
const MAX_DEPTH: usize = 16;

/// Reads a color in any space.
pub fn parse_any(cursor: &mut Cursor, current: Option<Color>, depth: usize) -> Option<AnyColor> {
    let mut ahead = *cursor;
    let color = match ahead.next()? {
        Token::Hash(digits, _) => Color::from_hex(digits)?.into(),
        Token::Ident(name) if name.eq_ignore_ascii_case("currentcolor") => current?.into(),
        Token::Ident(name) => Color::from_name(&name.to_ascii_lowercase())?.into(),
        Token::Function(name) if depth < MAX_DEPTH => {
            let mut body = ahead.block(&Token::CloseParen);
            body.trim();
            function(&name.to_ascii_lowercase(), body, current, depth + 1)?
        }
        _ => return None,
    };
    *cursor = ahead;
    Some(color)
}

fn function(name: &str, mut body: Cursor, current: Option<Color>, depth: usize) -> Option<AnyColor> {
    match name {
        "color-mix" => return color_mix(body, current, depth),
        "light-dark" => {
            // Pages are always shown in the light scheme, but both must be colors.
            let colors = body.split_commas().into_iter().map(|part| whole(part, current, depth));
            let colors: Vec<_> = colors.collect::<Option<_>>()?;
            return colors.first().copied().filter(|_| colors.len() == 2);
        }
        "contrast-color" => {
            return Some(whole(body, current, depth)?.contrasting().into());
        }
        _ => {}
    }
    let mut origin = None;
    if word(&mut body, "from") {
        origin = Some(parse_any(&mut body, current, depth)?);
        body.skip_whitespace();
    }
    if name == "alpha" {
        return with_alpha(origin?, body);
    }
    let space = match name {
        "rgb" | "rgba" => Space::Srgb,
        "hsl" | "hsla" => Space::Hsl,
        "hwb" => Space::Hwb,
        "lab" => Space::Lab,
        "lch" => Space::Lch,
        "oklab" => Space::Oklab,
        "oklch" => Space::Oklch,
        "color" => {
            let Token::Ident(name) = body.next()? else { return None };
            body.skip_whitespace();
            space(name).filter(|space| !matches!(space, Space::Hsl | Space::Hwb))?
        }
        _ => return None,
    };
    if let Some(origin) = origin {
        // The parts of the color stand for their numbers.
        let mut tokens = body.tokens().to_vec();
        let origin = origin.convert(space);
        let names = match (name, space) {
            ("color", Space::XyzD50 | Space::XyzD65) => ["x", "y", "z"],
            ("color", _) | ("rgb" | "rgba", _) => ["r", "g", "b"],
            _ => match space {
                Space::Hsl => ["h", "s", "l"],
                Space::Hwb => ["h", "w", "b"],
                Space::Lch | Space::Oklch => ["l", "c", "h"],
                _ => ["l", "a", "b"],
            },
        };
        let units = units(name, space);
        for token in &mut tokens {
            let Token::Ident(word) = &*token else { continue };
            let word = word.to_ascii_lowercase();
            if word == "alpha" {
                *token = Token::Number(origin.alpha as f32);
            } else if let Some(index) = names.iter().position(|name| **name == word) {
                *token = Token::Number((origin.values[index] / units[index].0) as f32);
            }
        }
        let alpha = tokens.contains(&Token::Delim('/'));
        let mut color = components(name, space, true, Cursor::new(&tokens))?;
        if !alpha {
            color.alpha = origin.alpha;
        }
        color.legacy = false;
        return Some(color);
    }
    components(name, space, false, body)
}

/// `alpha(from red / 0.5)`: <https://drafts.csswg.org/css-color-5/#relative-alpha>
fn with_alpha(origin: AnyColor, mut body: Cursor) -> Option<AnyColor> {
    if !body.eat(&Token::Delim('/')) {
        return None;
    }
    body.skip_whitespace();
    let own = |token: &Token| match token {
        Token::Ident(word) if word.eq_ignore_ascii_case("alpha") => Token::Number(origin.alpha as f32),
        token => token.clone(),
    };
    let tokens: Vec<Token> = body.tokens().iter().map(own).collect();
    let mut body = Cursor::new(&tokens);
    let alpha = alpha_value(component(&mut body)?)?;
    body.skip_whitespace();
    body.is_empty().then_some(AnyColor { alpha, legacy: false, ..origin })
}

fn alpha_value(value: Component) -> Option<f64> {
    match value {
        Component::None => Some(f64::NAN),
        Component::Number(n) => Some(n.clamp(0.0, 1.0)),
        Component::Percent(n) => Some((n / 100.0).clamp(0.0, 1.0)),
        Component::Angle(_) => None,
    }
}

fn space(name: &str) -> Option<Space> {
    Some(match name.to_ascii_lowercase().as_str() {
        "srgb" => Space::Srgb,
        "srgb-linear" => Space::SrgbLinear,
        "display-p3" => Space::DisplayP3,
        "display-p3-linear" => Space::DisplayP3Linear,
        "a98-rgb" => Space::A98,
        "prophoto-rgb" => Space::ProPhoto,
        "rec2020" => Space::Rec2020,
        "xyz" | "xyz-d65" => Space::XyzD65,
        "xyz-d50" => Space::XyzD50,
        _ => return None,
    })
}

/// What a plain `1` and what `1%` mean for each value, except for hues.
fn units(name: &str, space: Space) -> [(f64, f64); 3] {
    let plain = (1.0, 0.01);
    match (name, space) {
        ("rgb" | "rgba", _) => [(1.0 / 255.0, 0.01); 3],
        ("hsl" | "hsla" | "hwb", _) => [plain, (0.01, 0.01), (0.01, 0.01)],
        (_, Space::Lab) => [(1.0, 1.0), (1.0, 1.25), (1.0, 1.25)],
        (_, Space::Lch) => [(1.0, 1.0), (1.0, 1.5), plain],
        (_, Space::Oklab | Space::Oklch) => [plain, (1.0, 0.004), (1.0, 0.004)],
        _ => [plain; 3],
    }
}

enum Component {
    None,
    Number(f64),
    Percent(f64),
    /// In degrees.
    Angle(f64),
}

fn component(cursor: &mut Cursor) -> Option<Component> {
    let simple = match cursor.peek()? {
        Token::Ident(word) if word.eq_ignore_ascii_case("none") => Component::None,
        Token::Number(n) => Component::Number(f64::from(*n)),
        Token::Percentage(n) => Component::Percent(f64::from(*n)),
        Token::Dimension(n, unit) => Component::Angle(calc::degrees(*n, unit)?),
        _ => {
            let start = *cursor;
            if let Some(number) = calc::parse_number(cursor) {
                return Some(Component::Number(f64::from(number)));
            }
            *cursor = start;
            if let Some(angle) = calc::parse_angle(cursor) {
                return Some(Component::Angle(f64::from(angle).to_degrees()));
            }
            *cursor = start;
            return Some(Component::Percent(f64::from(calc::share(cursor)? * 100.0)));
        }
    };
    cursor.next();
    Some(simple)
}

/// Reads the values of a color function, separated by either commas or white
/// space. The fourth, if any, is alpha.
fn components(name: &str, space: Space, is_relative: bool, mut cursor: Cursor) -> Option<AnyColor> {
    let mut values = Vec::new();
    let parts = cursor.split_commas();
    let legacy = matches!(name, "rgb" | "rgba" | "hsl" | "hsla");
    let commas = parts.len() > 1;
    if commas {
        if !legacy {
            return None;
        }
        for mut part in parts {
            part.trim();
            values.push(component(&mut part).filter(|_| part.is_empty())?);
        }
        // The old syntax is stricter.
        let mixed = match values.get(..3)? {
            [Component::Number(_) | Component::Angle(_), Component::Percent(_), Component::Percent(_)] => {
                space == Space::Srgb
            }
            [Component::Number(_), Component::Number(_), Component::Number(_)]
            | [Component::Percent(_), Component::Percent(_), Component::Percent(_)] => space != Space::Srgb,
            _ => true,
        };
        if mixed || values.iter().any(|value| matches!(value, Component::None)) {
            return None;
        }
    } else {
        while !cursor.is_empty() {
            if values.len() == 3 && !cursor.eat(&Token::Delim('/')) {
                return None;
            }
            cursor.skip_whitespace();
            values.push(component(&mut cursor)?);
            cursor.skip_whitespace();
        }
    }
    let alpha = match values.len() {
        3 => 1.0,
        4 => alpha_value(values.pop()?)?,
        _ => return None,
    };
    let units = units(name, space);
    let hue = match space {
        Space::Hsl | Space::Hwb => 0,
        Space::Lch | Space::Oklch => 2,
        _ => 3,
    };
    let mut out = [0.0; 3];
    for (index, value) in values.into_iter().enumerate() {
        out[index] = match value {
            Component::None => f64::NAN,
            // There is no telling where a turn without end stops.
            Component::Number(n) | Component::Angle(n) if index == hue && n.abs() >= 1e9 => 0.0,
            Component::Number(n) | Component::Angle(n) if index == hue => n.rem_euclid(360.0),
            Component::Number(n) => n * units[index].0,
            Component::Percent(n) if index != hue => n * units[index].1,
            _ => return None,
        };
    }
    match space {
        Space::Srgb if name != "color" && !is_relative => {
            out = out.map(|n| if n.is_nan() { n } else { n.clamp(0.0, 1.0) })
        }
        // `max` and `clamp` treat missing values differently.
        Space::Hsl if out[1] < 0.0 => out[1] = 0.0,
        Space::Lab | Space::Lch if !out[0].is_nan() => out[0] = out[0].clamp(0.0, 100.0),
        Space::Oklab | Space::Oklch if !out[0].is_nan() => out[0] = out[0].clamp(0.0, 1.0),
        _ => {}
    }
    if matches!(space, Space::Lch | Space::Oklch) && out[1] < 0.0 {
        out[1] = 0.0;
    }
    Some(AnyColor { space, values: out, alpha, legacy: legacy || name == "hwb" })
}

fn word(cursor: &mut Cursor, expected: &str) -> bool {
    let found = matches!(cursor.peek(), Some(Token::Ident(word)) if word.eq_ignore_ascii_case(expected));
    if found {
        cursor.next();
        cursor.skip_whitespace();
    }
    found
}

/// A color and nothing else.
fn whole(mut cursor: Cursor, current: Option<Color>, depth: usize) -> Option<AnyColor> {
    cursor.trim();
    parse_any(&mut cursor, current, depth).filter(|_| cursor.is_empty())
}

/// `in oklch longer hue`: where and how to mix colors. Leaves the cursor where
/// it was if there is no `in`.
pub fn interpolation(cursor: &mut Cursor) -> Option<Option<(Space, HueMethod)>> {
    if !word(cursor, "in") {
        return Some(None);
    }
    let Token::Ident(name) = cursor.next()? else { return None };
    cursor.skip_whitespace();
    let space = match name.to_ascii_lowercase().as_str() {
        "lab" => Space::Lab,
        "oklab" => Space::Oklab,
        "lch" => Space::Lch,
        "oklch" => Space::Oklch,
        "hsl" => Space::Hsl,
        "hwb" => Space::Hwb,
        name => space(name)?,
    };
    let mut method = HueMethod::default();
    if matches!(space, Space::Lch | Space::Oklch | Space::Hsl | Space::Hwb) {
        let methods = [
            ("shorter", HueMethod::Shorter),
            ("longer", HueMethod::Longer),
            ("increasing", HueMethod::Increasing),
            ("decreasing", HueMethod::Decreasing),
        ];
        if let Some((_, found)) = methods.into_iter().find(|(name, _)| word(cursor, name)) {
            method = found;
            if !word(cursor, "hue") {
                return None;
            }
        }
    }
    Some(Some((space, method)))
}

/// <https://drafts.csswg.org/css-color-5/#color-mix>
fn color_mix(body: Cursor, current: Option<Color>, depth: usize) -> Option<AnyColor> {
    let mut parts = body.split_commas();
    parts.iter_mut().for_each(Cursor::trim);
    let mut first = *parts.first()?;
    let how = interpolation(&mut first)?;
    if how.is_some() {
        if !first.is_empty() {
            return None;
        }
        parts.remove(0);
    }
    let (space, method) = how.unwrap_or((Space::Oklab, HueMethod::Shorter));
    let mut colors = Vec::new();
    for mut part in parts {
        let percent = |cursor: &mut Cursor| {
            let mut ahead = *cursor;
            let Some(Component::Percent(n)) = component(&mut ahead) else { return None };
            *cursor = ahead;
            cursor.skip_whitespace();
            Some(n)
        };
        let mut share = percent(&mut part);
        let color = parse_any(&mut part, current, depth)?;
        part.skip_whitespace();
        share = share.or_else(|| percent(&mut part));
        if !part.is_empty() || share.is_some_and(|n| !(0.0..=100.0).contains(&n)) {
            return None;
        }
        colors.push((color, share));
    }
    // Colors without a share divide what is left.
    let given: f64 = colors.iter().filter_map(|(_, share)| *share).sum();
    let open = colors.iter().filter(|(_, share)| share.is_none()).count();
    let rest = (100.0 - given).max(0.0) / open.max(1) as f64;
    let total: f64 = colors.iter().map(|(_, share)| share.unwrap_or(rest)).sum();
    if total <= 0.0 {
        return None;
    }
    let mut colors = colors.into_iter().map(|(color, share)| (color, share.unwrap_or(rest)));
    let (mut mixed, mut weight) = colors.next()?;
    if colors.len() == 0 {
        mixed = mixed.mix(mixed, 0.0, space, method);
    }
    for (color, share) in colors {
        weight += share;
        let part = if weight > 0.0 { share / weight } else { 0.0 };
        mixed = mixed.mix(color, part, space, method);
    }
    mixed.alpha *= (total / 100.0).min(1.0);
    Some(mixed)
}

/// System colors, with the deprecated ones that stand for others:
/// <https://drafts.csswg.org/css-color/#css-system-colors>
#[rustfmt::skip]
const SYSTEM: &[(&str, u32)] = &[
    ("canvas", 0xffffff), ("canvastext", 0x000000), ("linktext", 0x0000ee), ("visitedtext", 0x551a8b),
    ("activetext", 0xff0000), ("buttonface", 0xefefef), ("buttontext", 0x000000),
    ("buttonborder", 0x767676), ("field", 0xffffff), ("fieldtext", 0x000000), ("highlight", 0xb5d5ff),
    ("highlighttext", 0x000000), ("selecteditem", 0xb5d5ff), ("selecteditemtext", 0x000000),
    ("mark", 0xffff00), ("marktext", 0x000000), ("graytext", 0x808080), ("accentcolor", 0x0075ff),
    ("accentcolortext", 0xffffff), ("activeborder", 0x767676), ("activecaption", 0xffffff),
    ("appworkspace", 0xffffff), ("background", 0xffffff), ("buttonhighlight", 0xefefef),
    ("buttonshadow", 0xefefef), ("captiontext", 0x000000), ("inactiveborder", 0x767676),
    ("inactivecaption", 0xffffff), ("inactivecaptiontext", 0x808080), ("infobackground", 0xffffff),
    ("infotext", 0x000000), ("menu", 0xffffff), ("menutext", 0x000000), ("scrollbar", 0xffffff),
    ("threeddarkshadow", 0x767676), ("threedface", 0xefefef), ("threedhighlight", 0x767676),
    ("threedlightshadow", 0x767676), ("threedshadow", 0x767676), ("window", 0xffffff),
    ("windowframe", 0x767676), ("windowtext", 0x000000),
    // These are only for WebKit. The first is what is around what has the focus.
    ("-webkit-focus-ring-color", 0x4c9ffe), ("-webkit-link", 0x0000ee), ("-webkit-activelink", 0xff0000),
    ("-webkit-text", 0x000000),
];

#[rustfmt::skip]
const NAMED: &[(&str, u32)] = &[
    ("aliceblue", 0xf0f8ff), ("antiquewhite", 0xfaebd7), ("aqua", 0x00ffff), ("aquamarine", 0x7fffd4),
    ("azure", 0xf0ffff), ("beige", 0xf5f5dc), ("bisque", 0xffe4c4), ("black", 0x000000),
    ("blanchedalmond", 0xffebcd), ("blue", 0x0000ff), ("blueviolet", 0x8a2be2), ("brown", 0xa52a2a),
    ("burlywood", 0xdeb887), ("cadetblue", 0x5f9ea0), ("chartreuse", 0x7fff00), ("chocolate", 0xd2691e),
    ("coral", 0xff7f50), ("cornflowerblue", 0x6495ed), ("cornsilk", 0xfff8dc), ("crimson", 0xdc143c),
    ("cyan", 0x00ffff), ("darkblue", 0x00008b), ("darkcyan", 0x008b8b), ("darkgoldenrod", 0xb8860b),
    ("darkgray", 0xa9a9a9), ("darkgreen", 0x006400), ("darkgrey", 0xa9a9a9), ("darkkhaki", 0xbdb76b),
    ("darkmagenta", 0x8b008b), ("darkolivegreen", 0x556b2f), ("darkorange", 0xff8c00),
    ("darkorchid", 0x9932cc), ("darkred", 0x8b0000), ("darksalmon", 0xe9967a), ("darkseagreen", 0x8fbc8f),
    ("darkslateblue", 0x483d8b), ("darkslategray", 0x2f4f4f), ("darkslategrey", 0x2f4f4f),
    ("darkturquoise", 0x00ced1), ("darkviolet", 0x9400d3), ("deeppink", 0xff1493),
    ("deepskyblue", 0x00bfff), ("dimgray", 0x696969), ("dimgrey", 0x696969), ("dodgerblue", 0x1e90ff),
    ("firebrick", 0xb22222), ("floralwhite", 0xfffaf0), ("forestgreen", 0x228b22), ("fuchsia", 0xff00ff),
    ("gainsboro", 0xdcdcdc), ("ghostwhite", 0xf8f8ff), ("gold", 0xffd700), ("goldenrod", 0xdaa520),
    ("gray", 0x808080), ("green", 0x008000), ("greenyellow", 0xadff2f), ("grey", 0x808080),
    ("honeydew", 0xf0fff0), ("hotpink", 0xff69b4), ("indianred", 0xcd5c5c), ("indigo", 0x4b0082),
    ("ivory", 0xfffff0), ("khaki", 0xf0e68c), ("lavender", 0xe6e6fa), ("lavenderblush", 0xfff0f5),
    ("lawngreen", 0x7cfc00), ("lemonchiffon", 0xfffacd), ("lightblue", 0xadd8e6), ("lightcoral", 0xf08080),
    ("lightcyan", 0xe0ffff), ("lightgoldenrodyellow", 0xfafad2), ("lightgray", 0xd3d3d3),
    ("lightgreen", 0x90ee90), ("lightgrey", 0xd3d3d3), ("lightpink", 0xffb6c1), ("lightsalmon", 0xffa07a),
    ("lightseagreen", 0x20b2aa), ("lightskyblue", 0x87cefa), ("lightslategray", 0x778899),
    ("lightslategrey", 0x778899), ("lightsteelblue", 0xb0c4de), ("lightyellow", 0xffffe0),
    ("lime", 0x00ff00), ("limegreen", 0x32cd32), ("linen", 0xfaf0e6), ("magenta", 0xff00ff),
    ("maroon", 0x800000), ("mediumaquamarine", 0x66cdaa), ("mediumblue", 0x0000cd),
    ("mediumorchid", 0xba55d3), ("mediumpurple", 0x9370db), ("mediumseagreen", 0x3cb371),
    ("mediumslateblue", 0x7b68ee), ("mediumspringgreen", 0x00fa9a), ("mediumturquoise", 0x48d1cc),
    ("mediumvioletred", 0xc71585), ("midnightblue", 0x191970), ("mintcream", 0xf5fffa),
    ("mistyrose", 0xffe4e1), ("moccasin", 0xffe4b5), ("navajowhite", 0xffdead), ("navy", 0x000080),
    ("oldlace", 0xfdf5e6), ("olive", 0x808000), ("olivedrab", 0x6b8e23), ("orange", 0xffa500),
    ("orangered", 0xff4500), ("orchid", 0xda70d6), ("palegoldenrod", 0xeee8aa), ("palegreen", 0x98fb98),
    ("paleturquoise", 0xafeeee), ("palevioletred", 0xdb7093), ("papayawhip", 0xffefd5),
    ("peachpuff", 0xffdab9), ("peru", 0xcd853f), ("pink", 0xffc0cb), ("plum", 0xdda0dd),
    ("powderblue", 0xb0e0e6), ("purple", 0x800080), ("rebeccapurple", 0x663399), ("red", 0xff0000),
    ("rosybrown", 0xbc8f8f), ("royalblue", 0x4169e1), ("saddlebrown", 0x8b4513), ("salmon", 0xfa8072),
    ("sandybrown", 0xf4a460), ("seagreen", 0x2e8b57), ("seashell", 0xfff5ee), ("sienna", 0xa0522d),
    ("silver", 0xc0c0c0), ("skyblue", 0x87ceeb), ("slateblue", 0x6a5acd), ("slategray", 0x708090),
    ("slategrey", 0x708090), ("snow", 0xfffafa), ("springgreen", 0x00ff7f), ("steelblue", 0x4682b4),
    ("tan", 0xd2b48c), ("teal", 0x008080), ("thistle", 0xd8bfd8), ("tomato", 0xff6347),
    ("turquoise", 0x40e0d0), ("violet", 0xee82ee), ("wheat", 0xf5deb3), ("white", 0xffffff),
    ("whitesmoke", 0xf5f5f5), ("yellow", 0xffff00), ("yellowgreen", 0x9acd32),
];
