use super::custom::Substitutions;
use super::hints::hints;
use super::{ComputedStyle, FontUnits};

use super::CounterStyles;
use super::computed::Parts;
use crate::selectors::{Compound, PseudoClass, PseudoElement, Selector, Specificity, Tree, matches};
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
type Source = (*const ComputedStyle, Vec<usize>, Vec<usize>);

struct IndexedRule {
    selector: Selector,
    declarations: Rc<[Declaration]>,
    media: Vec<Rc<MediaQueryList>>,
    origin: Origin,
    layer: Option<usize>,
    order: usize,
}

/// Matches rules against a document. Rules are bucketed by the most selective
/// part of their subject, so each element only tests rules that could apply.
pub struct StyleEngine {
    rules: Vec<IndexedRule>,
    elements: Buckets,
    /// Rules for pseudo-elements, by the element they are part of.
    pseudo_elements: Buckets,
    layers: Vec<LayerName>,
    counter_styles: Vec<CounterStyleRule>,
    font_faces: Vec<FontFaceRule>,
    font_palettes: Vec<FontPaletteRule>,
    /// How strong each layer is.
    ranks: Vec<u32>,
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

/// How strong a declaration is: its origin, whether it is from an attribute,
/// its layer, its selector and its place.
type Key = (u8, bool, u32, Specificity, usize);

const UNLAYERED: u32 = u32::MAX / 2;

fn key(
    origin: Origin,
    important: bool,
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
    (origin, inline, if important { u32::MAX - layer } else { layer }, specificity, order)
}

impl StyleEngine {
    pub fn new<'a>(author: impl IntoIterator<Item = &'a Stylesheet>) -> Self {
        let mut engine = Self {
            rules: Vec::new(),
            elements: Buckets::default(),
            pseudo_elements: Buckets::default(),
            layers: Vec::new(),
            counter_styles: Vec::new(),
            font_faces: Vec::new(),
            font_palettes: Vec::new(),
            ranks: Vec::new(),
        };
        engine.add(&parse_stylesheet(include_str!("user_agent.css")), Origin::UserAgent);
        for sheet in author {
            engine.add(sheet, Origin::Author);
        }
        engine.ranks = rank(&engine.layers);
        engine
    }

    fn add(&mut self, sheet: &Stylesheet, origin: Origin) {
        let layers: Vec<usize> = sheet
            .layers
            .iter()
            .map(|path| {
                let anonymous = path.iter().any(|name| name.starts_with('('));
                let layer = (path.clone(), if anonymous { self.rules.len() + 1 } else { 0 });
                self.layers.iter().position(|known| *known == layer).unwrap_or_else(|| {
                    self.layers.push(layer);
                    self.layers.len() - 1
                })
            })
            .collect();
        self.counter_styles.extend(sheet.counter_styles.iter().cloned());
        self.font_faces.extend(sheet.font_faces.iter().cloned());
        self.font_palettes.extend(sheet.font_palettes.iter().cloned());
        for rule in &sheet.rules {
            for selector in &rule.selectors.0 {
                let index = self.rules.len();
                let subject = &selector.subject;
                let buckets = match subject.pseudo_element {
                    Some(PseudoElement::Other) => continue,
                    Some(_) => &mut self.pseudo_elements,
                    None => &mut self.elements,
                };
                buckets.add(subject, index);
                self.rules.push(IndexedRule {
                    selector: selector.clone(),
                    declarations: rule.declarations.clone(),
                    media: rule.media.clone(),
                    origin,
                    layer: rule.layer.map(|layer| layers[layer]),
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
        let active: Vec<bool> =
            self.rules.iter().map(|r| r.media.iter().all(|m| m.matches(viewport))).collect();
        let context = Context {
            document: &Tree::new(document),
            container: container.and_then(|container| document.element(container)),
            viewport,
            active,
            substitutions: Substitutions::default(),
            units,
            shared: RefCell::default(),
        };
        let mut styles = StyleMap::new();
        let initial = Rc::new(ComputedStyle::default());
        let mut top: Option<Rc<ComputedStyle>> = None;
        // Tree order guarantees that a parent is styled before its children.
        for id in document.descendants(root) {
            if document.element(id).is_none() {
                continue;
            }
            let parent = document.parent(id).and_then(|p| styles.get(&p)).unwrap_or(&initial);
            let style = self.style_element(&context, id, parent, top.as_deref());
            top.get_or_insert_with(|| style.clone());
            styles.insert(id, style);
        }
        styles
    }

    fn style_element(
        &self,
        context: &Context,
        id: NodeId,
        parent: &Rc<ComputedStyle>,
        root: Option<&ComputedStyle>,
    ) -> Rc<ComputedStyle> {
        let Context { document, viewport, ref active, ref substitutions, units, ref shared, container } =
            *context;
        let Some(element) = document.element(id) else { return ComputedStyle::inheriting(parent).into() };
        let matching = |buckets: &Buckets| -> Vec<usize> {
            let applies =
                |index: &usize| active[*index] && matches(&self.rules[*index].selector, document, id);
            buckets.candidates(element).filter(applies).collect()
        };
        let source = (Rc::as_ptr(parent), matching(&self.elements), matching(&self.pseudo_elements));
        let (_, rules, part_rules) = &source;
        let hints = hints(document, id, element, container);
        let inline = element.attr("style").map(parse_declarations).unwrap_or_default();
        // Attributes give way to any style sheet of the page.
        let weakest = key(Origin::Author, false, false, 0, Specificity::default(), 0);
        let mut matched: Vec<(Key, &Declaration)> = hints.iter().map(|d| (weakest, d)).collect();
        let is_on_top = document.top_layer().contains(&id);
        // The first element is what others are relative to.
        let is_shared = hints.is_empty() && element.attr("style").is_none() && root.is_some() && !is_on_top;
        if is_shared && let Some(style) = shared.borrow().get(&source) {
            return style.clone();
        }
        rules.iter().for_each(|index| self.declarations(*index, &mut matched));
        let own = |d| key(Origin::Author, d, true, UNLAYERED, Specificity::default(), 0);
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
        for index in part_rules {
            let subject = &self.rules[*index].selector.subject;
            if let Some(part) = PARTS.iter().position(|part| subject.pseudo_element == Some(*part)) {
                self.declarations(*index, &mut parts[part]);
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

    fn declarations<'a>(&'a self, index: usize, out: &mut Vec<(Key, &'a Declaration)>) {
        let rule = &self.rules[index];
        let layer = rule.layer.map_or(UNLAYERED, |layer| self.ranks[layer]);
        out.extend(rule.declarations.iter().map(|d| {
            (key(rule.origin, d.important, false, layer, rule.selector.specificity, rule.order), d)
        }));
    }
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
