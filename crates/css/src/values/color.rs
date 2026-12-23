//! <https://drafts.csswg.org/css-color/>

use crate::syntax::{Cursor, Token, tokenize};

/// A non-premultiplied sRGB color.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
        let mut ahead = *cursor;
        let color = match ahead.next()? {
            Token::Hash(digits) => Self::from_hex(digits)?,
            Token::Ident(name) => Self::from_name(&name.to_ascii_lowercase())?,
            Token::Function(name) => {
                let mut body = ahead.block(&Token::CloseParen);
                match name.as_str() {
                    "rgb" | "rgba" => rgb_function(body)?,
                    "hsl" | "hsla" => hsl_function(body)?,
                    // Pages are always shown in the light scheme.
                    "light-dark" => {
                        body.skip_whitespace();
                        Self::parse(&mut body)?
                    }
                    _ => return None,
                }
            }
            _ => return None,
        };
        *cursor = ahead;
        Some(color)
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

    fn from_name(name: &str) -> Option<Self> {
        if name == "transparent" {
            return Some(Self::TRANSPARENT);
        }
        NAMED.iter().find(|(n, _)| *n == name).map(|(_, rgb)| Self::hex(*rgb))
    }
}

enum Component {
    Number(f32),
    Percent(f32),
}

/// Reads the components of a color function in either the comma or the space
/// separated syntax. The fourth, if any, is alpha.
fn components(mut cursor: Cursor) -> Option<([Component; 3], f32)> {
    let mut values = Vec::new();
    while let Some(token) = cursor.next() {
        values.push(match token {
            Token::Whitespace | Token::Comma | Token::Delim('/') => continue,
            Token::Number(n) => Component::Number(*n),
            Token::Percentage(p) => Component::Percent(*p),
            Token::Dimension(n, unit) => Component::Number(match unit.as_str() {
                "deg" => *n,
                "turn" => n * 360.0,
                "rad" => n.to_degrees(),
                "grad" => n * 0.9,
                _ => return None,
            }),
            Token::Ident(word) if word.eq_ignore_ascii_case("none") => Component::Number(0.0),
            _ => return None,
        });
    }
    let alpha = match values.len() {
        3 => 1.0,
        4 => match values.pop()? {
            Component::Number(n) => n,
            Component::Percent(p) => p / 100.0,
        },
        _ => return None,
    };
    Some((values.try_into().ok()?, alpha.clamp(0.0, 1.0)))
}

fn byte(value: f32) -> u8 {
    value.round().clamp(0.0, 255.0) as u8
}

fn rgb_function(cursor: Cursor) -> Option<Color> {
    let (rgb, alpha) = components(cursor)?;
    let [r, g, b] = rgb.map(|c| match c {
        Component::Number(n) => byte(n),
        Component::Percent(p) => byte(p * 2.55),
    });
    Some(Color { r, g, b, a: byte(alpha * 255.0) })
}

fn hsl_function(cursor: Cursor) -> Option<Color> {
    let (hsl, alpha) = components(cursor)?;
    let [h, s, l] = hsl.map(|c| match c {
        Component::Number(n) | Component::Percent(n) => n,
    });
    let (s, l) = (s.clamp(0.0, 100.0) / 100.0, l.clamp(0.0, 100.0) / 100.0);
    let channel = |n: f32| {
        let k = (n + h / 30.0).rem_euclid(12.0);
        let a = s * l.min(1.0 - l);
        byte(255.0 * (l - a * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0)))
    };
    Some(Color { r: channel(0.0), g: channel(8.0), b: channel(4.0), a: byte(alpha * 255.0) })
}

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
