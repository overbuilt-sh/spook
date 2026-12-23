//! <https://drafts.csswg.org/selectors/>

mod matching;
mod parser;

pub use matching::{Tree, matches};
pub use parser::{parse_selector_list, parse_selectors};

/// (ids; classes, attributes and pseudo-classes; types)
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Specificity(pub u32, pub u32, pub u32);

impl Specificity {
    fn plus(self, other: Self) -> Self {
        Self(self.0 + other.0, self.1 + other.1, self.2 + other.2)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Combinator {
    Descendant,
    Child,
    NextSibling,
    SubsequentSibling,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttributeMatch {
    Exists,
    Equals,
    Includes,
    DashMatch,
    Prefix,
    Suffix,
    Substring,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AttributeSelector {
    pub name: String,
    pub operator: AttributeMatch,
    pub value: String,
    pub ignore_case: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PseudoClass {
    Root,
    Empty,
    Link,
    /// `an+b`, counted from the start or the end, over all siblings or only
    /// those of the same type.
    Nth {
        a: i32,
        b: i32,
        from_end: bool,
        of_type: bool,
    },
    OnlyChild,
    Not(SelectorList),
    Is(SelectorList),
    /// `:is()` with no specificity.
    Where(SelectorList),
    /// Language ranges, in lower case.
    Lang(Vec<String>),
    /// Valid, but never true yet: `:hover`, `:focus` and so on.
    Never,
}

/// Parts of an element that have a style of their own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PseudoElement {
    Before,
    After,
    Marker,
    FirstLetter,
    /// Valid, but not supported yet: `::selection`, `::placeholder` and so on.
    Other,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Compound {
    pub tag: Option<String>,
    pub ids: Vec<String>,
    pub classes: Vec<String>,
    pub attributes: Vec<AttributeSelector>,
    pub pseudo_classes: Vec<PseudoClass>,
    /// Only in the subject of a selector.
    pub pseudo_element: Option<PseudoElement>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Selector {
    pub subject: Compound,
    /// The rest of the selector, nearest compound first.
    pub ancestry: Vec<(Combinator, Compound)>,
    pub specificity: Specificity,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SelectorList(pub Vec<Selector>);

impl SelectorList {
    fn max_specificity(&self) -> Specificity {
        self.0.iter().map(|s| s.specificity).max().unwrap_or_default()
    }
}

impl Compound {
    fn specificity(&self) -> Specificity {
        let simple = Specificity(
            self.ids.len() as u32,
            (self.classes.len() + self.attributes.len()) as u32,
            u32::from(self.tag.is_some()) + u32::from(self.pseudo_element.is_some()),
        );
        self.pseudo_classes.iter().fold(simple, |sum, pseudo| {
            sum.plus(match pseudo {
                PseudoClass::Not(list) | PseudoClass::Is(list) => list.max_specificity(),
                PseudoClass::Where(_) => Specificity::default(),
                _ => Specificity(0, 1, 0),
            })
        })
    }
}
