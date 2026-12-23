use super::custom::Substitutions;
use super::hints::hints;
use super::{ComputedStyle, FontUnits};

use super::CounterStyles;
use super::computed::Parts;
use crate::selectors::{
    Compound, PseudoClass, PseudoElement, Reach, Selector, Specificity, Tree, matches, matches_around,
    matches_states,
};
use crate::syntax::{
    CounterStyleRule, FontFaceRule, FontPaletteRule, MediaQueryList, Stylesheet, parse_declarations,
    parse_stylesheet,
};
use crate::values::font::{FontFace, FontPalette};
use crate::values::{Declaration, Longhand, Value};
use spook_dom::{Document, Element, NodeId};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

/// The size of the initial containing block, in CSS pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Viewport {
    pub width: f32,
    pub height: f32,
}

/// The computed style of every element.
pub type StyleMap = HashMap<NodeId, Rc<ComputedStyle>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Origin {
    UserAgent,
    Author,
}

/// What styling any element needs to know.
struct Context<'a> {
    document: &'a Tree<'a>,
    container: Option<&'a Element>,
    viewport: Viewport,
    /// Whether each rule's media queries match.
    active: Vec<bool>,
    substitutions: Substitutions,
    units: FontUnits<'a>,
    shared: RefCell<HashMap<Source, Rc<ComputedStyle>>>,
}

/// All that the style of most elements depends on: the address of the style of
/// their parent, which exists as long as this does, and the rules that match
/// them and their pseudo-elements. Those that have it in common share a style.
type Source = (*const ComputedStyle, Vec<Match>, Vec<Match>);

/// A rule that matches, and how deep in shadow trees its style sheet is.
type Match = (usize, u32);

struct IndexedRule {
    selector: Selector,
    declarations: Rc<[Declaration]>,
    media: Vec<Rc<MediaQueryList>>,
    origin: Origin,
    /// How strong its layer is.
    layer: u32,
    order: usize,
}

/// Matches rules against a document.
pub struct StyleEngine {
    rules: Vec<IndexedRule>,
    user_agent: Scope,
    page: Scope,
    /// Shadow trees with the same style sheets share a scope.
    shadows: Vec<Scope>,
    /// The scope of each shadow root.
    trees: HashMap<NodeId, usize>,
    counter_styles: Vec<CounterStyleRule>,
    font_faces: Vec<FontFaceRule>,
    font_palettes: Vec<FontPaletteRule>,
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
    host: Vec<usize>,
    slotted: Vec<usize>,
    parts: Vec<usize>,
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

/// Indexes of rules.
#[derive(Default)]
struct Buckets {
    by_id: HashMap<String, Vec<usize>>,
    by_class: HashMap<String, Vec<usize>>,
    by_tag: HashMap<String, Vec<usize>>,
    universal: Vec<usize>,
}

impl Buckets {
    fn add(&mut self, subject: &Compound, index: usize) {
        let bucket = if let Some(id) = subject.ids.first() {
            self.by_id.entry(id.clone()).or_default()
        } else if let Some(class) = subject.classes.first() {
            self.by_class.entry(class.clone()).or_default()
        } else if let Some(tag) = &subject.tag {
            self.by_tag.entry(tag.to_ascii_lowercase()).or_default()
        } else if let Some(around) = subject.pseudo_classes.iter().find_map(only_parent) {
            return self.add(around, index);
        } else {
            &mut self.universal
        };
        bucket.push(index);
    }

    /// Rules that could apply to an element.
    fn candidates<'a>(&'a self, element: &'a Element) -> impl Iterator<Item = usize> + 'a {
        let by_id = element.attr("id").and_then(|i| self.by_id.get(i));
        let by_class = element.classes().filter_map(|c| self.by_class.get(c));
        let by_tag = match element.name.bytes().any(|b| b.is_ascii_uppercase()) {
            true => self.by_tag.get(&element.name.to_ascii_lowercase()),
            false => self.by_tag.get(&element.name),
        };
        by_id
            .into_iter()
            .chain(by_class)
            .chain(by_tag)
            .chain(std::iter::once(&self.universal))
            .flatten()
            .copied()
    }
}

/// What an element has to be for `&` to match it, if that is one thing.
fn only_parent(pseudo: &PseudoClass) -> Option<&Compound> {
    let PseudoClass::Nesting(Some(parent)) = pseudo else { return None };
    if let [selector] = parent.0.as_slice() { Some(&selector.subject) } else { None }
}

/// How strong a declaration is: its origin, its tree, whether it is from an
/// attribute, its layer, its selector and its place.
type Key = (u8, u32, bool, u32, Specificity, usize);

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
    (origin, tree, inline, if important { u32::MAX - layer } else { layer }, specificity, order)
}

impl Scope {
    fn add(&mut self, subject: &Compound, index: usize) {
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
        buckets.add(subject, index);
    }
}

impl StyleEngine {
    pub fn new<'a>(author: impl IntoIterator<Item = &'a Stylesheet>) -> Self {
        Self::with_shadows(author, std::iter::empty())
    }

    /// For a document in which some shadow roots have style sheets of their own.
    pub fn with_shadows<'a>(
        author: impl IntoIterator<Item = &'a Stylesheet>,
        shadows: impl IntoIterator<Item = (NodeId, Vec<&'a Stylesheet>)>,
    ) -> Self {
        let mut engine = Self {
            rules: Vec::new(),
            user_agent: Scope::default(),
            page: Scope::default(),
            shadows: Vec::new(),
            trees: HashMap::new(),
            counter_styles: Vec::new(),
            font_faces: Vec::new(),
            font_palettes: Vec::new(),
        };
        let own = parse_stylesheet(include_str!("user_agent.css"));
        engine.user_agent = engine.scope([&own], Origin::UserAgent);
        let author: Vec<&Stylesheet> = author.into_iter().collect();
        for sheet in &author {
            engine.counter_styles.extend(sheet.counter_styles.iter().cloned());
            engine.font_faces.extend(sheet.font_faces.iter().cloned());
            engine.font_palettes.extend(sheet.font_palettes.iter().cloned());
        }
        engine.page = engine.scope(author, Origin::Author);
        let mut known: HashMap<Vec<*const Stylesheet>, usize> = HashMap::new();
        for (root, sheets) in shadows {
            let key = sheets.iter().map(|sheet| std::ptr::from_ref(*sheet)).collect();
            let index = *known.entry(key).or_insert_with(|| {
                let scope = engine.scope(sheets, Origin::Author);
                engine.shadows.push(scope);
                engine.shadows.len() - 1
            });
            engine.trees.insert(root, index);
        }
        engine
    }

    /// Takes in the style sheets of one tree.
    fn scope<'a>(&mut self, sheets: impl IntoIterator<Item = &'a Stylesheet>, origin: Origin) -> Scope {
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
        sheet: &Stylesheet,
        origin: Origin,
        scope: &mut Scope,
        names: &mut Vec<LayerName>,
        layers: &mut Vec<Option<usize>>,
    ) {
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
            for selector in &rule.selectors.0 {
                if selector.subject.pseudo_element == Some(PseudoElement::Other) {
                    continue;
                }
                let index = self.rules.len();
                scope.add(&selector.subject, index);
                layers.push(rule.layer.map(|layer| own[layer]));
                self.rules.push(IndexedRule {
                    selector: selector.clone(),
                    declarations: rule.declarations.clone(),
                    media: rule.media.clone(),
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
        &self,
        document: &Document,
        (root, container): (NodeId, Option<NodeId>),
        viewport: Viewport,
        units: FontUnits,
    ) -> StyleMap {
        let container = container.and_then(|container| document.element(container));
        let initial = Rc::new(ComputedStyle::default());
        self.style_below(document, root, (initial, None), container, viewport, units)
    }

    /// Computes the styles of an element and those in it as if it was inside of
    /// one with another style. `top` is the style of the root element.
    pub fn style_instance(
        &self,
        document: &Document,
        node: NodeId,
        parent: &Rc<ComputedStyle>,
        top: Option<Rc<ComputedStyle>>,
        viewport: Viewport,
        units: FontUnits,
    ) -> StyleMap {
        self.style_below(document, node, (parent.clone(), top), None, viewport, units)
    }

    fn style_below(
        &self,
        document: &Document,
        root: NodeId,
        (around, mut top): (Rc<ComputedStyle>, Option<Rc<ComputedStyle>>),
        container: Option<&Element>,
        viewport: Viewport,
        units: FontUnits,
    ) -> StyleMap {
        let active: Vec<bool> =
            self.rules.iter().map(|r| r.media.iter().all(|m| m.matches(viewport))).collect();
        let context = Context {
            document: &Tree::new(document),
            container,
            viewport,
            active,
            substitutions: Substitutions::default(),
            units,
            shared: RefCell::default(),
        };
        let mut styles = StyleMap::new();
        let mut open: Vec<(NodeId, Rc<ComputedStyle>)> = vec![(root, around)];
        while let Some((id, parent)) = open.pop() {
            let mut inside = parent.clone();
            if document.element(id).is_some() {
                inside = self.style_element(&context, id, &parent, top.as_deref());
                top.get_or_insert_with(|| inside.clone());
                styles.insert(id, inside.clone());
            }
            let first = open.len();
            let children = document.flat_children(id).filter(|child| document.element(*child).is_some());
            open.extend(children.map(|child| (child, inside.clone())));
            open[first..].reverse();
        }
        styles
    }

    /// The rules that match an element, and those for its pseudo-elements.
    fn find(&self, context: &Context, id: NodeId, element: &Element) -> [Vec<Match>; 2] {
        let Context { document, ref active, .. } = *context;
        let mut found = [Vec::new(), Vec::new()];
        let mut add = |index: usize, depth: u32| {
            found[usize::from(self.rules[index].selector.subject.pseudo_element.is_some())]
                .push((index, depth));
        };
        let mut look = |looks: Looks| {
            let Looks { scope, host, depth } = looks;
            document.seen_from(host, || {
                for buckets in [&scope.elements, &scope.pseudo_elements] {
                    for index in buckets.candidates(element) {
                        if active[index] && matches(&self.rules[index].selector, document, id) {
                            add(index, depth);
                        }
                    }
                }
            });
        };
        look(Looks { scope: &self.user_agent, host: None, depth: 0 });
        if self.trees.is_empty() {
            look(Looks { scope: &self.page, host: None, depth: 0 });
            return found;
        }
        let own = self.looks(document, id);
        if let Some(looks) = own {
            look(looks);
        }
        if let Some(root) = document.shadow_root(id)
            && let Some(scope) = self.trees.get(&root).map(|index| &self.shadows[*index])
        {
            let depth = depth(document, root);
            document.seen_from(Some(id), || {
                for index in scope.host.iter().filter(|index| active[**index]) {
                    if matches(&self.rules[*index].selector, document, id) {
                        add(*index, depth);
                    }
                }
            });
        }
        let mut slot = document.slot_of(id);
        while let Some(around) = slot {
            if let Some(Looks { scope, host, depth }) = self.looks(document, around) {
                for index in scope.slotted.iter().filter(|index| active[**index]) {
                    let selector = &self.rules[*index].selector;
                    let Some(Reach::Slotted(inside)) = selector.subject.reach.as_deref() else { continue };
                    if document.seen_from(None, || inside.matches(document, id))
                        && document.seen_from(host, || matches_around(selector, document, around))
                    {
                        add(*index, depth);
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
                for index in scope.parts.iter().filter(|index| active[**index]) {
                    let selector = &self.rules[*index].selector;
                    let Some(Reach::Part { names: wanted, state }) = selector.subject.reach.as_deref() else {
                        continue;
                    };
                    if wanted.iter().all(|name| names.contains(&name.as_str()))
                        && document.seen_from(None, || matches_states(state, document, id))
                        && document.seen_from(host, || matches_around(selector, document, around))
                    {
                        add(*index, depth);
                    }
                }
            }
            is_first = false;
            names = exported(document.element(around), &names);
            host = document.host(document.root_of(around));
        }
        found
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

    fn style_element(
        &self,
        context: &Context,
        id: NodeId,
        parent: &Rc<ComputedStyle>,
        root: Option<&ComputedStyle>,
    ) -> Rc<ComputedStyle> {
        let Context { document, viewport, ref substitutions, units, ref shared, container, .. } = *context;
        let Some(element) = document.element(id) else { return ComputedStyle::inheriting(parent).into() };
        let [rules, part_rules] = self.find(context, id, element);
        let source: Source = (Rc::as_ptr(parent), rules, part_rules);
        let (_, rules, part_rules) = &source;
        let hints = hints(document, id, element, container);
        let inline = element.style_attribute().map(parse_declarations).unwrap_or_default();
        // Attributes give way to any style sheet of the page.
        let weakest = key(Origin::Author, false, u32::MAX, false, 0, Specificity::default(), 0);
        let mut matched: Vec<(Key, &Declaration)> = hints.iter().map(|d| (weakest, d)).collect();
        let is_on_top = document.top_layer().contains(&id);
        // The first element is what others are relative to.
        let is_shared =
            hints.is_empty() && element.style_attribute().is_none() && root.is_some() && !is_on_top;
        if is_shared && let Some(style) = shared.borrow().get(&source) {
            return style.clone();
        }
        rules.iter().for_each(|rule| self.declarations(*rule, &mut matched));
        let depth = if inline.is_empty() { 0 } else { depth(document, document.root_of(id)) };
        let own = |d| key(Origin::Author, d, depth, true, UNLAYERED, Specificity::default(), 0);
        matched.extend(inline.iter().map(|d| (own(d.important), d)));
        let compute =
            |matched: &mut Vec<(Key, &Declaration)>, parent: &ComputedStyle, root: Option<&ComputedStyle>| {
                ComputedStyle::compute(&cascade(matched), parent, root, viewport, substitutions, units)
            };
        let mut style = compute(&mut matched, parent, root);
        if is_on_top {
            style.lift();
        }

        let mut parts: [Vec<(Key, &Declaration)>; PARTS.len()] = Default::default();
        for rule in part_rules {
            let subject = &self.rules[rule.0].selector.subject;
            if let Some(part) = PARTS.iter().position(|part| subject.pseudo_element == Some(*part)) {
                self.declarations(*rule, &mut parts[part]);
            }
        }
        if parts.iter().any(|part| !part.is_empty()) {
            let root = Some(root.unwrap_or(&style));
            let styles = PARTS.iter().zip(&mut parts).map(|(part, matched)| {
                // Without content there is no box, whatever else is set.
                let boxless = matches!(part, PseudoElement::Before | PseudoElement::After)
                    && !matched.iter().any(|(_, d)| d.property == Longhand::Content);
                let mut computed = (!matched.is_empty() && !boxless).then(|| compute(matched, &style, root));
                if let (PseudoElement::Backdrop, Some(style)) = (part, &mut computed) {
                    style.lift();
                    style.is_backdrop = true;
                }
                computed.map(Rc::new)
            });
            let mut styles = styles.collect::<Vec<_>>().into_iter();
            let mut next = || styles.next().flatten();
            let parts = Parts {
                before: next(),
                after: next(),
                marker: next(),
                first_letter: next(),
                placeholder: next(),
                backdrop: next(),
            };
            style.parts = (parts != Parts::default()).then(|| parts.into());
        }
        let style = Rc::new(style);
        if is_shared {
            shared.borrow_mut().insert(source, style.clone());
        }
        style
    }

    fn declarations<'a>(&'a self, (index, depth): Match, out: &mut Vec<(Key, &'a Declaration)>) {
        let rule = &self.rules[index];
        out.extend(rule.declarations.iter().map(|d| {
            let specificity = rule.selector.specificity;
            (key(rule.origin, d.important, depth, false, rule.layer, specificity, rule.order), d)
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

const PARTS: [PseudoElement; 6] = [
    PseudoElement::Before,
    PseudoElement::After,
    PseudoElement::Marker,
    PseudoElement::FirstLetter,
    PseudoElement::Placeholder,
    PseudoElement::Backdrop,
];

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
