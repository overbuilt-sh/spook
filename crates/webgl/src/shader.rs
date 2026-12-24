use super::Error;

/// Straight-line GLSL ES 1.00. Reject control flow until we can bound its cost.
pub struct Program {
    pub attribute: String,
    pub(super) components: usize,
    pub(super) tail: [f32; 4],
    pub(super) color: [u8; 4],
}

struct Tokens<'a>(&'a str);

impl<'a> Tokens<'a> {
    fn skip(&mut self) -> Option<()> {
        loop {
            self.0 = self.0.trim_start_matches(|c: char| c.is_ascii_whitespace());
            if let Some(rest) = self.0.strip_prefix("//") {
                self.0 = rest.split_once('\n').map_or("", |(_, s)| s);
            } else if let Some(rest) = self.0.strip_prefix("/*") {
                self.0 = rest.split_once("*/")?.1;
            } else {
                return Some(());
            }
        }
    }

    fn next(&mut self) -> Option<&'a str> {
        self.skip()?;
        let first = *self.0.as_bytes().first()?;
        let n = if first.is_ascii_alphabetic() || first == b'_' {
            self.0.bytes().take_while(|c| c.is_ascii_alphanumeric() || *c == b'_').count()
        } else if first.is_ascii_digit() || first == b'.' {
            self.0.bytes().take_while(|c| c.is_ascii_digit() || *c == b'.').count()
        } else {
            1
        };
        let (word, rest) = self.0.split_at(n);
        self.0 = rest;
        Some(word)
    }

    fn expect(&mut self, words: &str) -> Option<()> {
        for word in words.split_ascii_whitespace() {
            if self.next()? != word {
                return None;
            }
        }
        Some(())
    }

    fn scalar(&mut self) -> Option<f32> {
        let word = self.next()?;
        let (sign, number) = if word == "-" { (-1., self.next()?) } else { (1., word) };
        let value: f32 = number.parse().ok()?;
        (number.contains('.') && value.is_finite()).then_some(sign * value)
    }

    fn finish(&mut self) -> Option<()> {
        self.expect("; }")?;
        self.skip()?;
        self.0.is_empty().then_some(())
    }
}

impl Program {
    pub fn link(vertex: &str, fragment: &str) -> Result<Self, Error> {
        if [vertex, fragment].iter().any(|s| s.len() > 65536 || !s.is_ascii()) {
            return Err(Error::InvalidValue);
        }
        Self::parse(Tokens(vertex), Tokens(fragment)).ok_or(Error::InvalidOperation)
    }

    fn parse(mut v: Tokens<'_>, mut f: Tokens<'_>) -> Option<Self> {
        v.expect("attribute")?;
        let components = match v.next()? {
            "vec2" => 2,
            "vec3" => 3,
            "vec4" => 4,
            _ => return None,
        };
        let name = v.next()?;
        if name.len() > 256
            || !name.as_bytes()[0].is_ascii_alphabetic()
            || name.starts_with("gl_")
            || name.contains("__")
            || matches!(
                name,
                "void" | "attribute" | "vec2" | "vec3" | "vec4" | "float" | "main" | "uniform" | "varying"
            )
        {
            return None;
        }
        v.expect("; void main ( ) { gl_Position =")?;
        let mut tail = [0.; 4];
        if components == 4 {
            v.expect(name)?;
        } else {
            v.expect("vec4 (")?;
            v.expect(name)?;
            for lane in &mut tail[components..] {
                v.expect(",")?;
                *lane = v.scalar()?;
            }
            v.expect(")")?;
        }
        v.finish()?;
        f.expect("precision")?;
        if !matches!(f.next()?, "lowp" | "mediump" | "highp") {
            return None;
        }
        f.expect("float ; void main ( ) { gl_FragColor = vec4 (")?;
        let mut color = [0; 4];
        for (i, lane) in color.iter_mut().enumerate() {
            if i > 0 {
                f.expect(",")?;
            }
            *lane = (f.scalar()?.clamp(0., 1.) * 255.).round() as u8;
        }
        f.expect(")")?;
        f.finish()?;
        Some(Self { attribute: name.into(), components, tail, color })
    }
}
