use super::custom::Substitutions;
use super::hints::hints;
use super::{ComputedStyle, FontUnits, StyleInput, StyleMap, Styles};

use super::CounterStyles;
use super::computed::Parts;
use super::effects::{Effect, Effects, Keyframe, Overlay};
use crate::hash::{FastMap, FastSet};
use crate::selectors::dependencies::Dependencies;
use crate::selectors::names::{Filter, Name, Names};
use crate::selectors::scope::ScopeRule;
use crate::selectors::{
    Compound, Facts, PseudoElement, Reach, Selector, Specificity, Tree, matches, matches_around,
    matches_states,
};
use crate::syntax::{
    CounterStyleRule, FontFaceRule, FontPaletteRule, KeyframesRule, MediaQueryList, PageRule, Stylesheet,
    parse_declarations, parse_stylesheet,
};
use crate::values::font::{FontFace, FontPalette};
use crate::values::{Color, Declaration, Longhand, Value};
use spook_dom::{Document, Element, Mode, Namespace, NodeId};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

/// The size of the initial containing block, in CSS pixels, and what else
/// everything in it depends on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Viewport {
    pub width: f32,
    pub height: f32,
    /// Whether the user prefers dark pages.
    pub dark: bool,
    /// Whether this is about printed pages. The size is that of the first
    /// one, without its margins.
    pub is_print: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Origin {
    UserAgent,
    Author,
}

/// What styling any element needs to know.
pub(super) struct Context<'a> {
    pub document: &'a Tree<'a>,
    pub container: Option<&'a Element>,
    pub viewport: Viewport,
    /// Whether each rule's media queries match.
    pub active: &'a [bool],
    pub substitutions: &'a Substitutions,
    pub units: FontUnits<'a>,
    pub shared: &'a Shared,
    pub effects: &'a FastMap<NodeId, Effects>,
    /// What counts instead of what animates an element.
    pub instead: Option<&'a [Declaration]>,
}

/// Styles by all that most of them depend on: the address of the style of the
/// parent, and the rules that match the element and its pseudo-elements.
/// Elements that have it in common share a style.
#[derive(Default)]
pub(super) struct Shared {
    /// With the style of the parent, so that nothing else gets its address.
    styles: RefCell<FastMap<(*const ComputedStyle, Rc<Matches>), StylePair>>,
}

type StylePair = (Rc<ComputedStyle>, Rc<ComputedStyle>);

/// More shared styles than this are not worth their memory.
const MAX_SHARED: usize = 20_000;

impl Shared {
    pub(super) fn clear(&self) {
        self.styles.borrow_mut().clear();
    }

    /// Lets go of old styles if there are many.
    pub fn trim(&mut self) {
        if self.styles.get_mut().len() > MAX_SHARED {
            self.styles.get_mut().clear();
        }
    }
}

/// The rules that match an element, and those for its pseudo-elements.
#[derive(Debug, Default, PartialEq, Eq, Hash)]
pub(super) struct Matches {
    own: Vec<Match>,
    parts: Vec<Match>,
}

/// A rule that matches, how deep in shadow trees its style sheet is, and how far
/// away the root of its scope is.
type Match = (u32, u32, u32);

/// How far away it is for rules that are not in any.
const UNSCOPED: u32 = u32::MAX;

impl IndexedRule {
    /// How far away the nearest root is with which an element matches, if this
    /// matches at all.
    fn proximity(&self, document: &Tree, id: NodeId, matches: impl Fn() -> bool) -> Option<u32> {
        let Some(scope) = &self.scope else { return matches().then_some(UNSCOPED) };
        let scopes = document.scopes(scope, self.owner, id);
        let found = scopes.iter().find(|(root, _)| document.scoped_to(Some(*root), &matches));
        found.map(|(_, distance)| distance)
    }
}

struct IndexedRule {
    selector: Selector,
    /// The names that something around the element has to have.
    around: Filter,
    declarations: Rc<[Declaration]>,
    media: Vec<Rc<MediaQueryList>>,
    scope: Option<Rc<ScopeRule>>,
    /// The element that its style sheet is in, if that has scopes.
    owner: Option<NodeId>,
    origin: Origin,
    /// How strong its layer is.
    layer: u32,
    order: usize,
}

/// Matches rules against a document.
pub struct StyleEngine {
    rules: Vec<IndexedRule>,
    user_agent: Scope,
    /// Our own rules for MathML, which others need not look at.
    mathml: Scope,
    /// More of them for HTML in quirks mode.
    quirks: Scope,
    page: Scope,
    /// Shadow trees with the same style sheets share a scope.
    shadows: Vec<Scope>,
    /// The scope of each shadow root.
    trees: FastMap<NodeId, usize>,
    pub(super) names: Names,
    /// The `@scope` rules whose names are known.
    scopes: FastSet<*const ScopeRule>,
    pub(super) dependencies: Dependencies,
    counter_styles: Vec<CounterStyleRule>,
    font_faces: Vec<FontFaceRule>,
    font_palettes: Vec<FontPaletteRule>,
    pub(super) pages: Vec<PageRule>,
    /// With the shadow root whose style sheet has them, if any.
    keyframes: Vec<(Option<NodeId>, KeyframesRule)>,
}

/// The rules of the style sheets of one tree. They are bucketed by the most
/// selective part of their subject, so each element only tests rules that
/// could apply.
#[derive(Default)]
struct Scope {
    elements: Buckets,
    /// Rules for pseudo-elements, by the element they are part of.
    pseudo_elements: Buckets,
    /// Rules for the element that the tree belongs to.
    host: Vec<u32>,
    slotted: Vec<u32>,
    parts: Vec<u32>,
}

/// Which rules of a scope to look at.
#[derive(Clone, Copy)]
struct Looks<'a> {
    scope: &'a Scope,
    /// The element whose shadow tree the scope is for.
    host: Option<NodeId>,
    depth: u32,
}

/// A path from the outermost layer. Layers without a name are different in
/// each style sheet.
type LayerName = (Vec<String>, usize);

/// Indexes of rules, by a name that elements must have.
#[derive(Default)]
struct Buckets {
    named: FastMap<Name, Vec<u32>>,
    universal: Vec<u32>,
}

impl Buckets {
    fn add(&mut self, key: Option<Name>, index: u32) {
        match key {
            Some(name) => self.named.entry(name).or_default().push(index),
            None => self.universal.push(index),
        }
    }

    /// Rules that could apply to an element with these names.
    fn candidates<'a>(&'a self, names: &'a [Name]) -> impl Iterator<Item = u32> + 'a {
        let named = names.iter().filter_map(|name| self.named.get(name));
        named.chain(std::iter::once(&self.universal)).flatten().copied()
    }
}

/// How strong a declaration is: its origin, its tree, whether it is from an
/// attribute, its layer, its selector, how near the root of its scope is and its
/// place.
type Key = (u8, u32, bool, u32, Specificity, u32, usize);

const UNLAYERED: u32 = u32::MAX / 2;

fn key(
    origin: Origin,
    important: bool,
    depth: u32,
    inline: bool,
    layer: u32,
    specificity: Specificity,
    order: usize,
) -> Key {
    // Importance reverses the order of origins and layers.
    let origin = match (origin, important) {
        (Origin::UserAgent, false) => 0,
        (Origin::Author, false) => 1,
        (Origin::Author, true) => 2,
        (Origin::UserAgent, true) => 3,
    };
    // So it does with trees: the outer ones are stronger if it is not set.
    let tree = if important { depth } else { u32::MAX - depth };
    (origin, tree, inline, if important { u32::MAX - layer } else { layer }, specificity, 0, order)
}

impl Scope {
    fn add(&mut self, names: &Names, subject: &Compound, index: u32) {
        match subject.reach.as_deref() {
            Some(Reach::Slotted(_)) => return self.slotted.push(index),
            Some(Reach::Part { .. }) => return self.parts.push(index),
            None => {}
        }
        if subject.names_host() {
            self.host.push(index);
        }
        let buckets =
            if subject.pseudo_element.is_some() { &mut self.pseudo_elements } else { &mut self.elements };
        buckets.add(names.key(subject), index);
    }
}

/// A style sheet, and the element that it is in, if it is in one.
pub type Owned<'a> = (&'a Stylesheet, Option<NodeId>);

/// That element, if it matters for the rules.
fn owner((sheet, owner): &Owned) -> Option<NodeId> {
    owner.filter(|_| sheet.rules.iter().any(|rule| rule.scope.is_some()))
}

impl Viewport {
    pub const fn screen(width: f32, height: f32) -> Self {
        Self { width, height, dark: false, is_print: false }
    }
}

impl StyleEngine {
    pub fn new<'a>(author: impl IntoIterator<Item = &'a Stylesheet>) -> Self {
        Self::with_shadows(author.into_iter().map(|sheet| (sheet, None)), std::iter::empty())
    }

    /// For a document in which some shadow roots have style sheets of their own.
    pub fn with_shadows<'a>(
        author: impl IntoIterator<Item = Owned<'a>>,
        shadows: impl IntoIterator<Item = (NodeId, Vec<Owned<'a>>)>,
    ) -> Self {
        let mut engine = Self {
            rules: Vec::new(),
            user_agent: Scope::default(),
            mathml: Scope::default(),
            quirks: Scope::default(),
            page: Scope::default(),
            shadows: Vec::new(),
            trees: FastMap::default(),
            names: Names::default(),
            scopes: FastSet::default(),
            dependencies: Dependencies::default(),
            counter_styles: Vec::new(),
            font_faces: Vec::new(),
            font_palettes: Vec::new(),
            pages: Vec::new(),
            keyframes: Vec::new(),
        };
        thread_local! {
            static OWN: Stylesheet = parse_stylesheet(include_str!("user_agent.css"));
            static MATHML: Stylesheet = parse_stylesheet(include_str!("mathml.css"));
            static QUIRKS: Stylesheet = parse_stylesheet(include_str!("quirks.css"));
        }
        engine.user_agent = OWN.with(|own| engine.scope([(own, None)], Origin::UserAgent));
        engine.mathml = MATHML.with(|own| engine.scope([(own, None)], Origin::UserAgent));
        engine.quirks = QUIRKS.with(|own| engine.scope([(own, None)], Origin::UserAgent));
        let author: Vec<Owned> = author.into_iter().collect();
        for (sheet, _) in &author {
            engine.counter_styles.extend(sheet.counter_styles.iter().cloned());
            engine.font_faces.extend(sheet.font_faces.iter().cloned());
            engine.font_palettes.extend(sheet.font_palettes.iter().cloned());
            engine.pages.extend(sheet.pages.iter().cloned());
            engine.keyframes.extend(sheet.keyframes.iter().map(|rule| (None, rule.clone())));
        }
        engine.page = engine.scope(author, Origin::Author);
        let mut known: HashMap<Vec<(*const Stylesheet, Option<NodeId>)>, usize> = HashMap::new();
        for (root, sheets) in shadows {
            let keyframes = sheets.iter().flat_map(|(sheet, _)| &sheet.keyframes);
            engine.keyframes.extend(keyframes.map(|rule| (Some(root), rule.clone())));
            let key = sheets.iter().map(|sheet| (std::ptr::from_ref(sheet.0), owner(sheet))).collect();
            let index = *known.entry(key).or_insert_with(|| {
                let scope = engine.scope(sheets, Origin::Author);
                engine.shadows.push(scope);
                engine.shadows.len() - 1
            });
            engine.trees.insert(root, index);
        }
        let mut scopes = FastSet::default();
        // From here on the rules stay where they are.
        for rule in &engine.rules {
            engine.dependencies.add(&engine.names, &rule.selector);
            let mut scope = rule.scope.as_ref();
            while let Some(rule) = scope.filter(|rule| scopes.insert(Rc::as_ptr(rule))) {
                engine.dependencies.scope(&engine.names, rule);
                scope = rule.outer.as_ref();
            }
        }
        engine
    }

    /// Takes in the style sheets of one tree.
    fn scope<'a>(&mut self, sheets: impl IntoIterator<Item = Owned<'a>>, origin: Origin) -> Scope {
        let (mut scope, mut names) = (Scope::default(), Vec::new());
        let first = self.rules.len();
        let mut layers = Vec::new();
        for sheet in sheets {
            self.add(sheet, origin, &mut scope, &mut names, &mut layers);
        }
        let ranks = rank(&names);
        for (rule, layer) in self.rules[first..].iter_mut().zip(layers) {
            rule.layer = layer.map_or(UNLAYERED, |layer: usize| ranks[layer]);
        }
        scope
    }

    fn add(
        &mut self,
        own: Owned,
        origin: Origin,
        scope: &mut Scope,
        names: &mut Vec<LayerName>,
        layers: &mut Vec<Option<usize>>,
    ) {
        let (sheet, owner) = (own.0, owner(&own));
        let own: Vec<usize> = sheet
            .layers
            .iter()
            .map(|path| {
                let anonymous = path.iter().any(|name| name.starts_with('('));
                let layer = (path.clone(), if anonymous { self.rules.len() + 1 } else { 0 });
                names.iter().position(|known| *known == layer).unwrap_or_else(|| {
                    names.push(layer);
                    names.len() - 1
                })
            })
            .collect();
        for rule in &sheet.rules {
            let mut around = rule.scope.as_ref();
            while let Some(rule) = around.filter(|rule| self.scopes.insert(Rc::as_ptr(rule))) {
                self.names.scope(rule);
                around = rule.outer.as_ref();
            }
            for selector in &rule.selectors.0 {
                if selector.subject.pseudo_element == Some(PseudoElement::Other) {
                    continue;
                }
                let index = self.rules.len();
                let mut selector = selector.clone();
                self.names.number(&mut selector);
                scope.add(&self.names, &selector.subject, index as u32);
                layers.push(rule.layer.map(|layer| own[layer]));
                self.rules.push(IndexedRule {
                    around: self.names.around(&selector),
                    selector,
                    declarations: rule.declarations.clone(),
                    media: rule.media.clone(),
                    scope: rule.scope.clone(),
                    owner: owner.filter(|_| rule.scope.is_some()),
                    origin,
                    layer: UNLAYERED,
                    order: index,
                });
            }
        }
    }

    /// The counter styles that apply in a window of this size.
    pub fn counter_styles(&self, viewport: Viewport) -> CounterStyles {
        let mut styles = CounterStyles::default();
        for rule in &self.counter_styles {
            if rule.media.iter().all(|media| media.matches(viewport)) {
                styles.add(rule.name.clone(), rule.style.clone());
            }
        }
        styles
    }

    /// The keyframes of an animation that an element names: those of its own
    /// shadow tree, of the tree that it is in, or of one further out.
    pub fn keyframes(
        &self,
        document: &Document,
        node: NodeId,
        name: &str,
        viewport: Viewport,
    ) -> Option<Rc<[Keyframe]>> {
        let find = |tree: Option<NodeId>| {
            let mut rules = self.keyframes.iter().rev();
            let applies = |rule: &KeyframesRule| rule.media.iter().all(|media| media.matches(viewport));
            let found = rules.find(|(root, rule)| *root == tree && *rule.name == *name && applies(rule));
            found.map(|(_, rule)| rule.frames.clone())
        };
        if self.keyframes.is_empty() {
            return None;
        }
        let own = document.shadow_root(node).and_then(|root| find(Some(root)));
        own.or_else(|| {
            let mut root = document.root_of(node);
            loop {
                let host = document.host(root);
                if let Some(found) = find(host.map(|_| root)) {
                    return Some(found);
                }
                root = document.root_of(host?);
            }
        })
    }

    /// The web fonts for a window of this size, in the order of their rules.
    pub fn font_faces(&self, viewport: Viewport) -> impl Iterator<Item = &Rc<FontFace>> {
        let applies = move |rule: &&FontFaceRule| rule.media.iter().all(|media| media.matches(viewport));
        self.font_faces.iter().filter(applies).map(|rule| &rule.face)
    }

    /// The palettes for fonts that a page names, in the order of their rules.
    pub fn font_palettes(&self, viewport: Viewport) -> impl Iterator<Item = &Rc<FontPalette>> {
        let applies = move |rule: &&FontPaletteRule| rule.media.iter().all(|media| media.matches(viewport));
        self.font_palettes.iter().filter(applies).map(|rule| &rule.palette)
    }

    /// Computes the style of every element below `root`, which is a document.
    /// `container` is the element of another one that shows it, if any does.
    pub fn style(
        self,
        document: &Document,
        (root, container): (NodeId, Option<NodeId>),
        viewport: Viewport,
        units: FontUnits,
    ) -> StyleMap {
        let mut styles = Styles::default();
        styles.update(&StyleInput {
            engine: &Rc::new(self),
            document,
            root,
            container,
            viewport,
            units,
            fonts: 0,
        });
        styles.map
    }

    /// Whether the media queries of each rule match.
    pub(super) fn active(&self, viewport: Viewport) -> Vec<bool> {
        self.rules.iter().map(|r| r.media.iter().all(|m| m.matches(viewport))).collect()
    }

    /// The rules that match an element, and those for its pseudo-elements.
    pub(super) fn find(&self, context: &Context, id: NodeId, element: &Element, facts: &Facts) -> Matches {
        let Context { document, active, .. } = *context;
        let mut found = Matches::default();
        let mut add = |index: u32, depth: u32, proximity: u32| {
            let is_part = self.rules[index as usize].selector.subject.pseudo_element.is_some();
            let list = if is_part { &mut found.parts } else { &mut found.own };
            list.push((index, depth, proximity));
        };
        let mut look = |looks: Looks| {
            let Looks { scope, host, depth } = looks;
            document.seen_from(host, || {
                for buckets in [&scope.elements, &scope.pseudo_elements] {
                    for index in buckets.candidates(&facts.names) {
                        let rule = &self.rules[index as usize];
                        if active[index as usize]
                            && facts.around.may_contain(&rule.around)
                            && let Some(near) =
                                rule.proximity(document, id, || matches(&rule.selector, document, id))
                        {
                            add(index, depth, near);
                        }
                    }
                }
            });
        };
        let is_math = element.namespace == Namespace::MathMl;
        let own = if is_math { &self.mathml } else { &self.user_agent };
        look(Looks { scope: own, host: None, depth: 0 });
        if !is_math && document.kind(id).mode == Mode::Quirks {
            look(Looks { scope: &self.quirks, host: None, depth: 0 });
        }
        if self.trees.is_empty() && !document.has_shadow_roots() {
            look(Looks { scope: &self.page, host: None, depth: 0 });
            return found;
        }
        let own = self.looks(document, id);
        if let Some(looks) = own {
            look(looks);
        }
        let is_active = |index: &&u32| active[**index as usize];
        if let Some(root) = document.shadow_root(id)
            && let Some(scope) = self.trees.get(&root).map(|index| &self.shadows[*index])
        {
            let depth = depth(document, root);
            document.seen_from(Some(id), || {
                for index in scope.host.iter().filter(is_active) {
                    let rule = &self.rules[*index as usize];
                    let is_match = || matches(&rule.selector, document, id);
                    if let Some(near) = rule.proximity(document, id, is_match) {
                        add(*index, depth, near);
                    }
                }
            });
        }
        let mut slot = document.slot_of(id);
        while let Some(around) = slot {
            if let Some(Looks { scope, host, depth }) = self.looks(document, around) {
                for index in scope.slotted.iter().filter(is_active) {
                    let rule = &self.rules[*index as usize];
                    let selector = &rule.selector;
                    let Some(Reach::Slotted(inside)) = selector.subject.reach.as_deref() else { continue };
                    if document.seen_from(None, || inside.matches(document, id))
                        && let Some(near) = document.seen_from(host, || {
                            rule.proximity(document, around, || matches_around(selector, document, around))
                        })
                    {
                        add(*index, depth, near);
                    }
                }
            }
            slot = document.slot_of(around);
        }
        let mut names: Vec<&str> = element.attr("part").unwrap_or("").split_ascii_whitespace().collect();
        let mut host = document.host(document.root_of(id));
        let mut is_first = true;
        while let Some(around) = host.filter(|_| !names.is_empty()) {
            // The tree can style its own parts through its host.
            let within = document
                .shadow_root(around)
                .filter(|_| is_first)
                .and_then(|root| self.looks_in(document, root));
            for Looks { scope, host, depth } in within.into_iter().chain(self.looks(document, around)) {
                for index in scope.parts.iter().filter(is_active) {
                    let rule = &self.rules[*index as usize];
                    let selector = &rule.selector;
                    let Some(Reach::Part { names: wanted, state }) = selector.subject.reach.as_deref() else {
                        continue;
                    };
                    if wanted.iter().all(|name| names.contains(&name.as_str()))
                        && document.seen_from(None, || matches_states(state, document, id))
                        && let Some(near) = document.seen_from(host, || {
                            rule.proximity(document, around, || matches_around(selector, document, around))
                        })
                    {
                        add(*index, depth, near);
                    }
                }
            }
            is_first = false;
            names = exported(document.element(around), &names);
            host = document.host(document.root_of(around));
        }
        found
    }

    /// The selectors that are only in one of two lists, to find mistakes.
    pub(super) fn difference(&self, own: &Matches, right: &Matches) -> String {
        let all =
            |matches: &Matches| -> Vec<Match> { matches.own.iter().chain(&matches.parts).copied().collect() };
        let (own, right) = (all(own), all(right));
        let only = |a: &[Match], b: &[Match]| -> Vec<&Selector> {
            let missing = a.iter().filter(|rule| !b.contains(rule));
            missing.map(|rule| &self.rules[rule.0 as usize].selector).collect()
        };
        format!("too many {:#?}, too few {:#?}", only(&own, &right), only(&right, &own))
    }

    /// The scope of the tree that an element is in.
    fn looks(&self, document: &Tree, id: NodeId) -> Option<Looks<'_>> {
        let root = document.root_of(id);
        if document.host(root).is_some() {
            return self.looks_in(document, root);
        }
        Some(Looks { scope: &self.page, host: None, depth: 0 })
    }

    fn looks_in(&self, document: &Tree, root: NodeId) -> Option<Looks<'_>> {
        let scope = &self.shadows[*self.trees.get(&root)?];
        Some(Looks { scope, host: document.host(root), depth: depth(document, root) })
    }

    /// The style of an element that these rules match, and what it would be
    /// without effects if there are any.
    pub(super) fn compute(
        &self,
        context: &Context,
        id: NodeId,
        matches: &Rc<Matches>,
        parent: &Rc<ComputedStyle>,
        root: Option<&ComputedStyle>,
    ) -> (Rc<ComputedStyle>, Option<Rc<ComputedStyle>>) {
        let Context { document, viewport, substitutions, units, shared, container, .. } = *context;
        let Some(element) = document.element(id) else {
            return (ComputedStyle::inheriting(parent).into(), None);
        };
        let hints = hints(document, id, element, container);
        // Attributes give way to any style sheet of the page.
        let weakest = key(Origin::Author, false, u32::MAX, false, 0, Specificity::default(), 0);
        let mut matched: Vec<(Key, &Declaration)> = hints.iter().map(|d| (weakest, d)).collect();
        let is_on_top = document.top_layer().contains(&id);
        // The first element is what others are relative to.
        let animated = match context.instead {
            Some(instead) => instead.to_vec(),
            None if element.extra.is_some() => super::presentation::animated(element),
            None => Vec::new(),
        };
        let effects =
            context.effects.get(&id).filter(|effects| !effects.is_empty() && context.instead.is_none());
        let is_shared = animated.is_empty()
            && effects.is_none()
            && hints.is_empty()
            && element.style_attribute().is_none()
            && root.is_some()
            && !is_on_top;
        let source = (Rc::as_ptr(parent), matches.clone());
        if is_shared && let Some((_, style)) = shared.styles.borrow().get(&source) {
            return (style.clone(), None);
        }
        let inline = element.style_attribute().map(parse_declarations).unwrap_or_default();
        matches.own.iter().for_each(|rule| self.declarations(*rule, &mut matched));
        let depth = if inline.is_empty() { 0 } else { depth(document, document.root_of(id)) };
        let own = |d| key(Origin::Author, d, depth, true, UNLAYERED, Specificity::default(), 0);
        matched.extend(inline.iter().map(|d| (own(d.important), d)));
        // Animations come after everything but what is important.
        let last = (1, u32::MAX, true, u32::MAX, Specificity::default(), 0, usize::MAX);
        matched.extend(animated.iter().map(|d| (last, d)));
        let compute = |matched: &mut Vec<(Key, &Declaration)>,
                       parent: &ComputedStyle,
                       root: Option<&ComputedStyle>,
                       effects: &[Effect]| {
            let declarations = cascade(matched);
            let style = |declarations: &[&Declaration], overlay: Option<&Overlay>| {
                ComputedStyle::compute(declarations, parent, root, viewport, substitutions, units, overlay)
            };
            let base = style(&declarations, None);
            if effects.is_empty() {
                return (base, None);
            }
            let overlay = Overlay::new(effects, &base, &declarations, &|more| {
                let all: Vec<&Declaration> = declarations.iter().copied().chain(more).collect();
                style(&all, None)
            });
            (style(&declarations, Some(&overlay)), Some(base))
        };
        let own_effects = effects.map_or(&[][..], |effects| &effects.own);
        let (mut style, mut base) = compute(&mut matched, parent, root, own_effects);
        for style in std::iter::once(&mut style).chain(&mut base) {
            super::mathml::settle(style, element);
            if is_on_top {
                style.lift();
            }
        }

        let mut parts: [Vec<(Key, &Declaration)>; PARTS.len()] = Default::default();
        for rule in &matches.parts {
            let subject = &self.rules[rule.0 as usize].selector.subject;
            if let Some(part) = PARTS.iter().position(|part| subject.pseudo_element == Some(*part)) {
                self.declarations(*rule, &mut parts[part]);
            }
        }
        if parts.iter().any(|part| !part.is_empty()) {
            let root = Some(root.unwrap_or(&style));
            let mut bases: [Option<Rc<ComputedStyle>>; PARTS.len()] = Default::default();
            let styles = PARTS.iter().zip(&mut parts).zip(&mut bases).map(|((part, matched), base)| {
                // Without content there is no box, whatever else is set.
                let boxless = matches!(part, PseudoElement::Before | PseudoElement::After)
                    && !matched.iter().any(|(_, d)| d.property == Longhand::Content);
                if matched.is_empty() || boxless {
                    return None;
                }
                let effects = effects.map_or(&[][..], |effects| effects.of(*part));
                let (mut computed, mut own) = compute(matched, &style, root, effects);
                for style in std::iter::once(&mut computed).chain(&mut own) {
                    if *part == PseudoElement::Backdrop {
                        style.lift();
                        style.is_backdrop = true;
                    }
                }
                let computed = Rc::new(computed);
                *base = Some(own.map_or_else(|| computed.clone(), Rc::new));
                Some(computed)
            });
            let styles: Vec<_> = styles.collect();
            if effects.is_some() {
                base.get_or_insert_with(|| style.clone()).parts = Parts::of(bases);
            }
            style.parts = <[_; PARTS.len()]>::try_from(styles).ok().and_then(Parts::of);
        }
        let style = Rc::new(style);
        if is_shared {
            shared.styles.borrow_mut().insert(source, (parent.clone(), style.clone()));
        }
        (style, base.map(Rc::new))
    }

    /// What `::selection` says about an element with this style: the color
    /// behind text and that of text, if rules set them.
    pub(super) fn selection(
        &self,
        matches: &Matches,
        style: &ComputedStyle,
        root: Option<&ComputedStyle>,
        (viewport, substitutions, units): (Viewport, &Substitutions, FontUnits),
    ) -> [Option<Color>; 2] {
        let mut matched = Vec::new();
        for rule in &matches.parts {
            let subject = &self.rules[rule.0 as usize].selector.subject;
            if subject.pseudo_element == Some(PseudoElement::Selection) {
                self.declarations(*rule, &mut matched);
            }
        }
        let declarations = cascade(&mut matched);
        let is_set = |property: Longhand| {
            let last = declarations.iter().rev().find(|d| d.property == property);
            last.is_some_and(|d| d.value != Value::Revert)
        };
        let (has_ink, has_background) = (is_set(Longhand::Color), is_set(Longhand::BackgroundColor));
        if !has_ink && !has_background {
            return [None; 2];
        }
        let root = Some(root.unwrap_or(style));
        let own = ComputedStyle::compute(&declarations, style, root, viewport, substitutions, units, None);
        [has_background.then_some(own.background_color), has_ink.then_some(own.color)]
    }

    fn declarations<'a>(&'a self, (index, depth, near): Match, out: &mut Vec<(Key, &'a Declaration)>) {
        let rule = &self.rules[index as usize];
        out.extend(rule.declarations.iter().map(|d| {
            let specificity = rule.selector.specificity;
            let mut key = key(rule.origin, d.important, depth, false, rule.layer, specificity, rule.order);
            key.5 = UNSCOPED - near;
            (key, d)
        }));
    }
}

/// How many shadow trees a tree is in, counting itself.
fn depth(document: &Document, root: NodeId) -> u32 {
    let around = std::iter::successors(document.host(root), |host| document.host(document.root_of(*host)));
    around.count() as u32
}

/// What the parts of a shadow tree are called one tree further out:
/// <https://drafts.csswg.org/css-shadow-parts/#exportparts-attr>
fn exported<'a>(host: Option<&'a Element>, names: &[&str]) -> Vec<&'a str> {
    let mappings = host.and_then(|host| host.attr("exportparts")).unwrap_or("").split(',');
    let name = |mapping: &'a str| {
        let (inner, outer) = mapping.split_once(':').unwrap_or((mapping, mapping));
        names.contains(&inner.trim()).then(|| outer.trim())
    };
    mappings.filter_map(name).collect()
}

pub(super) const PARTS: [PseudoElement; 6] = [
    PseudoElement::Before,
    PseudoElement::After,
    PseudoElement::Marker,
    PseudoElement::FirstLetter,
    PseudoElement::Placeholder,
    PseudoElement::Backdrop,
];

impl Parts {
    /// In the order of [`PARTS`].
    fn of(styles: [Option<Rc<ComputedStyle>>; PARTS.len()]) -> Option<Rc<Self>> {
        let [before, after, marker, first_letter, placeholder, backdrop] = styles;
        let parts = Self { before, after, marker, first_letter, placeholder, backdrop };
        (parts != Self::default()).then(|| parts.into())
    }

    /// The style of a pseudo-element that has one of its own.
    pub fn get(&self, part: PseudoElement) -> Option<&Rc<ComputedStyle>> {
        match part {
            PseudoElement::Before => self.before.as_ref(),
            PseudoElement::After => self.after.as_ref(),
            PseudoElement::Marker => self.marker.as_ref(),
            PseudoElement::FirstLetter => self.first_letter.as_ref(),
            PseudoElement::Placeholder => self.placeholder.as_ref(),
            PseudoElement::Backdrop => self.backdrop.as_ref(),
            PseudoElement::Selection | PseudoElement::Other => None,
        }
    }
}

/// Puts declarations in order, the strongest last.
fn cascade<'a>(matched: &mut Vec<(Key, &'a Declaration)>) -> Vec<&'a Declaration> {
    // The sort is stable, so declarations keep their order within a rule.
    matched.sort_by_key(|(key, _)| *key);
    let ordered = matched.iter().enumerate().map(|(index, ((origin, ..), declaration))| {
        if declaration.value != Value::Revert || *origin == 0 {
            return *declaration;
        }
        // Go back to what the user agent's style sheet says, if anything.
        let mut earlier = matched[..index].iter().rev();
        let reverted = earlier.find(|((origin, ..), d)| *origin == 0 && d.property == declaration.property);
        reverted.map_or(*declaration, |(_, d)| *d)
    });
    ordered.collect()
}

/// Orders layers: by when they were first named, with inner ones before what
/// is directly in the layer around them.
fn rank(layers: &[LayerName]) -> Vec<u32> {
    let place = |path: &[String], sheet: usize| {
        let mut place: Vec<usize> = (1..=path.len())
            .map(|end| {
                let known =
                    |(other, from): &LayerName| *other == path[..end] && (*from == 0 || *from == sheet);
                layers.iter().position(known).unwrap_or(0)
            })
            .collect();
        place.push(usize::MAX);
        place
    };
    let places: Vec<Vec<usize>> = layers.iter().map(|(path, sheet)| place(path, *sheet)).collect();
    let mut order: Vec<usize> = (0..layers.len()).collect();
    order.sort_by_key(|index| &places[*index]);
    let mut ranks = vec![0; layers.len()];
    for (rank, index) in order.into_iter().enumerate() {
        ranks[index] = rank as u32 + 1;
    }
    ranks
}
