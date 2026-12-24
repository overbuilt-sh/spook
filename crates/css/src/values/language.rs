//! The language of text: <https://html.spec.whatwg.org/multipage/dom.html#language>

/// What fonts and line breaking have to know of a language tag, small enough to
/// be part of every key: the language itself, its script and its region. Parts
/// that are missing or not well-formed are empty.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Language {
    name: [u8; 3],
    script: [u8; 4],
    region: [u8; 3],
}

fn part<const N: usize>(text: &str) -> [u8; N] {
    let mut part = [0; N];
    part.iter_mut().zip(text.bytes()).for_each(|(to, from)| *to = from.to_ascii_lowercase());
    part
}

fn text(part: &[u8]) -> &str {
    let end = part.iter().position(|byte| *byte == 0).unwrap_or(part.len());
    std::str::from_utf8(&part[..end]).unwrap_or_default()
}

impl Language {
    /// Reads a tag: <https://www.rfc-editor.org/rfc/rfc5646#section-2.1>
    pub fn new(tag: &str) -> Self {
        let mut parts = tag.trim().split(['-', '_']);
        let is_word = |part: &str| part.bytes().all(|byte| byte.is_ascii_alphabetic());
        let name = parts.next().filter(|name| matches!(name.len(), 2..=3) && is_word(name));
        let Some(name) = name else { return Self::default() };
        let mut new = Self { name: part(name), ..Self::default() };
        // Older kinds of the same language can come in between.
        for next in parts.take_while(|part| part.len() > 1) {
            match next.len() {
                4 if is_word(next) && new.script[0] == 0 && new.region[0] == 0 => new.script = part(next),
                2 if is_word(next) && new.region[0] == 0 => new.region = part(next),
                3 if next.bytes().all(|byte| byte.is_ascii_digit()) => new.region = part(next),
                _ => {}
            }
        }
        new
    }

    pub fn is_known(self) -> bool {
        self.name[0] != 0
    }

    /// In lower case, like the others.
    pub fn name(&self) -> &str {
        text(&self.name)
    }

    pub fn script(&self) -> &str {
        text(&self.script)
    }

    pub fn region(&self) -> &str {
        text(&self.region)
    }

    /// The tag again, with only these parts.
    pub fn tag(&self) -> String {
        let parts = [self.name(), self.script(), self.region()];
        parts.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join("-")
    }
}

#[cfg(test)]
mod tests {
    use super::Language;

    #[test]
    fn tags() {
        let parts = |tag: &str| {
            let language = Language::new(tag);
            [language.name(), language.script(), language.region()].map(str::to_owned)
        };
        assert_eq!(parts("en"), ["en", "", ""]);
        assert_eq!(parts("zh-Hant-TW"), ["zh", "hant", "tw"]);
        assert_eq!(parts("ZH_tw"), ["zh", "", "tw"]);
        assert_eq!(parts("zh-yue-HK"), ["zh", "", "hk"]);
        assert_eq!(parts("es-419"), ["es", "", "419"]);
        // What follows a single letter is an extension.
        assert_eq!(parts("ar-u-nu-latn"), ["ar", "", ""]);
        for wrong in ["", "x-klingon", "العربية", "e", "english"] {
            assert!(!Language::new(wrong).is_known(), "{wrong}");
        }
        assert_eq!(Language::new("zh-Hant-TW").tag(), "zh-hant-tw");
    }
}
