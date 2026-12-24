//! <https://html.spec.whatwg.org/multipage/browsers.html#sandboxing>

/// What a document in a sandbox may do all the same. One that is in none may
/// do everything.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sandbox(u16);

const WORDS: [&str; 14] = [
    "allow-scripts",
    "allow-same-origin",
    "allow-forms",
    "allow-popups",
    "allow-popups-to-escape-sandbox",
    "allow-top-navigation",
    "allow-top-navigation-by-user-activation",
    "allow-top-navigation-to-custom-protocols",
    "allow-modals",
    "allow-downloads",
    "allow-orientation-lock",
    "allow-pointer-lock",
    "allow-presentation",
    "allow-storage-access-by-user-activation",
];

impl Sandbox {
    /// The words that mean something.
    pub const WORDS: &[&str] = &WORDS;

    pub const SCRIPTS: Self = Self(1);
    pub const SAME_ORIGIN: Self = Self(1 << 1);
    pub const FORMS: Self = Self(1 << 2);
    pub const POPUPS: Self = Self(1 << 3);
    pub const POPUPS_ESCAPE: Self = Self(1 << 4);
    pub const TOP_NAVIGATION: Self = Self(1 << 5);
    pub const TOP_NAVIGATION_BY_USER: Self = Self(1 << 6);
    pub const TOP_NAVIGATION_TO_CUSTOM: Self = Self(1 << 7);
    pub const MODALS: Self = Self(1 << 8);
    pub const DOWNLOADS: Self = Self(1 << 9);
    pub const POINTER_LOCK: Self = Self(1 << 11);
    pub const STORAGE_ACCESS: Self = Self(1 << 13);

    /// No sandbox.
    pub const OPEN: Self = Self(u16::MAX);

    /// The words of a `sandbox` attribute or directive.
    pub fn parse<'a>(words: impl IntoIterator<Item = &'a str>) -> Self {
        let known = |word: &str| WORDS.iter().position(|known| known.eq_ignore_ascii_case(word));
        Self(words.into_iter().filter_map(known).fold(0, |all, index| all | 1 << index))
    }

    pub fn allows(self, what: Self) -> bool {
        self.0 & what.0 != 0
    }

    pub fn is_open(self) -> bool {
        self == Self::OPEN
    }

    /// What two sandboxes around each other allow.
    pub fn and(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }

    /// The words that `sandbox` understands, for scripts to ask.
    pub fn words() -> &'static [&'static str] {
        &WORDS
    }
}

impl Default for Sandbox {
    fn default() -> Self {
        Self::OPEN
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sandboxes_only_get_smaller() {
        let inner = Sandbox::parse("ALLOW-scripts  nonsense allow-forms".split_ascii_whitespace());
        assert!(inner.allows(Sandbox::SCRIPTS) && !inner.allows(Sandbox::SAME_ORIGIN));
        let both = inner.and(Sandbox::parse(["allow-same-origin", "allow-scripts"]));
        assert!(both.allows(Sandbox::SCRIPTS));
        assert!(!both.allows(Sandbox::FORMS) && !both.allows(Sandbox::SAME_ORIGIN));
        assert_eq!(Sandbox::OPEN.and(inner), inner);
        assert!(Sandbox::OPEN.is_open() && !inner.is_open());
    }
}
