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
    Link,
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
    targets: FastMap<Feature, FastSet<Target>>,
    pub having: Vec<Having>,
    /// Those that ask for a feature inside.
    having_by: FastMap<Feature, FastSet<usize>>,
    /// Names by which a `:has()` looks for elements.
    pub sought: FastSet<Name>,
    /// Those of them that came with the last style sheets.
    pub latest_sought: Vec<Name>,
    known: FastMap<*const Relative, usize>,
    /// Selectors of outer rules that were looked at, and what for.
    seen: FastSet<(*const SelectorList, Goal)>,
}

/// What to note for the features of a selector.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Goal {
    place: Place,
    key: Option<Name>,
    /// The `:has()` around it.
    having: Option<usize>,
}

impl Dependencies {
    pub fn targets(&self, feature: Feature) -> impl Iterator<Item = Target> + '_ {
        self.targets.get(&feature).into_iter().flatten().copied()
    }

    pub fn having(&self, feature: Feature) -> impl Iterator<Item = usize> + '_ {
        self.having_by.get(&feature).into_iter().flatten().copied()
    }

    pub fn contains(&self, feature: Feature) -> bool {
        self.targets.contains_key(&feature) || self.having_by.contains_key(&feature)
    }

    pub fn add(&mut self, names: &Names, selector: &Selector) {
        let subject = &selector.subject;
        let is_plain = subject.reach.is_none() && !subject.names_host();
        let key = names.key(subject).filter(|_| is_plain);
        self.selector(names, selector, Goal { place: Place::Same, key, having: None });
    }

    /// What makes a scope start or end somewhere is about all that is inside.
    pub fn scope(&mut self, names: &Names, scope: &ScopeRule) {
        for list in scope.start.iter().chain(&scope.end) {
            for place in [Place::Same, Place::Inside] {
                self.list(names, list, Goal { place, key: None, having: None });
            }
        }
    }

    fn note(&mut self, feature: Feature, goal: Goal) {
        match goal.having {
            Some(having) => _ = self.having_by.entry(feature).or_default().insert(having),
            None => _ = self.targets.entry(feature).or_default().insert((goal.place, goal.key)),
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
            Some(Reach::Slotted(list)) => self.list(names, list, goal),
            Some(Reach::Part { state, .. }) => {
                state.iter().for_each(|pseudo| self.pseudo(names, pseudo, goal));
            }
            None => {}
        }
        if selector.subject.reach.is_some() {
            goal.place = Place::Inside;
        }
        self.compound(names, &selector.subject, goal);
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

    fn compound(&mut self, names: &Names, compound: &Compound, goal: Goal) {
        let asked = names.asked(compound);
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
            PseudoClass::Link => self.note(Feature::Link, goal),
            PseudoClass::Not(list)
            | PseudoClass::Is(list)
            | PseudoClass::Where(list)
            | PseudoClass::Host(Some(list)) => self.list(names, list, goal),
            PseudoClass::HostContext(list) => {
                self.far(goal);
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
                    self.list(names, list, Goal { place: Place::Around, ..goal });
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
        self.selector(names, selector, Goal { place: Place::Same, key: None, having: Some(index) });
    }
}
