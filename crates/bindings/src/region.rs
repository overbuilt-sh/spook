//! What a page may know about where its user is from.

/// The user's languages and time zone.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Region {
    /// Language tags such as "en-GB", the preferred one first. Never empty.
    languages: Vec<String>,
    /// A name of the IANA database, such as "Europe/Berlin".
    time_zone: String,
}

impl Default for Region {
    /// The same everywhere, so that results can be repeated.
    fn default() -> Self {
        Self::new(["en-US"], "UTC")
    }
}

impl Region {
    /// Sites are only told of this many languages, as a long list gives away
    /// who the user is.
    const MOST: usize = 8;

    /// Takes the languages in order of preference, as systems write them.
    /// Whatever is no language or time zone is left out.
    pub fn new<'a>(languages: impl IntoIterator<Item = &'a str>, time_zone: &str) -> Self {
        let mut tags: Vec<String> = Vec::new();
        for tag in languages.into_iter().filter_map(tag) {
            if !tags.contains(&tag) {
                tags.push(tag);
            }
        }
        // A language follows the last of its regional variants.
        let mut languages = Vec::new();
        for (i, tag) in tags.iter().enumerate() {
            languages.push(tag.clone());
            let base = base(tag);
            let is_last = tags[i + 1..].iter().all(|later| self::base(later) != base);
            if is_last && !tags.iter().any(|tag| tag == base) {
                languages.push(base.to_owned());
            }
        }
        languages.truncate(Self::MOST);
        if languages.is_empty() {
            languages = vec!["en-US".to_owned(), "en".to_owned()];
        }
        let is_zone = |c: char| c.is_ascii_alphanumeric() || matches!(c, '/' | '_' | '-' | '+' | ':');
        let is_known = !time_zone.is_empty() && time_zone.len() <= 64 && time_zone.chars().all(is_zone);
        Self { languages, time_zone: if is_known { time_zone } else { "UTC" }.to_owned() }
    }

    pub fn languages(&self) -> &[String] {
        &self.languages
    }

    pub fn locale(&self) -> &str {
        &self.languages[0]
    }

    pub fn time_zone(&self) -> &str {
        &self.time_zone
    }

    /// The value of the `Accept-Language` header:
    /// <https://www.rfc-editor.org/rfc/rfc9110#section-12.5.4>
    pub fn accept_language(&self) -> String {
        let weighed = self.languages.iter().enumerate().map(|(i, language)| match i {
            0 => language.clone(),
            _ => format!("{language};q=0.{}", 10 - i),
        });
        weighed.collect::<Vec<_>>().join(",")
    }
}

fn base(tag: &str) -> &str {
    tag.split('-').next().unwrap_or(tag)
}

/// A language tag from something like "en_GB.UTF-8".
fn tag(text: &str) -> Option<String> {
    let tag = text.split(['.', '@']).next()?.trim().replace('_', "-");
    let is_part =
        |part: &str| (1..=8).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_alphanumeric());
    let language = base(&tag);
    let is_language = matches!(language.len(), 2 | 3) && language.bytes().all(|b| b.is_ascii_alphabetic());
    (is_language && tag.len() <= 35 && tag.split('-').all(is_part)).then_some(tag)
}

#[cfg(test)]
mod tests {
    use super::Region;

    #[test]
    fn languages_come_with_their_plain_forms() {
        let region = Region::new(["en-LB", "ar-LB", "en-GB", "fr"], "Asia/Beirut");
        assert_eq!(region.languages(), ["en-LB", "ar-LB", "ar", "en-GB", "en", "fr"]);
        assert_eq!(region.accept_language(), "en-LB,ar-LB;q=0.9,ar;q=0.8,en-GB;q=0.7,en;q=0.6,fr;q=0.5");
        assert_eq!((region.locale(), region.time_zone()), ("en-LB", "Asia/Beirut"));
    }

    #[test]
    fn nonsense_from_the_system_is_left_out() {
        let region = Region::new(["C", "", "de_AT.UTF-8", "de-AT", "x\r\nCookie: a", "POSIX"], "a b");
        assert_eq!((region.accept_language().as_str(), region.time_zone()), ("de-AT,de;q=0.9", "UTC"));
        assert_eq!(Region::new(["C"], "").accept_language(), "en-US,en;q=0.9");
        assert_eq!(Region::new(["C"], ""), Region::default());
    }
}
