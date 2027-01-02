mod blocks;
mod calls;
mod view_transition;
pub use view_transition::{ViewBox, ViewGroup};

use self::blocks::{Block, Forms, News, Shadow};
use self::calls::OwnCalls;
use super::custom::{CustomProperties, Substitutions};
use super::hints::hints;
use super::{ComputedStyle, FontUnits, StyleInput, StyleMap, Styles};

use super::CounterStyles;
use super::computed::{BarLook, CueClasses, CueStyle, FirstLines, GaugeLook, LineRules, Parts};
use super::containers::{Containers, Lookup};
use super::effects::{Effect, Effects, Keyframe, Overlay};
use super::functions::Facts as OwnFacts;
use super::registry::Registry;
use super::rollback::{self, Cascaded, Whole};
use super::styles::HighlightLayer;
use crate::decoration::{LineStyle, Lines, Thickness};
use crate::hash::{FastHasher, FastMap, FastSet};
use crate::selectors::dependencies::{Dependencies, Feature, Target};
use crate::selectors::names::{Filter, Name, Names};
use crate::selectors::scope::ScopeRule;
use crate::selectors::{
    BarPart, Compound, CueSelector, Facts, GaugePart, PseudoElement, Reach, Selector, Specificity, Tree,
    matches, matches_around, matches_states, work,
};
use crate::syntax::{
    ContainerQueries, CounterStyleRule, FontFaceRule, FontFeatureValuesRule, FontPaletteRule, FunctionRule,
    KeyframesRule, MediaQueryList, PageRule, PositionTryRule, PropertyRule, Stylesheet, ViewTransitionRule,
    parse_declarations, parse_stylesheet,
};
use crate::values::anchor::{AnchorPart, Depths};
use crate::values::background::LayerPart;
use crate::values::font::{FontFace, FontFeatureValues, FontPalette};
use crate::values::position_try::Try;
use crate::values::registered::Registration;
use crate::values::scroll::BarWidth;
use crate::values::{
    Color, Declaration, Display, Float, Gauge, Language, LengthPercentage, LineHeight, Longhand, UserSelect,
    Value,
};
use spook_dom::{Document, Element, Mode, Namespace, NodeId};
use spook_encoding::Encoding;
use std::cell::{Cell, RefCell};
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

/// Outer None means unspecified; a specified currentColor must stop
/// inheritance of an ancestor's explicit decoration color.
#[derive(Default)]
pub(super) struct HighlightDecoration {
    pub lines: Option<Lines>,
    pub style: Option<LineStyle>,
    pub color: Option<Option<Color>>,
    pub thickness: Option<Thickness>,
    /// `auto` is there as well.
    pub offset: Option<Option<LengthPercentage>>,
    /// A specified `none` stops inheritance as well.
    pub shadows: Option<Option<Rc<[crate::values::background::Shadow]>>>,
}

/// What the user asked the system for, so that pages are easier to use.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Needs {
    pub less_motion: bool,
    /// Colors that are easier to tell apart.
    pub more_contrast: bool,
    /// The user agent enforces a limited system palette.
    pub forced_colors: bool,
}

/// The size of the initial containing block, in CSS pixels, and what else
/// everything in it depends on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Viewport {
    pub width: f32,
    pub height: f32,
    /// Whether the user prefers dark pages.
    pub dark: bool,
    /// Set for printed pages: the size that media queries ask about. The other
    /// one is that of the first page, without its margins.
    pub paper: Option<[f32; 2]>,
    pub needs: Needs,
    /// How many pixels of the screen there are for each CSS pixel.
    pub density: f32,
    /// Set in frames: the size of the window that they are in.
    pub window: Option<[f32; 2]>,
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
    pub containers: &'a Containers,
    /// What counts instead of what animates an element.
    pub instead: Option<&'a [Declaration]>,
    /// Asks how something looks later on.
    pub samples: Option<&'a Samples<'a>>,
}

/// Styles of an element or pseudo-element with other effects.
pub(super) struct Samples<'a> {
    pub part: Option<PseudoElement>,
    pub effects: &'a [Vec<Effect>],
    pub styles: RefCell<Vec<ComputedStyle>>,
}

/// Styles by all that most of them depend on: the address of the style of the
/// parent, the rules that match the element and its pseudo-elements, and what
/// its attributes say. Elements that have it in common share a style.
#[derive(Default)]
pub(super) struct Shared {
    /// With the style of the parent, so that nothing else gets its address.
    styles: RefCell<FastMap<Source, StylePair>>,
    /// How long all that attributes say is together.
    said: Cell<usize>,
    /// How many there were after those that nobody has were last let go.
    used: Cell<usize>,
}

type Source = (*const ComputedStyle, Rc<Matches>, Option<Rc<str>>);

type StylePair = (Rc<ComputedStyle>, Rc<ComputedStyle>);

/// More shared styles than this are not worth their memory.
const MAX_SHARED: usize = 20_000;

/// The same for the bytes that attributes have, of one element and of all.
const MAX_SAID: [usize; 2] = [4 << 10, 4 << 20];

/// How many more are kept, at least and at most, although maybe no element has
/// them any more. The next one may get them again.
const MAX_UNUSED: [usize; 2] = [1_000, 5_000];

impl Shared {
    pub(super) fn clear(&self) {
        self.styles.borrow_mut().clear();
        self.said.set(0);
        self.used.set(0);
    }

    fn add(&self, source: Source, styles: StylePair) {
        let said = self.said.get() + source.2.as_ref().map_or(0, |said| said.len());
        if said <= MAX_SAID[1] {
            self.said.set(said);
            self.styles.borrow_mut().insert(source, styles);
        }
    }

    /// Lets go of old styles if there are many. Looking for those that nobody has
    /// waits until many are new, so that it takes little for each.
    pub fn trim(&mut self) {
        let styles = self.styles.get_mut();
        let used = self.used.get();
        if styles.len() < used + used.clamp(MAX_UNUSED[0], MAX_UNUSED[1])
            && self.said.get() <= MAX_SAID[1] / 2
        {
            return;
        }
        // Those that only have others in here inside go the next time.
        styles.retain(|_, (_, style)| Rc::strong_count(style) > 1);
        self.used.set(styles.len());
        let said = styles.keys().filter_map(|(_, _, said)| said.as_ref());
        self.said.set(said.map(|said| said.len()).sum());
        if self.used.get() > MAX_SHARED || self.said.get() > MAX_SAID[1] / 2 {
            self.clear();
        }
    }
}

/// All that the attributes of an element say about its style, apart from which
/// rules match it. `Err` if it is too much, or if others with the same can look
/// different. In HTML this is only the `style` attribute.
fn said(document: &Tree, id: NodeId, element: &Element) -> Result<Option<Rc<str>>, ()> {
    use std::fmt::Write;
    let inline = element.style_attribute();
    // How strong it is depends on the tree that the element is in.
    if inline.is_some() && document.has_shadow_roots() || element.animated().is_some() {
        return Err(());
    }
    let mut said = String::new();
    if element.namespace == Namespace::Svg {
        let around = document.parent(id).and_then(|parent| document.element(parent));
        let is_inner = around.is_some_and(|e| e.namespace == Namespace::Svg && e.name != "foreignObject");
        said += if is_inner { "inner " } else { "outer " };
        said += if is_part(document, id, element) { "part " } else { "whole " };
        said += &element.name;
        let is_other = |name: &str| {
            !matches!(name, "id" | "class" | "style")
                && !name.starts_with("data-")
                && !name.starts_with("aria-")
        };
        for attribute in element.attributes.iter().filter(|attribute| is_other(&attribute.name)) {
            if said.len() + attribute.value.len() > MAX_SAID[0] {
                return Err(());
            }
            // Neither names nor values can be mistaken for each other.
            let _ = write!(said, "\0{}\0{}", attribute.name, attribute.value);
        }
    }
    if let Some(inline) = inline {
        said += "\0\0";
        said += inline;
    }
    if said.len() > MAX_SAID[0] {
        return Err(());
    }
    Ok((!said.is_empty()).then(|| said.into()))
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
    containers: Vec<Rc<ContainerQueries>>,
    scope: Option<Rc<ScopeRule>>,
    /// The element that its style sheet is in, if that has scopes.
    owner: Option<NodeId>,
    origin: Origin,
    /// Its layer in the list of its style sheet.
    named_layer: Option<usize>,
    /// How strong its layer is.
    layer: u32,
    /// Its place among those of its tree.
    order: usize,
    is_starting: bool,
    /// Whether its style sheet is gone.
    is_dead: bool,
}

impl IndexedRule {
    fn applies(&self, viewport: Viewport) -> bool {
        !self.is_dead && self.media.iter().all(|media| media.matches(viewport))
    }
}

/// Matches rules against a document.
pub struct StyleEngine {
    rules: Vec<IndexedRule>,
    user_agent: Scope,
    /// Our own rules for MathML, which others need not look at.
    mathml: Scope,
    /// The same for SVG.
    svg: Scope,
    /// More of them for HTML in quirks mode.
    quirks: Scope,
    /// Those for lists that pages can style. They only count once it is known
    /// that an element is one or is in one.
    base: Scope,
    base_rules: Range<u32>,
    /// What those depend on, which is only the state and names of elements.
    base_dependencies: Dependencies,
    /// Whether any `<select>` ever was such a list. Nobody looks at these rules
    /// before, so that they cost nothing in most documents.
    is_base_used: Cell<bool>,
    page: Scope,
    /// The style sheets of the document's own tree.
    blocks: Vec<Block>,
    cue_layers: Rc<super::cue::PageLayers>,
    shadows: Vec<Shadow>,
    forms: Forms,
    /// Which of `shadows` each shadow root has.
    trees: FastMap<NodeId, usize>,
    pub(super) names: Names,
    /// The `@scope` rules whose names are known.
    scopes: FastSet<*const ScopeRule>,
    /// Those whose dependencies are known.
    seen_scopes: FastSet<*const ScopeRule>,
    pub(super) dependencies: Dependencies,
    counter_styles: Vec<CounterStyleRule>,
    view_transitions: Vec<ViewTransitionRule>,
    font_faces: Vec<FontFaceRule>,
    font_palettes: Vec<FontPaletteRule>,
    font_feature_values: Vec<FontFeatureValuesRule>,
    /// What style sheets say about custom properties, the strongest last.
    properties: Vec<PropertyRule>,
    /// What scripts said about others, which is stronger.
    registrations: Vec<Rc<Registration>>,
    /// That of the document, for addresses in its attributes.
    encoding: Encoding,
    /// What is around the root element in a window of some size.
    outermost: RefCell<Option<(Viewport, Rc<ComputedStyle>)>>,
    /// Each with how strong its layer is.
    pub(super) pages: Vec<(u32, PageRule)>,
    /// With the shadow root whose style sheet has them, if any.
    keyframes: Vec<(Option<NodeId>, KeyframesRule)>,
    position_tries: Vec<(Option<NodeId>, PositionTryRule)>,
    functions: Vec<(Option<NodeId>, FunctionRule)>,
    /// How many rules no longer apply.
    dead: usize,
    /// Tells it from other engines.
    pub(super) id: u64,
    /// How often its style sheets were replaced.
    pub(super) version: u64,
    pub(super) news: News,
}

/// The rules of the style sheets of one tree. They are bucketed by the most
/// selective part of their subject, so each element only tests rules that
/// could apply.
#[derive(Default)]
pub struct Scope {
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
pub struct Buckets {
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
pub(super) type Key = (u8, u32, bool, u32, Specificity, u32, usize);

pub(super) const UNLAYERED: u32 = u32::MAX / 2;

pub(super) fn track_key(important: bool, specificity: Specificity, layer: u32) -> Key {
    // Normal STYLE blocks follow the document at equal priority. Important
    // declarations belong to the inner track context, ahead of document
    // layers but still subject to reversed layer order within the track.
    let depth = if important { u32::MAX } else { 0 };
    key(Origin::Author, important, depth, false, layer, specificity, usize::MAX)
}

/// Whether a page can replace how a control looks natively with this property:
/// <https://drafts.csswg.org/css-ui/#appearance-disabling-properties>
fn is_look(property: Longhand) -> bool {
    match property {
        // How it repeats and blends says nothing about the look.
        Longhand::Background(part) => !matches!(part, LayerPart::Repeat | LayerPart::Blend),
        Longhand::BackgroundColor
        | Longhand::BorderWidth(_)
        | Longhand::BorderStyle(_)
        | Longhand::BorderColor(_)
        | Longhand::BorderImage(_)
        | Longhand::BorderRadius(_) => true,
        _ => false,
    }
}

/// Whether a page replaces how a control looks natively, with something that no
/// stronger declaration takes back. What comes from attributes has the key
/// `weakest` and does not count.
fn has_own_look(matched: &[(Key, &Declaration)], weakest: Key) -> bool {
    let is_own = |key: Key| matches!(key.0, 1 | 2) && key != weakest;
    if !matched.iter().any(|(key, d)| is_own(*key) && is_look(d.property)) {
        return false;
    }
    let is_wanted = |(_, d): &&(Key, &Declaration)| d.property == Longhand::All || is_look(d.property);
    let mut looks: Vec<_> = matched.iter().filter(is_wanted).copied().collect();
    looks.sort_by_key(|(key, _)| *key);
    let declarations: Vec<_> = looks.iter().map(|(_, d)| *d).enumerate().collect();
    let whole = Whole::get();
    let left = rollback::settle(&declarations, &looks, &whole);
    left.iter().any(|(index, d)| is_own(looks[*index].0) && is_look(d.property))
}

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
            Some(Reach::ViewTransition { .. }) => return,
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
pub type Owned = (Rc<Stylesheet>, Option<NodeId>);

/// That element, if it matters for the rules.
fn owner((sheet, owner): &Owned) -> Option<NodeId> {
    owner.filter(|_| sheet.rules.iter().any(|rule| rule.scope.is_some()))
}

impl Viewport {
    pub const fn screen(width: f32, height: f32) -> Self {
        Self {
            width,
            height,
            dark: false,
            paper: None,
            needs: Needs { less_motion: false, more_contrast: false, forced_colors: false },
            density: 1.0,
            window: None,
        }
    }
}

impl StyleEngine {
    pub fn new(author: impl IntoIterator<Item = Rc<Stylesheet>>) -> Self {
        Self::with_shadows(author.into_iter().map(|sheet| (sheet, None)), std::iter::empty())
    }

    /// For a document in which some shadow roots have style sheets of their own.
    pub fn with_shadows(
        author: impl IntoIterator<Item = Owned>,
        shadows: impl IntoIterator<Item = (NodeId, Vec<Owned>)>,
    ) -> Self {
        static COUNT: AtomicU64 = AtomicU64::new(0);
        let mut engine = Self {
            rules: Vec::new(),
            user_agent: Scope::default(),
            mathml: Scope::default(),
            svg: Scope::default(),
            quirks: Scope::default(),
            base: Scope::default(),
            base_rules: 0..0,
            base_dependencies: Dependencies::default(),
            is_base_used: Cell::new(false),
            page: Scope::default(),
            blocks: Vec::new(),
            cue_layers: Rc::default(),
            shadows: Vec::new(),
            forms: Forms::default(),
            trees: FastMap::default(),
            names: Names::default(),
            scopes: FastSet::default(),
            seen_scopes: FastSet::default(),
            dependencies: Dependencies::default(),
            counter_styles: Vec::new(),
            view_transitions: Vec::new(),
            font_faces: Vec::new(),
            font_palettes: Vec::new(),
            font_feature_values: Vec::new(),
            properties: Vec::new(),
            registrations: Vec::new(),
            encoding: Encoding::Utf8,
            outermost: RefCell::default(),
            pages: Vec::new(),
            keyframes: Vec::new(),
            position_tries: Vec::new(),
            functions: Vec::new(),
            dead: 0,
            id: COUNT.fetch_add(1, Ordering::Relaxed),
            version: 0,
            news: News::default(),
        };
        thread_local! {
            static OWN: Rc<Stylesheet> = parse_stylesheet(include_str!("user_agent.css")).into();
            static MATHML: Rc<Stylesheet> = parse_stylesheet(include_str!("mathml.css")).into();
            static SVG: Rc<Stylesheet> = parse_stylesheet(include_str!("svg.css")).into();
            static QUIRKS: Rc<Stylesheet> = parse_stylesheet(include_str!("quirks.css")).into();
            static BASE: Rc<Stylesheet> = parse_stylesheet(include_str!("base_select.css")).into();
        }
        engine.user_agent = engine.own(OWN.with(Rc::clone));
        engine.mathml = engine.own(MATHML.with(Rc::clone));
        engine.svg = engine.own(SVG.with(Rc::clone));
        engine.quirks = engine.own(QUIRKS.with(Rc::clone));
        let first = engine.rules.len() as u32;
        engine.base = engine.own(BASE.with(Rc::clone));
        engine.base_rules = first..engine.rules.len() as u32;
        for (index, rule) in engine.rules.iter().enumerate() {
            let is_base = engine.base_rules.contains(&(index as u32));
            let dependencies = if is_base { &mut engine.base_dependencies } else { &mut engine.dependencies };
            dependencies.add(&engine.names, &rule.selector);
        }
        engine.update(author.into_iter().collect(), shadows.into_iter().collect());
        engine
    }

    /// Takes in one of our own style sheets, which have no layers.
    fn own(&mut self, sheet: Rc<Stylesheet>) -> Scope {
        let mut scope = Scope::default();
        self.block(&(sheet, None), Origin::UserAgent, &mut scope);
        scope
    }

    /// Whether any `<select>` ever was one that pages can style.
    pub(super) fn uses_base(&self) -> bool {
        self.is_base_used.get()
    }

    /// What the rules that count depend on.
    fn all_dependencies(&self) -> impl Iterator<Item = &Dependencies> {
        std::iter::once(&self.dependencies).chain(self.uses_base().then_some(&self.base_dependencies))
    }

    /// Whether anything can depend on what is in it or after it by a `:has()`.
    pub(super) fn has_having(&self) -> bool {
        self.all_dependencies().any(|dependencies| !dependencies.having.is_empty())
    }

    /// Whether any rule asks for this.
    pub(super) fn asks_for(&self, feature: Feature) -> bool {
        self.all_dependencies().any(|dependencies| dependencies.contains(feature))
    }

    /// Whether it may matter that an element with these names has another feature.
    pub(super) fn concerns(&self, feature: Feature, names: &[Name]) -> bool {
        self.all_dependencies().any(|dependencies| dependencies.concerns(feature, names))
    }

    /// What it means that an element with these names has another feature.
    pub(super) fn targets<'a>(
        &'a self,
        feature: Feature,
        names: &'a [Name],
    ) -> impl Iterator<Item = Target> + 'a {
        self.all_dependencies().flat_map(move |dependencies| dependencies.targets(feature, names))
    }

    /// Whether a new rule matches an element, or may do so.
    pub(super) fn is_new_for(&self, context: &Context, id: NodeId, element: &Element, facts: &Facts) -> bool {
        let Context { document, active, .. } = *context;
        let fresh = &self.news.fresh;
        let is_match = |index: u32| {
            let rule = &self.rules[index as usize];
            active[index as usize]
                && facts.around.may_contain(&rule.around)
                && rule.proximity(document, id, || matches(&rule.selector, document, id)).is_some()
        };
        let is_inner = || document.has_shadow_roots() && document.host(document.root_of(id)).is_some();
        if !fresh.parts.is_empty() && element.attr("part").is_some() && is_inner() {
            return true;
        }
        let found = document.seen_from(None, || {
            let mut buckets = [&fresh.elements, &fresh.pseudo_elements].into_iter();
            buckets.any(|buckets| buckets.candidates(&facts.names).any(is_match))
        });
        found && !is_inner()
    }

    /// Whether any of these rules is about highlighted text.
    pub(super) fn selects(&self, matches: &Matches) -> bool {
        let part = |rule: &Match| self.rules[rule.0 as usize].selector.subject.pseudo_element;
        matches.parts.iter().any(|rule| {
            use PseudoElement::{Highlight, Selection, TargetText};
            matches!(part(rule), Some(Selection | TargetText | Highlight))
        })
    }

    /// Whether any of these rules that are from the page sets a property.
    pub(super) fn page_sets(&self, matches: &Matches, property: Longhand) -> bool {
        matches.own.iter().map(|rule| &self.rules[rule.0 as usize]).any(|rule| {
            matches!(rule.origin, Origin::Author) && rule.declarations.iter().any(|d| d.property == property)
        })
    }

    /// Sets the encoding of the document, before anything has a style.
    pub fn set_encoding(&mut self, encoding: Encoding) {
        self.encoding = encoding;
    }

    /// Sets what scripts registered. The next style is the first to have it.
    pub fn register(&mut self, all: &[Rc<Registration>]) {
        if self.registrations != all {
            self.registrations = all.to_vec();
            self.news.has_properties = true;
            self.outermost.take();
        }
    }

    /// Whether a custom property may be registered in some window.
    pub fn is_registered(&self, name: &str) -> bool {
        self.registrations
            .iter()
            .chain(self.properties.iter().map(|rule| &rule.registration))
            .any(|own| *own.name == *name)
    }

    /// The style that root elements inherit from. It has the initial values of
    /// registered properties.
    pub(super) fn outermost(&self, viewport: Viewport) -> Rc<ComputedStyle> {
        if self.properties.is_empty() && self.registrations.is_empty() {
            return Rc::default();
        }
        let mut known = self.outermost.borrow_mut();
        if let Some((_, style)) = known.as_ref().filter(|(other, _)| *other == viewport) {
            return style.clone();
        }
        let applies = |rule: &&PropertyRule| rule.media.iter().all(|media| media.matches(viewport));
        let rules = self.properties.iter().filter(applies).map(|rule| &rule.registration);
        let registry = Registry::new(rules.chain(&self.registrations).cloned(), viewport);
        // Most windows make no difference.
        let same = known.take().filter(|(_, style)| match style.custom.registry() {
            Some(old) => **old == registry,
            None => registry.is_empty(),
        });
        let make = || {
            let mut style = ComputedStyle::default();
            if !registry.is_empty() {
                style.custom = CustomProperties::initial(registry.into());
            }
            style.into()
        };
        let style = same.map_or_else(make, |(_, style)| style);
        *known = Some((viewport, style.clone()));
        style
    }

    /// The types of the view transitions to and from other documents, or `None` if
    /// this one takes part in none. Only the strongest rule counts:
    /// <https://drafts.csswg.org/css-view-transitions-2/#resolve-view-transition-rule>
    pub fn navigation_types(&self, viewport: Viewport) -> Option<Vec<String>> {
        let applies = |rule: &&ViewTransitionRule| rule.media.iter().all(|media| media.matches(viewport));
        let rule = &self.view_transitions.iter().rev().find(applies)?.rule;
        (rule.is_auto == Some(true)).then(|| rule.types.clone().unwrap_or_default())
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

    /// The declarations of the `@position-try` that an element names, and how
    /// deep in shadow trees that is.
    fn position_try(
        &self,
        context: &Context,
        node: NodeId,
        name: &str,
        from: u32,
    ) -> Option<(&[Declaration], u32)> {
        if self.position_tries.is_empty() {
            return None;
        }
        let document = context.document;
        let mut root = match document.has_shadow_roots() {
            true => tree_at(document, node, from),
            false => document.root_of(node),
        };
        loop {
            let host = document.host(root);
            let tree = host.map(|_| root);
            let applies =
                |rule: &PositionTryRule| rule.media.iter().all(|media| media.matches(context.viewport));
            let mut rules = self.position_tries.iter().rev();
            if let Some((_, rule)) =
                rules.find(|(own, rule)| *own == tree && *rule.name == *name && applies(rule))
            {
                return Some((&rule.declarations, depth(document, root)));
            }
            root = document.root_of(host?);
        }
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

    /// What the names of features stand for, in the order of the rules.
    pub fn font_feature_values(&self, viewport: Viewport) -> impl Iterator<Item = &Rc<FontFeatureValues>> {
        let applies =
            move |rule: &&FontFeatureValuesRule| rule.media.iter().all(|media| media.matches(viewport));
        self.font_feature_values.iter().filter(applies).map(|rule| &rule.values)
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
        self.rules.iter().map(|rule| !rule.is_starting && rule.applies(viewport)).collect()
    }

    /// The same along with those for something new, if there are any.
    pub(super) fn starting(&self, viewport: Viewport) -> Option<Vec<bool>> {
        let has_any = self.rules.iter().any(|rule| rule.is_starting && rule.applies(viewport));
        has_any.then(|| self.rules.iter().map(|rule| rule.applies(viewport)).collect())
    }

    /// The rules that match an element, and those for its pseudo-elements.
    /// Those for pseudo-elements may still be in an `@container` that is not
    /// about these.
    pub(super) fn find(
        &self,
        (context, styles): (&Context, &StyleMap),
        id: NodeId,
        element: &Element,
        facts: &Facts,
    ) -> Matches {
        let Context { document, active, .. } = *context;
        let lookup = Lookup { context, styles, node: id, own: None };
        let mut found = Matches::default();
        let mut add = |index: u32, depth: u32, proximity: u32| {
            let rule = &self.rules[index as usize];
            // These are only for one kind of element.
            let is_other = match rule.selector.subject.pseudo_element {
                Some(PseudoElement::Cue) => !element.is_html("video"),
                Some(PseudoElement::DetailsContent) => !element.is_html("details"),
                Some(PseudoElement::Picker | PseudoElement::PickerIcon) => {
                    !element.is_html("select") || element.is_list_box()
                }
                Some(PseudoElement::Checkmark) => !element.is_html("option"),
                Some(PseudoElement::FileButton) => !is_field(element, "file"),
                Some(PseudoElement::SliderTrack | PseudoElement::SliderThumb) => !is_field(element, "range"),
                _ => false,
            };
            if is_other {
                return;
            }
            let is_part = rule.selector.subject.pseudo_element.is_some();
            if !is_part && !rule.containers.is_empty() && !lookup.matches(&rule.containers) {
                return;
            }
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
        let own = match element.namespace {
            Namespace::MathMl => &self.mathml,
            Namespace::Svg => &self.svg,
            _ => &self.user_agent,
        };
        look(Looks { scope: own, host: None, depth: 0 });
        if std::ptr::eq(own, &self.user_agent) && document.kind(id).mode == Mode::Quirks {
            look(Looks { scope: &self.quirks, host: None, depth: 0 });
        }
        if self.uses_base() && may_be_base(document, id, element) {
            look(Looks { scope: &self.base, host: None, depth: 0 });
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
            && let Some(scope) = self.trees.get(&root).map(|index| &self.shadows[*index].scope)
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
        let outer = |id: NodeId| {
            work::extra();
            document.host(document.root_of(id))
        };
        let mut host = if names.is_empty() { None } else { outer(id) };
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
            host = outer(around);
        }
        found
    }

    /// The selectors that match only here or in another engine, to find
    /// mistakes.
    pub(super) fn difference(&self, own: &Matches, other: &Self, right: &Matches) -> String {
        fn all<'a>(engine: &'a StyleEngine, matches: &Matches) -> Vec<&'a Selector> {
            let rules = matches.own.iter().chain(&matches.parts);
            rules.map(|rule| &engine.rules[rule.0 as usize].selector).collect()
        }
        let (own, right) = (all(self, own), all(other, right));
        // Names may have other numbers.
        let texts = |all: &[&Selector]| -> Vec<String> {
            let text = |s: &&Selector| format!("{:?}", (&s.subject, &s.highlight, &s.ancestry));
            all.iter().map(text).collect()
        };
        let (own, right) = (texts(&own), texts(&right));
        let only = |a: &[String], b: &[String]| -> Vec<String> {
            a.iter().filter(|rule| !b.contains(rule)).cloned().collect()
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
        let scope = &self.shadows[*self.trees.get(&root)?].scope;
        Some(Looks { scope, host: document.host(root), depth: depth(document, root) })
    }

    /// The style of an element that these rules match, and what it would be
    /// without effects if there are any.
    pub(super) fn compute(
        &self,
        (context, styles): (&Context, &StyleMap),
        id: NodeId,
        matches: &Rc<Matches>,
        parent: &Rc<ComputedStyle>,
        root: Option<&ComputedStyle>,
    ) -> (Rc<ComputedStyle>, Option<Rc<ComputedStyle>>) {
        let Context { document, viewport, substitutions, units, shared, container, .. } = *context;
        let Some(element) = document.element(id) else {
            return (ComputedStyle::inheriting(parent).into(), None);
        };
        let find_hints = || hints(document, id, element, container, self.encoding, viewport);
        // Reading those of pictures takes long, and is no use if another
        // element has the same.
        let is_svg = element.namespace == Namespace::Svg;
        let mut hints = if is_svg { Vec::new() } else { find_hints() };
        // Attributes give way to any style sheet of the page.
        let weakest = key(Origin::Author, false, u32::MAX, false, 0, Specificity::default(), 0);
        // The few that are important are not up to the page.
        let strongest = key(Origin::UserAgent, true, 0, false, UNLAYERED, Specificity::default(), 0);
        // The rows of lists are how these look without any style sheet of the
        // page, so they are there again where one goes back to that.
        let is_select = element.is_html("select");
        let of_rows = key(Origin::UserAgent, false, 0, true, UNLAYERED, Specificity::default(), 0);
        let normal = if is_select { of_rows } else { weakest };
        let place = |hint: &Declaration| if hint.important { strongest } else { normal };
        // Of a `<select>` only the picker is there.
        let is_picker_open = element.is_picker_open();
        let is_on_top = !is_picker_open && document.top_layer().contains(&id);
        // The first element is what others are relative to.
        let animated = match context.instead {
            Some(instead) => instead.to_vec(),
            None if element.extra.is_some() => super::presentation::animated(element),
            None => Vec::new(),
        };
        let effects =
            context.effects.get(&id).filter(|effects| !effects.is_empty() && context.instead.is_none());
        let of_document = || document.default_language(document.parent(id)?);
        let declared = element.declared_language().or_else(of_document).map(Language::new);
        let language = declared.filter(|language| *language != parent.text.language);
        // Usually the parent already knows. At a shadow boundary the source
        // of inherited styles and the source of editability can differ.
        let in_editor = if root.is_none()
            || element.attr("contenteditable").is_some()
            || document.has_shadow_roots() && document.parent(id) != document.flat_parent(id)
        {
            document.is_content_editable(id)
        } else {
            parent.in_editor
        };
        let is_shared = animated.is_empty()
            && (self.cue_layers.is_empty() || !element.is_html("video"))
            && !styles.is_current_marker(id)
            && !styles.marker_columns.contains_key(&id)
            && in_editor == parent.in_editor
            && language.is_none()
            && effects.is_none()
            && context.samples.is_none()
            && hints.is_empty()
            && root.is_some()
            && !is_on_top
            && !is_picker_open;
        let said = if is_shared { said(document, id, element) } else { Err(()) };
        let source = said.ok().map(|said| (Rc::as_ptr(parent), matches.clone(), said));
        if let Some(source) = &source
            && let Some((_, style)) = shared.styles.borrow().get(source)
        {
            return (style.clone(), None);
        }
        work::compute();
        if is_svg {
            hints = find_hints();
        }
        let mut matched: Vec<(Key, &Declaration)> = hints.iter().map(|d| (place(d), d)).collect();
        let inline = match element.style_attribute() {
            Some(css) if document.kind(id).mode == Mode::Quirks => {
                parse_declarations(&crate::without_quirks(css))
            }
            Some(css) => parse_declarations(css),
            None => Vec::new(),
        };
        // Rules for lists that pages can style. Whether a list is one is only
        // known from its style, and the others go by what is around them.
        let is_base = |rule: &&Match| self.base_rules.contains(&rule.0);
        let is_list = is_select && element.is_list_box();
        let is_in_base = match element.name.as_str() {
            "button" => parent.is_base_select(),
            "option" | "optgroup" | "legend" => parent.in_base_list,
            _ => false,
        };
        let usual_rules = matches.own.iter().filter(|rule| is_in_base || !is_base(rule));
        usual_rules.for_each(|rule| self.declarations(*rule, &mut matched));
        let depth = if inline.is_empty() { 0 } else { depth(document, document.root_of(id)) };
        let own = |d| key(Origin::Author, d, depth, true, UNLAYERED, Specificity::default(), 0);
        matched.extend(inline.iter().map(|d| (own(d.important), d)));
        // Round corners are part of the native look of controls, which goes away
        // with a border, corners or background from the page:
        // <https://drafts.csswg.org/css-ui/#appearance-disabling-properties>
        let is_gauge = ["meter", "progress"].iter().any(|name| element.is_html(name));
        let is_control = ["button", "input", "select", "textarea"].iter().any(|name| element.is_html(name));
        let is_restyled = (is_gauge || is_control) && has_own_look(&matched, weakest);
        // Those that draw what they are set to, whatever their look is.
        let is_drawn =
            is_gauge || element.is_html("input") && matches!(element.input_type(), "range" | "color");
        if is_restyled && !is_gauge {
            matched.retain(|(key, d)| key.0 != 0 || !matches!(d.property, Longhand::BorderRadius(_)));
        }
        // Neither is the least height that they have if the page gives them one.
        if is_control && !parent.writing.is_vertical() {
            let is_given = |(key, d): &&(Key, &Declaration)| {
                d.property == Longhand::Height && matches!(key.0, 1 | 2) && *key != weakest
            };
            let given = matched.iter().filter(is_given).max_by_key(|(key, _)| *key);
            if given.is_some_and(|(_, d)| matches!(d.value, Value::Length(_) | Value::Unparsed(_))) {
                matched.retain(|(key, d)| key.0 != 0 || d.property != Longhand::MinHeight);
            }
        }
        // Animations come after everything but what is important.
        let last = (1, u32::MAX, true, u32::MAX, Specificity::default(), 0, usize::MAX);
        matched.extend(animated.iter().map(|d| (last, d)));
        // What is in an SVG picture is drawn larger as a whole.
        let is_in_svg = element.namespace == Namespace::Svg && is_part(document, id, element);
        let drawn;
        let mut around: &ComputedStyle = parent;
        if is_in_svg && parent.scale != 1.0 {
            drawn = parent.drawn_larger();
            around = &drawn;
        }
        // Styles that depend on a container are only for what is in the same one.
        let asks = Cell::new(false);
        let is_base_picker = Cell::new(false);
        // What does not come from declarations.
        let settle = |style: &mut ComputedStyle, part: Option<PseudoElement>| {
            if let Some(part) = part {
                style.is_part = true;
                if part == PseudoElement::Picker {
                    style.in_base_list = is_base_picker.get();
                    style.appearance &= !style.in_base_list;
                    if is_picker_open {
                        style.lift();
                    }
                }
                if part == PseudoElement::Backdrop {
                    style.lift();
                }
                if part == PseudoElement::ScrollMarkerGroup {
                    style.contain_marker_group();
                }
                if part == PseudoElement::FirstLine {
                    (style.display, style.is_item) = (Display::Inline, false);
                }
                return;
            }
            super::mathml::settle(style, element);
            if is_select {
                let is_base = style.appearance_name == "base-select";
                style.appearance &= !is_base;
                style.in_base_list = is_base && is_list;
                // Closed lists with the native look keep their usual line.
                if style.appearance && !is_list {
                    style.line_height = LineHeight::Normal;
                }
            }
            if is_drawn {
                style.gauge = if style.appearance && !is_restyled { Gauge::Native } else { Gauge::Plain };
            }
            style.in_editor = in_editor;
            if in_editor {
                style.used_user_select = UserSelect::Contain;
            }
            if let Some(language) = language {
                style.speak(language);
            }
            if is_on_top {
                style.lift();
            }
        };
        // The same for corners, which are as in the default styles unless an
        // animation changes them.
        let settle_corners = |style: &mut ComputedStyle, usual: &[[LengthPercentage; 2]; 4]| {
            if !is_control || is_restyled || style.is_base_select() || style.border_radius != *usual {
                return;
            }
            // Only a list that opens is anything else with this one.
            let is_plain = is_select && !is_list && style.appearance_name == "menulist-button";
            style.has_native_corners = style.appearance && !is_plain;
            if !style.has_native_corners {
                style.border_radius = [const { [LengthPercentage::ZERO; 2] }; 4];
            }
        };
        let (asks_attributes, counts_siblings) = (Cell::new(false), Cell::new(false));
        let attribute = |name: &str| {
            asks_attributes.set(true);
            element.attr(name).map(str::to_owned)
        };
        let place = || {
            counts_siblings.set(true);
            document.sibling_counts(id)
        };
        let (asks_parent, asks_chance) = (Cell::new(false), Cell::new(false));
        let is_quirky = |name: &str| element.is_html(name) && document.kind(id).mode == Mode::Quirks;
        let (is_quirky_body, is_quirky_table) = (is_quirky("body"), is_quirky("table"));
        let compute = |matched: &mut Vec<(Key, &Declaration)>,
                       own: Option<&ComputedStyle>,
                       parent: &ComputedStyle,
                       root: Option<&ComputedStyle>,
                       effects: &[Effect],
                       part: Option<PseudoElement>| {
            let chance = |is_own: bool| {
                let mut hasher = FastHasher::default();
                substitutions.seed.hash(&mut hasher);
                if is_own {
                    asks_chance.set(true);
                    (id, part).hash(&mut hasher);
                }
                hasher.finish()
            };
            let body_color: Declaration;
            let mut declarations = cascade(matched);
            let lookup = Lookup { context, styles, node: id, own };
            let calls = OwnCalls { engine: self, lookup, matched, asks: &asks };
            let facts = OwnFacts {
                attribute: Some(&attribute),
                place: Some(&place),
                viewport: None,
                chance: Some(&chance),
                asks_parent: Some(&asks_parent),
                calls: Some(&calls),
            };
            if is_quirky_table
                && part.is_none()
                && !declarations.iter().any(|d| d.property == Longhand::Color || rollback::is_special(d))
            {
                body_color = Declaration {
                    property: Longhand::Color,
                    value: parent.body_color.map_or(Value::Initial, Value::Color),
                    important: false,
                    logical: false,
                };
                declarations.push(&body_color);
            }
            if is_in_svg {
                declarations.retain(|d| d.property != Longhand::Zoom);
            }
            let sized: Vec<_>;
            let keys = Cell::new(&matched[..]);
            let units_of = || {
                asks.set(true);
                lookup.units()
            };
            let style = |declarations: &[&Declaration], overlay: Option<&Overlay>| {
                let cascaded =
                    Cascaded { declarations, keys: keys.get(), containers: Some(&units_of), facts };
                let mut style =
                    ComputedStyle::compute(cascaded, parent, root, viewport, substitutions, units, overlay);
                if is_quirky_body && part.is_none() && parent.is_root {
                    style.body_color = Some(style.color);
                }
                style
            };
            let mut base = style(&declarations, None);
            // The default textarea height and the rows of fields and lists are
            // only for those that do not go by their content or by a size that
            // stands in for it. Being empty takes no rows from a list.
            let is_button = element.is_html("button");
            let is_emptied = (is_button || element.is_html("select")) && base.containment(false).height && {
                let stands_in = base.emptied_size(usize::from(!base.writing.is_vertical())).is_some();
                is_button || stands_in
            };
            if base.field_sizing_content && (element.is_html("textarea") || element.is_html("select"))
                || is_emptied
            {
                // Neither is the least height that controls have.
                let is_hint = |(key, d): &(Key, &Declaration)| {
                    (d.property == Longhand::Height || is_emptied && d.property == Longhand::MinHeight)
                        && (key.0 == 0 || *key == weakest)
                };
                sized = matched.iter().filter(|entry| !is_hint(entry)).copied().collect();
                declarations = sized.iter().map(|(_, d)| *d).collect();
                keys.set(&sized);
                base = style(&declarations, None);
            }
            if document.has_shadow_roots() {
                note_depths(&mut base, matched);
            }
            let options = |base: &ComputedStyle, overlay: Option<&Overlay>| {
                let anchor = base.anchor.as_ref().filter(|_| base.position.leaves_flow())?;
                let tries = anchor.tries.as_ref()?;
                if !tries.iter().any(|entry| matches!(entry, Try::Turned(Some(_), _))) {
                    return None;
                }
                let option = |entry: &Try| {
                    let Try::Turned(Some(name), _) = entry else { return None };
                    let (more, tree) = self.position_try(context, id, name, anchor.depths.tries)?;
                    // What is important wins, and so do animations.
                    let gives_way = |d: &&Declaration| {
                        !declarations.iter().any(|own| own.important && own.property == d.property)
                    };
                    let all: Vec<&Declaration> =
                        declarations.iter().copied().chain(more.iter().filter(gives_way)).collect();
                    let mut option = style(&all, overlay);
                    if document.has_shadow_roots() {
                        note_depths(&mut option, matched);
                        let is_anchor = |d: &Declaration| d.property == Longhand::Anchor(AnchorPart::Default);
                        if let Some(own) = &mut option.anchor {
                            let own = Rc::make_mut(own);
                            if more.iter().any(is_anchor) {
                                own.depths.anchor = tree;
                            }
                            if more.iter().any(has_functions) {
                                own.depths.functions = tree;
                            }
                        }
                    }
                    Some(Rc::new(option))
                };
                Some(tries.iter().map(option).collect::<Rc<[_]>>())
            };
            let add = |style: &mut ComputedStyle, options: Option<Rc<[_]>>| {
                if options.is_some() {
                    Rc::make_mut(style.anchor.get_or_insert_default()).options = options;
                }
            };
            if let Some(samples) = context.samples.filter(|samples| samples.part == part) {
                // Styles of keyframes stay the same all the time.
                let known: RefCell<FastMap<*const Declaration, ComputedStyle>> = RefCell::default();
                let frame = |more: &[Declaration]| {
                    let mut known = known.borrow_mut();
                    let make = || {
                        let all: Vec<&Declaration> = declarations.iter().copied().chain(more).collect();
                        style(&all, None)
                    };
                    known.entry(more.as_ptr()).or_insert_with(make).clone()
                };
                let sample = |effects: &Vec<Effect>| {
                    let overlay = Overlay::new(effects, &base, &declarations, &frame);
                    let mut style = base.clone();
                    overlay.apply(&mut style, |_| true);
                    overlay.announce(&mut style);
                    settle(&mut style, part);
                    if part.is_none() {
                        settle_corners(&mut style, &base.border_radius);
                    }
                    style
                };
                samples.styles.borrow_mut().extend(samples.effects.iter().map(sample));
            }
            if effects.is_empty() {
                let options = options(&base, None);
                add(&mut base, options);
                return (base, None);
            }
            let overlay = Overlay::new(effects, &base, &declarations, &|more| {
                let all: Vec<&Declaration> = declarations.iter().copied().chain(more).collect();
                style(&all, None)
            });
            let mut animated = style(&declarations, Some(&overlay));
            overlay.announce(&mut animated);
            animated.copies_parent |= overlay.copies_parent();
            if document.has_shadow_roots() {
                note_depths(&mut animated, matched);
            }
            let options = options(&base, Some(&overlay));
            add(&mut animated, options.clone());
            add(&mut base, options);
            (animated, Some(base))
        };
        let own_effects = effects.map_or(&[][..], |effects| &effects.own);
        let (mut style, mut base) = compute(&mut matched, None, around, root, own_effects, None);
        let is_base_select = is_select && style.appearance_name == "base-select";
        // Nobody looked for the rules before the first of them.
        let found: Option<Rc<Matches>>;
        let matches = if is_base_select && !matches.own.iter().any(|rule| is_base(&rule)) {
            self.is_base_used.set(true);
            found = document.facts(id).map(|facts| self.find((context, styles), id, element, facts).into());
            found.as_ref().unwrap_or(matches)
        } else {
            matches
        };
        if is_base_select {
            // The size that attributes give to a list is among the rules.
            let is_size = |property: Longhand| {
                matches!(
                    property,
                    Longhand::Height | Longhand::Padding(_) | Longhand::OverflowX | Longhand::OverflowY
                )
            };
            matched.retain(|(key, d)| *key != of_rows || !is_size(d.property));
            for rule in matches.own.iter().filter(is_base) {
                let is_for_lists = !self.rules[rule.0 as usize].selector.subject.attributes.is_empty();
                if is_list || !is_for_lists {
                    self.declarations(*rule, &mut matched);
                }
            }
            if let Some(samples) = context.samples {
                samples.styles.borrow_mut().clear();
            }
            (style, base) = compute(&mut matched, None, around, root, own_effects, None);
        }
        let usual = base.as_ref().unwrap_or(&style).border_radius.clone();
        for style in std::iter::once(&mut style).chain(&mut base) {
            settle(style, None);
            settle_corners(style, &usual);
        }
        if style.gauge == Gauge::Plain {
            let lookup = Lookup { context, styles, node: id, own: Some(&style) };
            let part = |part| self.part(matches, lookup, &style, root, PseudoElement::Gauge(part));
            let rail = part(GaugePart::Rail);
            let values = if element.is_html("progress") {
                [part(GaugePart::Value), None, None]
            } else {
                [part(GaugePart::Best), part(GaugePart::Middling), part(GaugePart::Worst)]
            };
            if rail.is_some() || values.iter().any(Option::is_some) {
                let look = Rc::new(GaugeLook { rail, values });
                for style in std::iter::once(&mut style).chain(&mut base) {
                    style.gauge_look = Some(look.clone());
                }
            }
        }

        let cue_defaults = std::cell::OnceCell::new();
        let marker_defaults = std::cell::OnceCell::new();
        let slider_defaults = std::cell::OnceCell::new();
        let mut rules: Vec<super::cue::Rule> = Vec::new();
        type CueRules<'a> = (&'a CueSelector, Vec<(Key, &'a Declaration)>);
        let mut classes: Vec<CueRules<'_>> = Vec::new();
        let mut parts: [Vec<(Key, &Declaration)>; PARTS.len()] = Default::default();
        // Those for `::picker()` if it opts in as well.
        let mut picker: Vec<(Key, &Declaration)> = Vec::new();
        // Those of the pseudo-elements of `::details-content` or `::picker()`.
        let mut nested: Vec<(PseudoElement, Vec<(Key, &Declaration)>)> = Vec::new();
        for rule in &matches.parts {
            let IndexedRule { selector: Selector { subject, .. }, containers, .. } =
                &self.rules[rule.0 as usize];
            if is_base(&rule) {
                if subject.pseudo_element == Some(PseudoElement::Picker) {
                    if is_base_select {
                        self.declarations(*rule, &mut picker);
                    }
                    continue;
                }
                if !is_in_base && !is_base_select {
                    continue;
                }
            }
            let column = subject.pseudo_element == Some(PseudoElement::ColumnMarker);
            if !column && subject.current_marker && !styles.is_current_marker(id) {
                continue;
            }
            if !containers.is_empty() {
                asks.set(true);
                if !(Lookup { context, styles, node: id, own: Some(&style) }).matches(containers) {
                    continue;
                }
            }
            if let Some(name) = &subject.cue_selector {
                // Bound the number of additional cascades per video, including
                // selectors that do not occur in the current timeline sample.
                let index = classes.iter().position(|(known, _)| *known == name);
                let index = match index {
                    Some(i) => i,
                    None if classes.len() < 32 => {
                        classes.push((name, Vec::new()));
                        classes.len() - 1
                    }
                    None => continue,
                };
                self.declarations(*rule, &mut classes[index].1);
                continue;
            }
            if let Some(inner) = subject.nested {
                let index = nested.iter().position(|(known, _)| *known == inner).unwrap_or_else(|| {
                    nested.push((inner, Vec::new()));
                    nested.len() - 1
                });
                self.declarations(*rule, &mut nested[index].1);
                continue;
            }
            // Cascade the selected variant with all ordinary declarations too.
            if column && let Some(index) = PARTS.iter().position(|p| *p == PseudoElement::CurrentColumnMarker)
            {
                self.declarations(*rule, &mut parts[index]);
            }
            if (!column || !subject.current_marker)
                && let Some(part) = PARTS.iter().position(|part| subject.pseudo_element == Some(*part))
            {
                self.declarations(*rule, &mut parts[part]);
            }
        }
        // Without content there is no box, whatever else is set. Many pages have
        // rules for these that match every element.
        if context.instead.is_none() {
            for (part, matched) in PARTS.iter().zip(&mut parts) {
                if matches!(part, PseudoElement::Before | PseudoElement::After)
                    && !matched.iter().any(|(_, d)| d.property == Longhand::Content)
                {
                    matched.clear();
                }
            }
        }
        if parts.iter().any(|part| !part.is_empty()) {
            work::extra();
            let root = Some(root.unwrap_or(&style));
            let mut bases: [Option<Rc<ComputedStyle>>; PARTS.len()] = Default::default();
            let mut cue_sized = false;
            let mut cue_family = false;
            let mut cue_line_height = false;
            let styles = PARTS.iter().zip(&mut parts).zip(&mut bases).map(|((part, matched), base)| {
                if *part == PseudoElement::Cue {
                    matched.retain(|(_, d)| {
                        matches!(
                            d.property,
                            Longhand::FontSize
                                | Longhand::WhiteSpaceCollapse
                                | Longhand::TextWrapMode
                                | Longhand::FontFamily
                                | Longhand::LineHeight
                                | Longhand::Opacity
                                | Longhand::Visibility
                                | Longhand::TextShadow
                                | Longhand::FontWeight
                                | Longhand::FontStyle
                                | Longhand::Color
                                | Longhand::BackgroundColor
                                | Longhand::DecorationLine
                                | Longhand::DecorationStyle
                                | Longhand::DecorationColor
                                | Longhand::DecorationThickness
                                | Longhand::Custom
                        )
                    });
                    cue_sized = matched.iter().any(|(_, d)| d.property == Longhand::FontSize);
                    cue_family = matched.iter().any(|(_, d)| d.property == Longhand::FontFamily);
                    cue_line_height = matched.iter().any(|(_, d)| d.property == Longhand::LineHeight);
                    // Preserve the document winners' priority for later
                    // comparison with each track. Their values are already
                    // on the computed cue, so they need no paint override.
                    for property in super::cue::PROPERTIES {
                        let keys = matched.iter().filter(|(_, d)| d.property == property).map(|m| m.0);
                        if let Some(key) = keys.max() {
                            rules.push((key, None, property, CueStyle::default(), None, None));
                        }
                    }
                    if !matched.is_empty() {
                        // Cascade the defaults so transparent and currentColor
                        // remain distinct from an absent declaration.
                        let ua = key(Origin::UserAgent, false, 0, false, 0, Specificity::default(), 0);
                        let defaults = cue_defaults.get_or_init(|| CUE_DEFAULTS);
                        matched.extend(defaults.iter().map(|d| (ua, d)));
                    }
                }
                if is_limited(*part) {
                    // What the browser says itself is always right.
                    matched.retain(|(key, d)| matches!(key.0, 0 | 3) || applies(*part, d.property));
                }
                if matched.is_empty() {
                    return None;
                }
                if matches!(part, PseudoElement::SliderTrack | PseudoElement::SliderThumb) {
                    let ua = key(Origin::UserAgent, false, 0, false, 0, Specificity::default(), 0);
                    let defaults = slider_defaults.get_or_init(|| SLIDER_DEFAULTS);
                    let count = if *part == PseudoElement::SliderThumb { 3 } else { 2 };
                    matched.extend(defaults.iter().take(count).map(|d| (ua, d)));
                }
                // Those of list items are among the rules, as most markers are.
                if *part == PseudoElement::Marker && !element.is_html("li") {
                    let ua = key(Origin::UserAgent, false, 0, false, 0, Specificity::default(), 0);
                    let defaults = marker_defaults.get_or_init(default_marker);
                    matched.extend(defaults.iter().map(|d| (ua, d)));
                }
                let effects = effects.map_or(&[][..], |effects| effects.of(*part));
                let on_line;
                let effects = if is_limited(*part) && !effects.is_empty() {
                    on_line = effects_that_apply(effects, *part);
                    &on_line[..]
                } else {
                    effects
                };
                let mut marker_parent;
                let parent = if matches!(
                    part,
                    PseudoElement::ScrollMarker
                        | PseudoElement::ColumnMarker
                        | PseudoElement::CurrentColumnMarker
                ) {
                    // The group may change independently of the originating
                    // element. Resolve inherited interactivity when collected.
                    marker_parent = style.clone();
                    marker_parent.interactivity_inert = None;
                    &marker_parent
                } else {
                    &style
                };
                let (mut computed, mut own) =
                    compute(matched, Some(&style), parent, root, effects, Some(*part));
                if *part == PseudoElement::Picker
                    && is_base_select
                    && computed.appearance_name == "base-select"
                {
                    is_base_picker.set(true);
                    matched.append(&mut picker);
                    if let Some(samples) = context.samples {
                        samples.styles.borrow_mut().clear();
                    }
                    (computed, own) = compute(matched, Some(&style), parent, root, effects, Some(*part));
                }
                for result in std::iter::once(&mut computed).chain(&mut own) {
                    settle(result, Some(*part));
                    if *part == PseudoElement::Marker
                        && style.display == Display::ListItem
                        && !style.list_inside
                    {
                        result.display = Display::Block;
                    }
                    // The video's own text shadow is outside the cue tree.
                    if *part == PseudoElement::Cue && !rules.iter().any(|r| r.2 == Longhand::TextShadow) {
                        result.text_shadows = None;
                    }
                }
                if matches!(part, PseudoElement::DetailsContent | PseudoElement::Picker) && !nested.is_empty()
                {
                    let mut inner = Parts::default();
                    for (name, rules) in &mut nested {
                        let has_content = rules.iter().any(|(_, d)| d.property == Longhand::Content);
                        let place = match name {
                            PseudoElement::Before if has_content => &mut inner.before,
                            PseudoElement::After if has_content => &mut inner.after,
                            PseudoElement::Marker => &mut inner.marker,
                            PseudoElement::FirstLetter => &mut inner.first_letter,
                            _ => continue,
                        };
                        // Nothing else has this name, so no effects are for it.
                        let name = Some(PseudoElement::Other);
                        let (mut own, _) = compute(rules, Some(&style), &computed, root, &[], name);
                        settle(&mut own, name);
                        *place = Some(Rc::new(own));
                    }
                    let inner = (inner != Parts::default()).then(|| Rc::new(inner));
                    if let Some(own) = &mut own {
                        own.parts.clone_from(&inner);
                    }
                    computed.parts = inner;
                }
                if *part == PseudoElement::Cue {
                    // Keep the document winners in the merged rule set for
                    // responsive layout and inherited cue visibility.
                    for (_, _, property, value, _, _) in &mut rules {
                        match property {
                            Longhand::Visibility => value.visible = Some(computed.visible),
                            Longhand::WhiteSpaceCollapse => value.spaces = Some(computed.white_space.spaces),
                            Longhand::TextWrapMode => value.wraps = Some(computed.white_space.wraps),
                            _ => {}
                        }
                    }
                }
                let computed = Rc::new(computed);
                *base = Some(own.map_or_else(|| computed.clone(), Rc::new));
                Some(computed)
            });
            let styles: Vec<_> = styles.collect();
            if effects.is_some() {
                base.get_or_insert_with(|| style.clone()).parts =
                    Parts::of(bases, cue_sized, cue_family, cue_line_height);
            }
            style.parts = <[_; PARTS.len()]>::try_from(styles)
                .ok()
                .and_then(|s| Parts::of(s, cue_sized, cue_family, cue_line_height));
        }
        let outer = around.first_lines();
        if (outer.is_some() || !parts[FIRST_LINE].is_empty()) && !is_in_svg {
            let normal = style.clone();
            let root = Some(root.unwrap_or(&normal));
            let other = Some(PseudoElement::Other);
            let own = normal.parts.as_ref().and_then(|parts| parts.first_line.clone());
            let is_in_flow = |style: &ComputedStyle| {
                !style.is_item && !style.position.leaves_flow() && style.float == Float::None
            };
            let is_block =
                |display| matches!(display, Display::Block | Display::FlowRoot | Display::ListItem);
            // The first of these is the element's own if that is given.
            let on_block = |block: &ComputedStyle, rules: &[LineRules], own: Option<&Rc<ComputedStyle>>| {
                let line = |last: usize| {
                    if let (0, Some(own)) = (last, own) {
                        return own.clone();
                    }
                    // The line of the outermost block is around all others.
                    let mut line = block.clone();
                    for index in (0..=last).rev() {
                        let mut matched: Vec<_> = rules[index].iter().map(|(key, d)| (*key, d)).collect();
                        let effects = effects.filter(|_| index == 0 && own.is_some());
                        let effects = effects.map_or(&[][..], |effects| effects.of(PseudoElement::FirstLine));
                        let effects = effects_that_apply(effects, PseudoElement::FirstLine);
                        let (mut next, _) =
                            compute(&mut matched, Some(&normal), &line, root, &effects, other);
                        settle(&mut next, Some(PseudoElement::FirstLine));
                        if index < last {
                            next.parts =
                                Some(Parts { first_line: Some(line.into()), ..Parts::default() }.into());
                        }
                        line = next;
                    }
                    Rc::new(line)
                };
                (0..rules.len()).map(line).collect::<Vec<_>>()
            };
            let lines = if matches!(style.display, Display::Inline | Display::Contents) {
                outer.map(|outer| {
                    let again = |line: &Rc<ComputedStyle>| {
                        let (mut own, _) =
                            compute(&mut matched, None, line, Some(&normal), own_effects, other);
                        settle(&mut own, None);
                        inherit_past_line(&mut own, &matched, &normal);
                        Rc::new(own)
                    };
                    FirstLines {
                        rules: outer.rules.clone(),
                        styles: outer.styles.iter().map(again).collect(),
                    }
                })
            } else {
                let holds_lines = is_block(style.display)
                    || matches!(style.display, Display::InlineBlock | Display::Cell | Display::Caption);
                let mut rules: Vec<LineRules> = Vec::new();
                if own.is_some() && holds_lines {
                    rules.push(kept_rules(&parts[FIRST_LINE]));
                }
                if is_block(style.display) && is_in_flow(&style) {
                    rules.extend(outer.iter().flat_map(|outer| outer.rules.iter().cloned()));
                }
                rules.truncate(MAX_FIRST_LINES);
                let styles = on_block(&normal, &rules, own.as_ref());
                (!rules.is_empty()).then_some(FirstLines { rules, styles })
            };
            if let Some(lines) = lines {
                // What is in pseudo-elements can be on the line as well.
                for (index, part) in PARTS.iter().enumerate() {
                    let Some(usual) = normal.parts.as_ref().and_then(|parts| parts.get(*part)) else {
                        continue;
                    };
                    let is_text = matches!(part, PseudoElement::Marker | PseudoElement::FirstLetter);
                    let is_content = matches!(part, PseudoElement::Before | PseudoElement::After);
                    let inside = if is_text || is_content && usual.display == Display::Inline {
                        let effects = effects.map_or(&[][..], |effects| effects.of(*part));
                        let again = |line: &Rc<ComputedStyle>| {
                            let matched = &mut parts[index];
                            let (mut own, _) = compute(matched, Some(&normal), line, root, effects, other);
                            settle(&mut own, Some(*part));
                            inherit_past_line(&mut own, matched, usual);
                            Rc::new(own)
                        };
                        lines.styles.iter().map(again).collect()
                    } else if is_content && is_block(usual.display) && is_in_flow(usual) {
                        on_block(usual, &lines.rules, None)
                    } else {
                        continue;
                    };
                    let inside = FirstLines { rules: lines.rules.clone(), styles: inside };
                    let inside = Parts { lines: Some(inside.into()), ..Parts::default() };
                    let mut usual = ComputedStyle::clone(usual);
                    usual.parts = Some(inside.into());
                    let parts = Rc::make_mut(style.parts.get_or_insert_default());
                    let place = match part {
                        PseudoElement::Before => &mut parts.before,
                        PseudoElement::After => &mut parts.after,
                        PseudoElement::Marker => &mut parts.marker,
                        _ => &mut parts.first_letter,
                    };
                    *place = Some(usual.into());
                }
                Rc::make_mut(style.parts.get_or_insert_default()).lines = Some(lines.into());
            }
        }
        let has_layers = !self.cue_layers.is_empty() && element.is_html("video");
        if !classes.is_empty() || !rules.is_empty() || has_layers {
            let parent = style.parts.as_ref().and_then(|p| p.cue.as_deref()).unwrap_or(&style);
            for (name, mut matched) in classes {
                matched.retain(|(_, d)| {
                    matches!(
                        d.property,
                        Longhand::Color
                            | Longhand::Visibility
                            | Longhand::BackgroundColor
                            | Longhand::FontWeight
                            | Longhand::FontStyle
                            | Longhand::DecorationLine
                            | Longhand::Custom
                    )
                });
                if matched.is_empty() {
                    continue;
                }
                let part = Some(PseudoElement::Cue);
                let (computed, _) = compute(&mut matched, Some(&style), parent, root, &[], part);
                // Class, voice and language rules compete in the same cascade.
                for property in super::cue::PROPERTIES {
                    let Some((key, _)) = matched.iter().rev().find(|(_, d)| d.property == property) else {
                        continue;
                    };
                    let mut value = CueStyle::default();
                    match property {
                        Longhand::Visibility => value.visible = Some(computed.visible),
                        Longhand::Color => value.color = Some(computed.color),
                        Longhand::BackgroundColor => value.background = Some(computed.background_color),
                        Longhand::FontWeight => value.weight = Some(computed.font_weight as u16),
                        Longhand::FontStyle => value.slant = Some(computed.font_style),
                        _ => value.underline = Some(computed.own_decoration().is_some_and(|d| d.lines.under)),
                    }
                    rules.push((*key, Some(name.clone()), property, value, None, None));
                }
            }
            rules.sort_by_key(|rule| rule.0);
            if !rules.is_empty() || has_layers {
                let layers = if has_layers {
                    super::cue::Layers::Page(self.cue_layers.clone())
                } else {
                    Default::default()
                };
                let classes = CueClasses((!rules.is_empty()).then(|| rules.into()), layers);
                for target in std::iter::once(&mut style).chain(&mut base) {
                    Rc::make_mut(target.parts.get_or_insert_default()).cue_classes = classes.clone();
                }
            }
        }
        for style in std::iter::once(&mut style).chain(&mut base) {
            if let Some(parts) = &mut style.parts
                && let Some(columns) = styles.marker_columns.get(&id)
            {
                Rc::make_mut(parts).marker_columns = *columns;
            }
            style.asks_attributes = asks_attributes.get();
            style.counts_siblings = counts_siblings.get();
            style.copies_parent |= asks_parent.get();
        }
        let style = Rc::new(style);
        let is_own = asks.get() || asks_attributes.get() || counts_siblings.get() || asks_chance.get();
        if let Some(source) = source.filter(|_| !is_own) {
            shared.add(source, (parent.clone(), style.clone()));
        }
        (style, base.map(Rc::new))
    }

    /// What the page says about the scroll bars of an element with
    /// `::-webkit-scrollbar`. What the standard has for that comes first:
    /// <https://drafts.csswg.org/css-scrollbars-1/>
    pub(super) fn bar_look(
        &self,
        matches: &Matches,
        lookup: Lookup,
        style: &ComputedStyle,
        root: Option<&ComputedStyle>,
    ) -> BarLook {
        if style.scroll.bar_width != BarWidth::Auto || style.scrollbar_color.is_some() {
            return BarLook::default();
        }
        let part = |part| self.part(matches, lookup, style, root, PseudoElement::Bar(part));
        let Some(whole) = part(BarPart::Whole) else { return BarLook::default() };
        let size = |size: &crate::Size| match size {
            crate::Size::Fixed(length) => Some(length.resolve_size(1.0)),
            _ => None,
        };
        // One that goes across is as thick as it is high.
        let thickness = [size(&whole.height), size(&whole.width)];
        BarLook {
            is_hidden: thickness.map(|size| whole.display == Display::None || size == Some(0.0)),
            thickness,
            thumb: part(BarPart::Thumb).map(Rc::new),
            hovered: part(BarPart::HoveredThumb).map(|own| own.background_color),
            track: part(BarPart::Track)
                .map(|own| own.background_color)
                .filter(|color| color.a > 0)
                .or(Some(whole.background_color).filter(|color| color.a > 0)),
        }
    }

    /// The style of something in an element that only the engine knows, if the
    /// page has any rules for it.
    fn part(
        &self,
        matches: &Matches,
        lookup: Lookup,
        style: &ComputedStyle,
        root: Option<&ComputedStyle>,
        part: PseudoElement,
    ) -> Option<ComputedStyle> {
        let mut matched = Vec::new();
        for rule in &matches.parts {
            let IndexedRule { selector, containers, .. } = &self.rules[rule.0 as usize];
            if selector.subject.pseudo_element == Some(part)
                && (containers.is_empty() || lookup.matches(containers))
            {
                self.declarations(*rule, &mut matched);
            }
        }
        if matched.is_empty() {
            return None;
        }
        let declarations = cascade(&mut matched);
        let Context { viewport, substitutions, units, .. } = *lookup.context;
        let calls = OwnCalls { engine: self, lookup, matched: &matched, asks: &Cell::new(false) };
        let facts = OwnFacts { calls: Some(&calls), ..OwnFacts::default() };
        let sizes = || lookup.units();
        let cascaded =
            Cascaded { declarations: &declarations, keys: &matched, containers: Some(&sizes), facts };
        let root = Some(root.unwrap_or(style));
        Some(ComputedStyle::compute(cascaded, style, root, viewport, substitutions, units, None))
    }

    /// The background, ink and lines of a layer of highlights, keeping absent
    /// declarations separate for highlight inheritance. The flags are whether
    /// the first two are `currentColor`.
    pub(super) fn highlight(
        &self,
        matches: &Matches,
        lookup: Lookup,
        style: &ComputedStyle,
        root: Option<&ComputedStyle>,
        (layer, svg): (HighlightLayer, bool),
        seen: &mut Vec<Vec<Match>>,
    ) -> ([Option<Color>; 2], [bool; 2], HighlightDecoration) {
        let nothing = ([None; 2], [false; 2], HighlightDecoration::default());
        let Context { viewport, substitutions, units, .. } = *lookup.context;
        let (part, name) = match layer {
            HighlightLayer::Selection => (PseudoElement::Selection, None),
            HighlightLayer::TargetText => (PseudoElement::TargetText, None),
            HighlightLayer::Named(name) => (PseudoElement::Highlight, Some(name)),
        };
        let is_selection = layer == HighlightLayer::Selection;
        let is_about = |rule: &Match| {
            let IndexedRule { selector, containers, .. } = &self.rules[rule.0 as usize];
            selector.subject.pseudo_element == Some(part)
                && (selector.highlight.is_none() || selector.highlight.as_deref() == name)
                && (containers.is_empty() || lookup.matches(containers))
        };
        let rules: Vec<Match> = matches.parts.iter().copied().filter(is_about).collect();
        // What the same rules say was found further inside. Most pages that have
        // any have one for all elements.
        if rules.is_empty() || !svg && seen.contains(&rules) {
            return nothing;
        }
        work::extra();
        let mut matched = Vec::new();
        // What all highlights with a name have in common is below what is about one.
        let is_common = |rule: &&Match| self.rules[rule.0 as usize].selector.highlight.is_none();
        rules.iter().filter(is_common).for_each(|rule| self.declarations(*rule, &mut matched));
        let mut declarations = cascade(&mut matched);
        let common = matched.len();
        rules.iter().filter(|rule| !is_common(rule)).for_each(|rule| self.declarations(*rule, &mut matched));
        declarations.extend(cascade(&mut matched[common..]));
        seen.push(rules);
        let last = |property: Longhand| declarations.iter().rev().find(|d| d.property == property);
        let inherits = |d: &Declaration| matches!(d.value, Value::Inherit | Value::Unset);
        let is_set = |property: Longhand| {
            last(property).is_some_and(|d| !rollback::is_special(d) && (is_selection || !inherits(d)))
        };
        let fill = crate::svg::SvgProperty::Fill;
        let has_fill = svg && is_set(Longhand::Svg(fill));
        let is_current = last(Longhand::Color).is_some_and(|d| matches!(d.value, Value::CurrentColor));
        let has_ink = is_set(Longhand::Color) && !(svg && is_current);
        let follows = has_ink && (is_current || last(Longhand::Color).is_some_and(|d| inherits(d)));
        let has_background = is_set(Longhand::BackgroundColor);
        let [lines, style_set, color, thickness, offset, shadows] = [
            Longhand::DecorationLine,
            Longhand::DecorationStyle,
            Longhand::DecorationColor,
            Longhand::DecorationThickness,
            Longhand::UnderlineOffset,
            Longhand::TextShadow,
        ]
        .map(|property| !svg && last(property).is_some_and(|d| !rollback::is_special(d) && !inherits(d)));
        let decorated = lines || style_set || color || thickness;
        if !has_ink && !has_background && !has_fill && !decorated && !offset && !shadows {
            return nothing;
        }
        let root = Some(root.unwrap_or(style));
        let calls = OwnCalls { engine: self, lookup, matched: &matched, asks: &Cell::new(false) };
        let facts = OwnFacts { calls: Some(&calls), ..OwnFacts::default() };
        let sizes = || lookup.units();
        let cascaded =
            Cascaded { declarations: &declarations, keys: &matched, containers: Some(&sizes), facts };
        let own = ComputedStyle::compute(cascaded, style, root, viewport, substitutions, units, None);
        let ink = if has_fill {
            use crate::svg::{SvgColor, SvgValue};
            match own.svg.get(fill) {
                Some(SvgValue::Color(SvgColor::None)) => Some(Color::TRANSPARENT),
                Some(SvgValue::Color(SvgColor::Current)) if !has_ink => None,
                Some(SvgValue::Color(color)) => own.svg_paint(color),
                None => Some(Color::BLACK),
                _ => None,
            }
        } else {
            has_ink.then_some(own.color)
        };
        let mut line = HighlightDecoration::default();
        if decorated {
            let own = own.own_decoration().cloned().unwrap_or_default();
            line.lines = lines.then_some(own.lines);
            line.style = style_set.then_some(own.style);
            line.color = color.then_some(own.color);
            line.thickness = thickness.then_some(own.thickness);
        }
        line.offset = offset.then(|| own.text.underline_offset.clone());
        line.shadows = shadows.then(|| own.text_shadows.clone());
        let follows = [has_background && own.background_follows, follows];
        ([has_background.then_some(own.background_color), ink], follows, line)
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

fn has_functions(declaration: &Declaration) -> bool {
    matches!(&declaration.value, Value::Length(length) if length.has_anchor())
}

/// Whether the rules for lists that pages can style may be about an element. Few
/// are looked up for others.
pub(super) fn may_be_base(document: &Document, id: NodeId, element: &Element) -> bool {
    let is_in = |name: &str| {
        document.parent(id).and_then(|parent| document.element(parent)).is_some_and(|e| e.is_html(name))
    };
    element.namespace == Namespace::Html
        && match element.name.as_str() {
            "select" | "option" | "optgroup" => true,
            "button" => is_in("select"),
            "legend" => is_in("optgroup"),
            _ => false,
        }
}

/// Whether an SVG element is in a picture, rather than one itself.
fn is_part(document: &Document, id: NodeId, element: &Element) -> bool {
    let is_svg = |id| document.element(id).is_some_and(|e| e.namespace == Namespace::Svg);
    let holds = |id| is_svg(id) && document.element(id).is_some_and(|e| e.name != "foreignObject");
    let host = || document.host(document.root_of(id));
    element.name != "svg" || document.parent(id).is_some_and(holds) || host().is_some_and(is_svg)
}

/// How many shadow trees a tree is in, counting itself.
/// Notes from which trees the names of anchors in a style are.
fn note_depths(style: &mut ComputedStyle, matched: &[(Key, &Declaration)]) {
    let Some(anchor) = &mut style.anchor else { return };
    let depth = |is_it: &dyn Fn(&Declaration) -> bool| {
        let winner = matched.iter().rev().find(|(_, declaration)| is_it(declaration));
        // The order of trees is the other way around without importance.
        winner.map_or(0, |((origin, tree, ..), _)| if *origin == 1 { u32::MAX - tree } else { *tree })
    };
    let of = |part| depth(&|declaration| declaration.property == Longhand::Anchor(part));
    let depths = Depths {
        names: of(AnchorPart::Name),
        scope: of(AnchorPart::Scope),
        anchor: of(AnchorPart::Default),
        functions: depth(&has_functions),
        tries: of(AnchorPart::Tries),
    };
    if depths != anchor.depths {
        Rc::make_mut(anchor).depths = depths;
    }
}

/// The shadow root, or the document, that is this deep in others and has rules
/// for an element.
pub fn tree_at(document: &Document, node: NodeId, wanted: u32) -> NodeId {
    let own = document.shadow_root(node).filter(|root| depth(document, *root) == wanted);
    // Rules for what is in a slot come from the tree of that.
    let slots = std::iter::successors(document.slot_of(node), |slot| document.slot_of(*slot));
    let mut trees = slots.map(|slot| document.root_of(slot));
    if let Some(found) = own.or_else(|| trees.find(|root| depth(document, *root) == wanted)) {
        return found;
    }
    let mut root = document.root_of(node);
    while depth(document, root) > wanted
        && let Some(host) = document.host(root)
    {
        root = document.root_of(host);
    }
    root
}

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

pub const PARTS: [PseudoElement; 19] = [
    PseudoElement::Before,
    PseudoElement::After,
    PseudoElement::Marker,
    PseudoElement::FirstLetter,
    PseudoElement::FirstLine,
    PseudoElement::Placeholder,
    PseudoElement::Backdrop,
    PseudoElement::DetailsContent,
    PseudoElement::Picker,
    PseudoElement::PickerIcon,
    PseudoElement::Checkmark,
    PseudoElement::ScrollMarker,
    PseudoElement::ScrollMarkerGroup,
    PseudoElement::ColumnMarker,
    PseudoElement::CurrentColumnMarker,
    PseudoElement::Cue,
    PseudoElement::FileButton,
    PseudoElement::SliderTrack,
    PseudoElement::SliderThumb,
];

/// Where that is in [`PARTS`].
const FIRST_LINE: usize = 4;

/// The most first lines that one line is taken for at once, from the inside out.
const MAX_FIRST_LINES: usize = 4;

/// Whether a property applies to `::first-line`:
/// <https://drafts.csswg.org/css-pseudo-4/#first-line-styling>
fn is_for_first_line(property: Longhand) -> bool {
    use crate::values::motion::MotionPart;
    match property {
        Longhand::Motion(part) => !matches!(
            part,
            MotionPart::TransitionProperty
                | MotionPart::TransitionDuration
                | MotionPart::TransitionEasing
                | MotionPart::TransitionDelay
                | MotionPart::TransitionBehavior
        ),
        Longhand::Color
        | Longhand::BackgroundColor
        | Longhand::Background(_)
        | Longhand::FontSize
        | Longhand::FontWeight
        | Longhand::FontStyle
        | Longhand::FontFamily
        | Longhand::FontStretch
        | Longhand::FontFeatures(_)
        | Longhand::FontVariations
        | Longhand::FontPalette
        | Longhand::FontLanguage
        | Longhand::FontSynthesis(_)
        | Longhand::FontOpticalSizing
        | Longhand::FontSmoothing
        | Longhand::LineHeight
        | Longhand::DecorationLine
        | Longhand::DecorationStyle
        | Longhand::DecorationColor
        | Longhand::DecorationThickness
        | Longhand::UnderlineOffset
        | Longhand::UnderlinePosition
        | Longhand::SkipInk
        | Longhand::EmphasisStyle
        | Longhand::EmphasisColor
        | Longhand::EmphasisPosition
        | Longhand::BaselineSource
        | Longhand::AlignmentBaseline
        | Longhand::BaselineShift
        | Longhand::LetterSpacing
        | Longhand::WordSpacing
        | Longhand::TextTransform
        | Longhand::TextJustify
        | Longhand::TextShadow
        | Longhand::Opacity
        | Longhand::Custom => true,
        _ => false,
    }
}

/// Whether it is an `<input>` of this type.
fn is_field(element: &Element, kind: &str) -> bool {
    element.is_html("input") && element.input_type() == kind
}

/// Whether only some properties apply to a pseudo-element.
fn is_limited(part: PseudoElement) -> bool {
    use PseudoElement::{FirstLetter, FirstLine, Marker, Placeholder};
    matches!(part, FirstLine | FirstLetter | Marker | Placeholder)
}

/// Whether a property applies to one of these:
/// <https://drafts.csswg.org/css-pseudo-4/#first-letter-styling>,
/// <https://drafts.csswg.org/css-lists-3/#marker-properties>
fn applies(part: PseudoElement, property: Longhand) -> bool {
    match part {
        PseudoElement::FirstLine => is_for_first_line(property),
        PseudoElement::FirstLetter => {
            is_for_first_line(property)
                || matches!(
                    property,
                    Longhand::FontSizeAdjust
                        | Longhand::Margin(_)
                        | Longhand::Padding(_)
                        | Longhand::BorderWidth(_)
                        | Longhand::BorderStyle(_)
                        | Longhand::BorderColor(_)
                        | Longhand::BorderRadius(_)
                        | Longhand::CornerShape(_)
                        | Longhand::BorderImage(_)
                        | Longhand::BoxShadow
                        | Longhand::DecorationBreak
                        | Longhand::Float
                        | Longhand::InitialLetter
                        | Longhand::TextBoxTrim
                        | Longhand::TextBoxEdge
                        | Longhand::Svg(_)
                        | Longhand::Named(_)
                        | Longhand::All
                )
        }
        // <https://drafts.csswg.org/css-pseudo-4/#placeholder-pseudo>
        PseudoElement::Placeholder => {
            !matches!(property, Longhand::WritingMode | Longhand::Direction | Longhand::TextOrientation)
        }
        PseudoElement::Marker => match property {
            Longhand::ListStyle
            | Longhand::ListInside
            | Longhand::ListImage
            | Longhand::TextIndent
            | Longhand::TextAlign
            | Longhand::TextAlignLast => false,
            Longhand::Content
            | Longhand::UnicodeBidi
            // It belongs to the pictures in `content`.
            | Longhand::LinkParameters
            | Longhand::Motion(_)
            | Longhand::Custom
            | Longhand::Named(_)
            | Longhand::All => true,
            property => property.is_inherited(),
        },
        _ => true,
    }
}

/// What the markers of elements other than `<li>` look like:
/// <https://drafts.csswg.org/css-lists-3/#ua-stylesheet>
fn default_marker() -> Vec<Declaration> {
    const DEFAULTS: [(&str, &str); 5] = [
        ("unicode-bidi", "isolate"),
        ("font-variant-numeric", "tabular-nums"),
        ("white-space", "pre"),
        ("text-transform", "none"),
        ("text-indent", "0"),
    ];
    DEFAULTS.iter().flat_map(|(name, value)| crate::cssom::declarations_for(name, value)).collect()
}

/// The same for what animations change.
fn effects_that_apply(effects: &[Effect], part: PseudoElement) -> Vec<Effect> {
    let mut effects = effects.to_vec();
    effects.retain_mut(|effect| match effect {
        Effect::Keyframes { frames, .. } => {
            let own = frames.iter().map(|frame| {
                let kept = frame.declarations.iter().filter(|d| applies(part, d.property));
                Keyframe { declarations: kept.cloned().collect(), ..frame.clone() }
            });
            *frames = own.collect();
            true
        }
        Effect::Transition { property, .. } => applies(part, *property),
    });
    effects
}

/// Only what is usually inherited comes from `::first-line`. The rest is inherited
/// from the element around, where that is asked for: <https://drafts.csswg.org/css-pseudo-4/#first-line-inheritance>
fn inherit_past_line(line: &mut ComputedStyle, matched: &[(Key, &Declaration)], style: &ComputedStyle) {
    for (at, (_, declaration)) in matched.iter().enumerate() {
        let property = declaration.property;
        if matches!(declaration.value, Value::Inherit)
            && !(property.is_inherited() && is_for_first_line(property))
            && !matches!(property, Longhand::Display | Longhand::Position | Longhand::Float)
            && !matched[at + 1..].iter().any(|(_, later)| later.property == property)
        {
            line.copy(property, style);
        }
    }
}

/// What the parts of a slider look like if the page has rules for them. The last
/// one is only for the thumb.
const SLIDER_DEFAULTS: [Declaration; 3] = [
    Declaration {
        property: Longhand::Display,
        value: Value::Display(Display::Block),
        important: false,
        logical: false,
    },
    Declaration {
        property: Longhand::BoxSizing,
        value: Value::BorderBox(true),
        important: false,
        logical: false,
    },
    Declaration {
        property: Longhand::Appearance,
        value: Value::Appearance("auto"),
        important: false,
        logical: false,
    },
];

const CUE_DEFAULTS: [Declaration; 6] = [
    Declaration {
        property: Longhand::WhiteSpaceCollapse,
        value: Value::WhiteSpace(crate::WhiteSpace {
            spaces: crate::text::Spaces::PreserveBreaks,
            wraps: true,
        }),
        important: false,
        logical: false,
    },
    Declaration {
        property: Longhand::TextWrapMode,
        value: Value::Flag(true),
        important: false,
        logical: false,
    },
    Declaration {
        property: Longhand::FontWeight,
        value: Value::FontWeight(400.0),
        important: false,
        logical: false,
    },
    Declaration {
        property: Longhand::FontStyle,
        value: Value::FontStyle(crate::FontStyle::Normal),
        important: false,
        logical: false,
    },
    Declaration {
        property: Longhand::Color,
        value: Value::Color(Color::WHITE),
        important: false,
        logical: false,
    },
    Declaration {
        property: Longhand::BackgroundColor,
        value: Value::Color(Color { r: 0, g: 0, b: 0, a: 204 }),
        important: false,
        logical: false,
    },
];

impl Parts {
    /// In the order of [`PARTS`].
    fn of(
        styles: [Option<Rc<ComputedStyle>>; PARTS.len()],
        cue_sized: bool,
        cue_family: bool,
        cue_line_height: bool,
    ) -> Option<Rc<Self>> {
        let [
            before,
            after,
            marker,
            first_letter,
            first_line,
            placeholder,
            backdrop,
            details_content,
            picker,
            picker_icon,
            checkmark,
            scroll_marker,
            scroll_marker_group,
            column_marker,
            current_column_marker,
            cue,
            file_button,
            slider_track,
            slider_thumb,
        ] = styles;
        let parts = Self {
            before,
            after,
            marker,
            first_letter,
            first_line,
            lines: None,
            placeholder,
            backdrop,
            details_content,
            picker,
            picker_icon,
            checkmark,
            file_button,
            slider_track,
            slider_thumb,
            scroll_marker,
            scroll_marker_group,
            column_marker,
            current_column_marker,
            marker_columns: (0, None),
            cue,
            cue_sized,
            cue_family,
            cue_line_height,
            cue_classes: CueClasses::default(),
        };
        (parts != Self::default()).then(|| parts.into())
    }

    /// The style of a pseudo-element that has one of its own.
    pub fn get(&self, part: PseudoElement) -> Option<&Rc<ComputedStyle>> {
        match part {
            PseudoElement::Before => self.before.as_ref(),
            PseudoElement::After => self.after.as_ref(),
            PseudoElement::Marker => self.marker.as_ref(),
            PseudoElement::FirstLetter => self.first_letter.as_ref(),
            PseudoElement::FirstLine => self.first_line.as_ref(),
            PseudoElement::Placeholder => self.placeholder.as_ref(),
            PseudoElement::Backdrop => self.backdrop.as_ref(),
            PseudoElement::DetailsContent => self.details_content.as_ref(),
            PseudoElement::Picker => self.picker.as_ref(),
            PseudoElement::PickerIcon => self.picker_icon.as_ref(),
            PseudoElement::Checkmark => self.checkmark.as_ref(),
            PseudoElement::FileButton => self.file_button.as_ref(),
            PseudoElement::SliderTrack => self.slider_track.as_ref(),
            PseudoElement::SliderThumb => self.slider_thumb.as_ref(),
            PseudoElement::ScrollMarker => self.scroll_marker.as_ref(),
            PseudoElement::ScrollMarkerGroup => self.scroll_marker_group.as_ref(),
            PseudoElement::ColumnMarker => self.column_marker.as_ref(),
            PseudoElement::CurrentColumnMarker => self.current_column_marker.as_ref(),
            PseudoElement::Cue => self.cue.as_ref(),
            _ => None,
        }
    }
}

/// Declarations to keep in a style. Their layers and places only count among
/// them, as the numbers in the engine change with each style sheet that comes or
/// goes. That is no change to those who have the same rules in the same order.
fn kept_rules(matched: &[(Key, &Declaration)]) -> LineRules {
    // Whether it is important does not matter for where a declaration is from.
    let places = |(origin, tree, _, layer, _, _, order): &Key| {
        let (tree, layer) = if *origin >= 2 { (*tree, u32::MAX - layer) } else { (u32::MAX - tree, *layer) };
        let from = (matches!(origin, 0 | 3), tree);
        ((from, layer), (from, *order))
    };
    let (mut layers, mut orders): (Vec<_>, Vec<_>) = matched.iter().map(|(key, _)| places(key)).unzip();
    layers.sort_unstable();
    layers.dedup();
    orders.sort_unstable();
    orders.dedup();
    let keep = |(key, declaration): &(Key, &Declaration)| {
        let (layer, order) = places(key);
        let mut key = *key;
        if layer.1 != UNLAYERED {
            // From one on, as nothing is in the layer of attributes.
            let rank = 1 + layers.iter().filter(|other| other.0 == layer.0 && **other < layer).count() as u32;
            key.3 = if key.0 >= 2 { u32::MAX - rank } else { rank };
        }
        key.6 = 1 + orders.iter().filter(|other| other.0 == order.0 && **other < order).count();
        (key, (*declaration).clone())
    };
    matched.iter().map(keep).collect()
}

/// Puts declarations in order, the strongest last.
fn cascade<'a>(matched: &mut [(Key, &'a Declaration)]) -> Vec<&'a Declaration> {
    // The sort is stable, so declarations keep their order within a rule.
    matched.sort_by_key(|(key, _)| *key);
    matched.iter().map(|(_, declaration)| *declaration).collect()
}

/// Orders layers: by when they were first named, with inner ones before what
/// is directly in the layer around them.
pub(super) fn rank(layers: &[LayerName]) -> Vec<u32> {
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
