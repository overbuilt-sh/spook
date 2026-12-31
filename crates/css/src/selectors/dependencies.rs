//! Which elements may start or stop to match a selector when something about
//! an element changes.

use super::marks::Relative;
use super::names::{Name, Names};
use super::scope::ScopeRule;
use super::{Combinator, Compound, PseudoClass, Reach, Selector, SelectorList, State};
use crate::hash::{FastMap, FastSet};
use std::rc::Rc;

/// Something about an element that a selector asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Feature {
    Name(Name),
    State(State),
    CustomState,
    Link,
    ViewTransition,
    Slotted,
    Has(*const Relative),
}

/// Where the elements that a selector is about are, seen from one that it
/// asks something of.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Place {
    Same,
    Inside,
    /// Siblings that come later.
    After,
    InsideAfter,
    /// Any sibling, and what is in them.
    Around,
}

impl Place {
    /// Seen from what is before a combinator, if this is what is seen from
    /// the element after it.
    fn before(self, combinator: Combinator) -> Self {
        match (combinator, self) {
            (Combinator::Descendant | Combinator::Child, _) => Self::Inside,
            (_, Self::Same | Self::After) => Self::After,
            (_, Self::Inside | Self::InsideAfter) => Self::InsideAfter,
            (_, Self::Around) => Self::Around,
        }
    }
}

/// Elements that may be affected: where they are, and a name they all have.
pub type Target = (Place, Option<Name>);

/// What to know about a `:has()`.
pub struct Having {
    pub relative: Rc<Relative>,
    /// Whether elements without any of the names can make a difference.
    pub is_open: bool,
    /// Whether elements anywhere can make a difference, as `:is(.a .b)` looks
    /// at what is around the element with the `:has()` as well.
    pub is_far: bool,
    /// Whether it looks at siblings.
    pub has_siblings: bool,
}

#[derive(Default)]
pub struct Dependencies {
    /// With a name that an element has to have for that to matter, which is one
    /// of these. `None` if there are many, or if it matters for any element.
    features: FastMap<Feature, Option<Vec<Name>>>,
    /// By what is asked of an element, and a name that it has to have for that
    /// to matter. For names there is none, as that one may change as well.
    targets: FastMap<(Feature, Option<Name>), FastSet<Target>>,
    pub having: Vec<Having>,
    /// Those that ask for a feature inside, in the same way.
    having_by: FastMap<(Feature, Option<Name>), FastSet<usize>>,
    /// Names by which a `:has()` looks for elements.
    pub sought: FastSet<Name>,
    /// Those of them that came with the last style sheets.
    pub latest_sought: Vec<Name>,
    known: FastMap<*const Relative, usize>,
    /// Selectors of outer rules that were looked at, and what for.
    seen: FastSet<(*const SelectorList, Goal)>,
}

/// More names than this take longer to compare than they save.
const MAX_OWNERS: usize = 8;

/// No name at all, and each of these.
fn with_any(names: &[Name]) -> impl Iterator<Item = Option<Name>> + '_ {
    std::iter::once(None).chain(names.iter().copied().map(Some))
}

/// What to note for the features of a selector.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Goal {
    place: Place,
    key: Option<Name>,
    /// A name that the element which is asked for something has to have.
    own: Option<Name>,
    /// The `:has()` around it.
    having: Option<usize>,
}

impl Dependencies {
    /// What it means that an element with these names has another feature.
    pub fn targets<'a>(&'a self, feature: Feature, names: &'a [Name]) -> impl Iterator<Item = Target> + 'a {
        with_any(names).filter_map(move |own| self.targets.get(&(feature, own))).flatten().copied()
    }

    pub fn having<'a>(&'a self, feature: Feature, names: &'a [Name]) -> impl Iterator<Item = usize> + 'a {
        with_any(names).filter_map(move |own| self.having_by.get(&(feature, own))).flatten().copied()
    }

    pub fn contains(&self, feature: Feature) -> bool {
        self.features.contains_key(&feature)
    }

    /// Whether it may matter that an element with these names has another
    /// feature.
    pub fn concerns(&self, feature: Feature, names: &[Name]) -> bool {
        match self.features.get(&feature) {
            Some(Some(owners)) => owners.iter().any(|name| names.contains(name)),
            Some(None) => true,
            None => false,
        }
    }

    pub fn add(&mut self, names: &Names, selector: &Selector) {
        let subject = &selector.subject;
        let is_plain = subject.reach.is_none() && !subject.names_host();
        let key = names.key(subject).filter(|_| is_plain);
        self.selector(names, selector, Goal { place: Place::Same, key, own: None, having: None });
    }

    /// What makes a scope start or end somewhere is about all that is inside.
    pub fn scope(&mut self, names: &Names, scope: &ScopeRule) {
        for list in scope.start.iter().chain(&scope.end) {
            for place in [Place::Same, Place::Inside] {
                self.list(names, list, Goal { place, key: None, own: None, having: None });
            }
        }
    }

    fn note(&mut self, feature: Feature, goal: Goal) {
        let by = (feature, goal.own.filter(|_| !matches!(feature, Feature::Name(_))));
        match by.1 {
            Some(name) => {
                let owners = self.features.entry(feature).or_insert_with(|| Some(Vec::new()));
                let has_room = owners.as_ref().is_some_and(|names| names.len() < MAX_OWNERS);
                match owners {
                    Some(names) if names.contains(&name) => {}
                    Some(names) if has_room => names.push(name),
                    _ => *owners = None,
                }
            }
            None => _ = self.features.insert(feature, None),
        }
        match goal.having {
            Some(having) => _ = self.having_by.entry(by).or_default().insert(having),
            None => _ = self.targets.entry(by).or_default().insert((goal.place, goal.key)),
        }
    }

    fn list(&mut self, names: &Names, list: &SelectorList, goal: Goal) {
        for selector in &list.0 {
            if !selector.ancestry.is_empty() {
                self.far(goal);
            }
            self.selector(names, selector, goal);
        }
    }

    fn selector(&mut self, names: &Names, selector: &Selector, mut goal: Goal) {
        match selector.subject.reach.as_deref() {
            Some(Reach::Slotted(list)) => self.list(names, list, Goal { own: None, ..goal }),
            Some(Reach::Part { state, .. }) => {
                state.iter().for_each(|pseudo| self.pseudo(names, pseudo, Goal { own: None, ..goal }));
            }
            Some(Reach::ViewTransition { .. }) | None => {}
        }
        if selector.subject.reach.is_some() {
            goal.place = Place::Inside;
        }
        self.compound(names, &selector.subject, goal);
        // The others are about other elements.
        goal.own = None;
        for (combinator, compound) in &selector.ancestry {
            goal.place = goal.place.before(*combinator);
            if let Some(having) = goal.having {
                self.sibling(having, *combinator);
            }
            self.compound(names, compound, goal);
        }
    }

    fn sibling(&mut self, having: usize, combinator: Combinator) {
        let having = &mut self.having[having];
        having.has_siblings |= matches!(combinator, Combinator::NextSibling | Combinator::SubsequentSibling);
        having.is_open |= combinator == Combinator::NextSibling;
    }

    fn compound(&mut self, names: &Names, compound: &Compound, mut goal: Goal) {
        let asked = names.asked(compound);
        goal.own = asked.first().copied().or(goal.own);
        if let Some(having) = goal.having
            && asked.is_empty()
        {
            self.having[having].is_open = true;
        }
        asked.into_iter().for_each(|name| self.note(Feature::Name(name), goal));
        compound.pseudo_classes.iter().for_each(|pseudo| self.pseudo(names, pseudo, goal));
    }

    fn pseudo(&mut self, names: &Names, pseudo: &PseudoClass, goal: Goal) {
        match pseudo {
            PseudoClass::State(state) => self.note(Feature::State(*state), goal),
            PseudoClass::CustomState(_) => self.note(Feature::CustomState, goal),
            PseudoClass::Link => self.note(Feature::Link, goal),
            PseudoClass::HasSlotted => self.note(Feature::Slotted, goal),
            PseudoClass::ViewTypes(_) => self.note(Feature::ViewTransition, goal),
            PseudoClass::Not(list) | PseudoClass::Is(list) | PseudoClass::Where(list) => {
                self.list(names, list, goal)
            }
            PseudoClass::Host(Some(list)) => self.list(names, list, Goal { own: None, ..goal }),
            PseudoClass::HostContext(list) => {
                self.far(goal);
                let goal = Goal { own: None, ..goal };
                self.list(names, list, goal);
                self.list(names, list, Goal { place: Place::Inside, ..goal });
            }
            PseudoClass::Nesting(Some(list)) => {
                if self.seen.insert((Rc::as_ptr(list), goal)) {
                    self.list(names, list, goal);
                }
            }
            PseudoClass::Has(list) => list.iter().for_each(|relative| self.relative(names, relative, goal)),
            PseudoClass::Nth { of, .. } => {
                self.open(goal);
                if let Some(list) = of {
                    self.list(names, list, Goal { place: Place::Around, own: None, ..goal });
                }
            }
            PseudoClass::Empty | PseudoClass::OnlyChild | PseudoClass::OnlyOfType => self.open(goal),
            PseudoClass::Lang(_) | PseudoClass::Dir(_) => self.far(goal),
            PseudoClass::Root
            | PseudoClass::Heading(_)
            | PseudoClass::Host(None)
            | PseudoClass::Nesting(None)
            | PseudoClass::Never => {}
        }
    }

    fn open(&mut self, goal: Goal) {
        if let Some(having) = goal.having {
            self.having[having].is_open = true;
        }
    }

    fn far(&mut self, goal: Goal) {
        self.open(goal);
        if let Some(having) = goal.having {
            self.having[having].is_far = true;
        }
    }

    fn relative(&mut self, names: &Names, relative: &Rc<Relative>, goal: Goal) {
        let address = Rc::as_ptr(relative);
        self.note(Feature::Has(address), goal);
        let (first, selector) = &**relative;
        if self.known.contains_key(&address) {
            return;
        }
        let index = self.having.len();
        self.known.insert(address, index);
        self.having.push(Having {
            relative: relative.clone(),
            is_open: false,
            is_far: false,
            has_siblings: false,
        });
        let sought = names.asked(&selector.subject).first().copied();
        self.latest_sought.extend(sought.filter(|name| self.sought.insert(*name)));
        self.sibling(index, *first);
        let goal = Goal { place: Place::Same, key: None, own: None, having: Some(index) };
        self.selector(names, selector, goal);
    }
}
