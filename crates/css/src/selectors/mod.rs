//! <https://drafts.csswg.org/selectors/>

pub mod dependencies;
pub mod marks;
mod matching;
pub mod names;
mod parser;
pub mod scope;

pub use matching::{
    Facts, Having, Known, Sought, Tree, having_state, matches, matches_around, matches_states,
};
pub(crate) use matching::{speaks, work};
pub(crate) use parser::parse_nth;
pub use parser::{
    named_view_pseudo, parse_nested_selectors, parse_scoped_selectors, parse_selector_list, parse_selectors,
    pseudo_element_name, supports_selector, uses_has, valid_view_type,
};
use spook_dom::{Element, Namespace, NodeId};
use std::rc::Rc;

/// (ids; classes, attributes and pseudo-classes; types)
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Specificity(pub u32, pub u32, pub u32);

impl Specificity {
    fn plus(self, other: Self) -> Self {
        Self(self.0 + other.0, self.1 + other.1, self.2 + other.2)
    }
}

/// The names that a style sheet has for namespaces:
/// <https://drafts.csswg.org/css-namespaces/>
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Namespaces {
    /// The one that types without a prefix are in.
    pub default: Option<Namespace>,
    named: Vec<(String, Namespace)>,
}

impl Namespaces {
    /// Without a prefix this is the default from now on.
    pub fn declare(&mut self, prefix: Option<String>, address: &str) {
        let namespace = Namespace::from_uri(address);
        let Some(prefix) = prefix else {
            self.default = Some(namespace);
            return;
        };
        self.named.retain(|(name, _)| *name != prefix);
        self.named.push((prefix, namespace));
    }

    pub fn find(&self, prefix: &str) -> Option<&Namespace> {
        self.named.iter().find(|(name, _)| name == prefix).map(|(_, namespace)| namespace)
    }

    /// All of them, with their prefixes.
    pub fn all(&self) -> impl Iterator<Item = (Option<&str>, &Namespace)> {
        let named = self.named.iter().map(|(name, namespace)| (Some(name.as_str()), namespace));
        self.default.iter().map(|namespace| (None, namespace)).chain(named)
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
    /// The local name.
    pub name: String,
    /// The one that it has to be in, unless `*|` allows any.
    pub namespace: Option<Namespace>,
    pub operator: AttributeMatch,
    pub value: String,
    pub ignore_case: bool,
    /// Whether the case does not matter on HTML elements either.
    pub ignore_case_in_html: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PseudoClass {
    Root,
    Empty,
    Link,
    /// `an+b`, counted from the start or the end, over all siblings or only
    /// those of the same type or in a list.
    Nth {
        a: i32,
        b: i32,
        from_end: bool,
        of_type: bool,
        of: Option<SelectorList>,
    },
    OnlyChild,
    /// None for the plain pseudo-class, an empty list for the wildcard.
    ViewTypes(Option<Vec<String>>),
    OnlyOfType,
    /// `h1` and so on, of these levels or all.
    Heading(Vec<u32>),
    Not(SelectorList),
    Is(SelectorList),
    /// `:is()` with no specificity.
    Where(SelectorList),
    /// `&`, which stands for the selectors of the rule around this one, or
    /// for the root of what is styled:
    /// <https://drafts.csswg.org/css-nesting/#nest-selector>
    Nesting(Option<Rc<SelectorList>>),
    /// Whether there is an element that matches one of these, seen from this
    /// one. The combinator goes before the first compound.
    Has(Vec<Rc<marks::Relative>>),
    /// Language ranges, in lower case.
    Lang(Vec<String>),
    /// Whether text runs from right to left.
    Dir(bool),
    State(State),
    /// A case-sensitive identifier in the component's DOMString state set.
    CustomState(Box<[u16]>),
    /// The element that the shadow tree of the style sheet belongs to, if it
    /// matches this: <https://drafts.csswg.org/css-scoping/#host-selector>
    Host(Option<SelectorList>),
    /// The same, if it or something around it matches this.
    HostContext(SelectorList),
    /// A slot that something is in.
    HasSlotted,
    /// Valid, but never true: `:visited` tells nobody anything.
    Never,
}

impl PseudoClass {
    fn names_host(&self) -> bool {
        match self {
            Self::Host(_) | Self::HostContext(_) | Self::Nesting(None) | Self::State(State::Scope) => true,
            Self::Is(list) | Self::Where(list) => list.0.iter().any(|s| s.subject.names_host()),
            Self::Nesting(Some(list)) => list.0.iter().any(|s| s.subject.names_host()),
            _ => false,
        }
    }
}

/// What an element is like at the moment, which its attributes may not show.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum State {
    Hover,
    Active,
    Focus,
    FocusVisible,
    FocusWithin,
    Target,
    Checked,
    Default,
    Indeterminate,
    Enabled,
    Disabled,
    PlaceholderShown,
    ReadWrite,
    ReadOnly,
    Required,
    Optional,
    Valid,
    Invalid,
    UserValid,
    UserInvalid,
    InRange,
    OutOfRange,
    Defined,
    PopoverOpen,
    Modal,
    Fullscreen,
    Open,
    Playing,
    Paused,
    Seeking,
    Muted,
    Buffering,
    Stalled,
    /// The element that a query started from, or the root of an `@scope`.
    Scope,
}

/// Parts of an element that have a style of their own.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PseudoElement {
    Before,
    After,
    Marker,
    FirstLetter,
    /// Only what applies to it is among its declarations.
    FirstLine,
    Placeholder,
    /// What is between something on top of the page and the page.
    Backdrop,
    ScrollMarker,
    ScrollMarkerGroup,
    ColumnMarker,
    CurrentColumnMarker,
    Cue,
    /// All in a `<details>` but its summary:
    /// <https://drafts.csswg.org/css-pseudo-4/#details-content-pseudo>
    DetailsContent,
    /// The options of a `<select>` that opens:
    /// <https://drafts.csswg.org/css-forms-1/#picker-pseudo>
    Picker,
    PickerIcon,
    /// Next to an `<option>` that may be chosen.
    Checkmark,
    /// The button of an `<input type=file>`.
    FileButton,
    /// What the thumb of an `<input type=range>` moves on, and the thumb.
    SliderTrack,
    SliderThumb,
    /// This is not among the parts of a style, but made for what is selected.
    Selection,
    /// The same for the text that an address names:
    /// <https://drafts.csswg.org/css-pseudo-4/#selectordef-target-text>
    TargetText,
    /// `::-webkit-scrollbar` and what is in it. Nothing but the bar asks for
    /// these, once it shows.
    Bar(BarPart),
    /// `::-webkit-progress-value` and the like.
    Gauge(GaugePart),
    /// Named by `Selector::highlight`, styled only when painting text.
    Highlight,
    ViewTransition,
    ViewGroup(u16),
    ViewPair(u16),
    ViewOld(u16),
    ViewNew(u16),
    /// What WebKit has for the arrows in fields for numbers. It only says whether
    /// there are any, as a part of the style of the element.
    SpinButton,
    /// Valid, but not supported yet, including more complex cue selectors.
    Other,
}

/// A part of a scroll bar that pages can name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BarPart {
    Whole,
    Thumb,
    /// While the mouse is there.
    HoveredThumb,
    Track,
    /// Valid, but nothing shows it.
    Rest,
}

/// A part of a `<progress>` or `<meter>` that pages can name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GaugePart {
    Rail,
    Value,
    /// The value of a `<meter>`, by how good it is.
    Best,
    Middling,
    Worst,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CueSelector {
    Tag { name: Rc<str>, class: Option<Rc<str>> },
    Past,
    Future,
    Class(Rc<str>),
    Language(Rc<[String]>),
    Voice { name: Rc<str>, ignore_case: bool },
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Compound {
    /// The numbers of the tag, ids, classes and attributes, once they have any.
    /// The most selective comes first.
    pub names: Option<Box<[names::Name]>>,
    pub tag: Option<String>,
    /// The one that an element has to be in, if that matters.
    pub namespace: Option<Namespace>,
    pub ids: Vec<String>,
    pub classes: Vec<String>,
    pub attributes: Vec<AttributeSelector>,
    pub pseudo_classes: Vec<PseudoClass>,
    /// Only in the subject of a selector.
    pub reach: Option<Box<Reach>>,
    pub pseudo_element: Option<PseudoElement>,
    /// A pseudo-element of that one, which only `::details-content` and
    /// `::picker()` have.
    pub nested: Option<PseudoElement>,
    /// State of the generated marker, independent of its originating element.
    pub current_marker: bool,
    /// Matched against WebVTT nodes, independently of the video element.
    pub cue_selector: Option<CueSelector>,
}

/// Elements of another tree, which the rest of a compound leads to.
#[derive(Clone, Debug, PartialEq)]
pub enum Reach {
    /// What is in a slot: <https://drafts.csswg.org/css-scoping/#slotted-pseudo>
    Slotted(SelectorList),
    /// <https://drafts.csswg.org/css-shadow-parts/#part>
    Part {
        names: Vec<String>,
        state: Vec<PseudoClass>,
    },
    ViewTransition {
        kind: String,
        name: Option<String>,
        classes: Vec<String>,
        only_child: bool,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Selector {
    pub subject: Compound,
    /// The case-sensitive argument of `::highlight()`, or `None` for all of them.
    pub highlight: Option<Rc<str>>,
    /// The rest of the selector, nearest compound first.
    pub ancestry: Vec<(Combinator, Compound)>,
    pub specificity: Specificity,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SelectorList(pub Vec<Selector>);

/// A selector such as `li.done` or `[data-id="7"]`, which scripts look for all
/// the time.
pub struct Plain<'a> {
    tag: Option<&'a str>,
    /// What elements in HTML are compared with.
    lower: Option<String>,
    classes: &'a [String],
    attributes: &'a [AttributeSelector],
}

impl Plain<'_> {
    /// An attribute without a namespace and the exact value that it has to have,
    /// if there is one.
    pub fn wanted_value(&self) -> Option<(&str, &str)> {
        let is_exact = |wanted: &&AttributeSelector| {
            wanted.operator == AttributeMatch::Equals
                && wanted.namespace == Some(Namespace::None)
                && !(wanted.ignore_case || wanted.ignore_case_in_html)
                // HTML ignores the case of names, and other elements do not.
                && !wanted.name.bytes().any(|b| b.is_ascii_uppercase())
        };
        self.attributes.iter().find(is_exact).map(|wanted| (&*wanted.name, &*wanted.value))
    }

    pub fn matches(&self, element: &Element) -> bool {
        let tag = if element.namespace == Namespace::Html { self.lower.as_deref() } else { self.tag };
        tag.is_none_or(|tag| tag == element.name)
            && self.classes.iter().all(|class| element.has_class(class))
            && self.attributes.iter().all(|wanted| matching::matches_attribute(wanted, element))
    }
}

impl SelectorList {
    /// Whether an element matches any of these. Pseudo-elements never do.
    pub fn matches(&self, tree: &Tree, id: NodeId) -> bool {
        self.elements().any(|s| matches(s, tree, id))
    }

    /// Those that are not for a pseudo-element.
    fn elements(&self) -> impl Iterator<Item = &Selector> {
        self.0.iter().filter(|s| s.subject.pseudo_element.is_none() && s.subject.reach.is_none())
    }

    /// `&` where no rule is around: the root of what is styled.
    pub fn root() -> Self {
        let subject = Compound::root();
        let specificity = Specificity::default();
        Self(vec![Selector { subject, highlight: None, ancestry: Vec::new(), specificity }])
    }

    /// The ids of which an element needs one to match this, unless it could
    /// match without any.
    pub fn wanted_ids(&self) -> Option<Vec<&str>> {
        self.0.iter().map(|selector| selector.subject.ids.first().map(String::as_str)).collect()
    }

    /// The id of an element that all matches are below, if this says so.
    pub fn outer_id(&self) -> Option<&str> {
        let [selector] = self.0.as_slice() else { return None };
        let mut around = selector
            .ancestry
            .iter()
            .take_while(|(combinator, _)| matches!(combinator, Combinator::Descendant | Combinator::Child));
        around.find_map(|(_, compound)| compound.ids.first()).map(String::as_str)
    }

    /// The same as a tag, classes and attributes, if this asks for nothing else.
    pub fn plain(&self) -> Option<Plain<'_>> {
        let [Selector { subject, ancestry, .. }] = self.0.as_slice() else { return None };
        let is_plain = ancestry.is_empty()
            && subject.namespace.is_none()
            && subject.ids.is_empty()
            && subject.pseudo_classes.is_empty()
            && subject.reach.is_none()
            && subject.pseudo_element.is_none();
        let tag = subject.tag.as_deref();
        is_plain.then(|| Plain {
            tag,
            lower: tag.map(str::to_ascii_lowercase),
            classes: &subject.classes,
            attributes: &subject.attributes,
        })
    }

    /// Whether this is only about elements of its own tree.
    pub fn is_plain(&self) -> bool {
        self.elements().count() == self.0.len()
    }

    fn max_specificity(&self) -> Specificity {
        self.0.iter().map(|s| s.specificity).max().unwrap_or_default()
    }
}

impl Compound {
    fn root() -> Self {
        Self { pseudo_classes: vec![PseudoClass::Nesting(None)], ..Self::default() }
    }

    fn specificity(&self) -> Specificity {
        let (cue_class, cue_type) = match &self.cue_selector {
            Some(CueSelector::Tag { class, .. }) => (u32::from(class.is_some()), 1),
            Some(CueSelector::Voice { .. }) => (1, 1),
            Some(_) => (1, 0),
            None => (0, 0),
        };
        let simple = Specificity(
            self.ids.len() as u32,
            (self.classes.len() + self.attributes.len()) as u32 + u32::from(self.current_marker) + cue_class,
            u32::from(self.tag.is_some())
                + u32::from(self.pseudo_element.is_some())
                + u32::from(self.nested.is_some())
                + cue_type
                + u32::from(self.pseudo_element == Some(PseudoElement::ColumnMarker)),
        );
        let (inside, state) = match self.reach.as_deref() {
            Some(Reach::Slotted(list)) => (list.max_specificity().plus(Specificity(0, 0, 1)), [].as_slice()),
            Some(Reach::Part { state, .. }) => (Specificity(0, 0, 1), state.as_slice()),
            Some(Reach::ViewTransition { kind, name, classes, only_child }) => {
                let named = kind == "view-transition" || name.is_some() || !classes.is_empty();
                (Specificity(0, u32::from(*only_child), u32::from(named)), [].as_slice())
            }
            None => (Specificity::default(), [].as_slice()),
        };
        self.pseudo_classes.iter().chain(state).fold(simple.plus(inside), |sum, pseudo| {
            sum.plus(match pseudo {
                PseudoClass::Not(list) | PseudoClass::Is(list) => list.max_specificity(),
                PseudoClass::Where(_) | PseudoClass::Nesting(None) => Specificity::default(),
                PseudoClass::Nesting(Some(list)) => {
                    list.elements().map(|s| s.specificity).max().unwrap_or_default()
                }
                PseudoClass::Has(list) => {
                    list.iter().map(|relative| relative.1.specificity).max().unwrap_or_default()
                }
                PseudoClass::Nth { of: Some(list), .. } => Specificity(0, 1, 0).plus(list.max_specificity()),
                PseudoClass::Host(Some(list)) | PseudoClass::HostContext(list) => {
                    Specificity(0, 1, 0).plus(list.max_specificity())
                }
                _ => Specificity(0, 1, 0),
            })
        })
    }

    /// Whether this can match the element that a shadow tree belongs to from
    /// inside, which only few selectors can.
    pub fn names_host(&self) -> bool {
        self.pseudo_classes.iter().any(PseudoClass::names_host)
    }

    /// The selectors of the rule around this one, if there is just one and
    /// this has to match it.
    pub fn only_parent(&self) -> Option<&Self> {
        self.pseudo_classes.iter().find_map(|pseudo| {
            let PseudoClass::Nesting(Some(parent)) = pseudo else { return None };
            if let [selector] = parent.0.as_slice() { Some(&selector.subject) } else { None }
        })
    }
}
