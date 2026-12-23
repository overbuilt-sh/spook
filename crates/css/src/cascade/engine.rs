use super::custom::Substitutions;
use super::hints::hints;
use super::{ComputedStyle, FontUnits};

use crate::selectors::{Selector, Specificity, matches};
use crate::syntax::{MediaQueryList, Stylesheet, parse_declarations, parse_stylesheet};
use crate::values::{Declaration, Value};
use spook_dom::{Document, NodeId};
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
    document: &'a Document,
    viewport: Viewport,
    /// Whether each rule's media queries match.
    active: Vec<bool>,
    substitutions: Substitutions,
    units: FontUnits<'a>,
}

struct IndexedRule {
    selector: Selector,
    declarations: Rc<[Declaration]>,
    media: Vec<Rc<MediaQueryList>>,
    origin: Origin,
    order: usize,
}

/// Matches rules against a document. Rules are bucketed by the most selective
/// part of their subject, so each element only tests rules that could apply.
pub struct StyleEngine {
    rules: Vec<IndexedRule>,
    by_id: HashMap<String, Vec<usize>>,
    by_class: HashMap<String, Vec<usize>>,
    by_tag: HashMap<String, Vec<usize>>,
    universal: Vec<usize>,
}

impl StyleEngine {
    pub fn new<'a>(author: impl IntoIterator<Item = &'a Stylesheet>) -> Self {
        let mut engine = Self {
            rules: Vec::new(),
            by_id: HashMap::new(),
            by_class: HashMap::new(),
            by_tag: HashMap::new(),
            universal: Vec::new(),
        };
        engine.add(&parse_stylesheet(include_str!("user_agent.css")), Origin::UserAgent);
        for sheet in author {
            engine.add(sheet, Origin::Author);
        }
        engine
    }

    fn add(&mut self, sheet: &Stylesheet, origin: Origin) {
        for rule in &sheet.rules {
            for selector in &rule.selectors.0 {
                let index = self.rules.len();
                let subject = &selector.subject;
                let bucket = if let Some(id) = subject.ids.first() {
                    self.by_id.entry(id.clone()).or_default()
                } else if let Some(class) = subject.classes.first() {
                    self.by_class.entry(class.clone()).or_default()
                } else if let Some(tag) = &subject.tag {
                    self.by_tag.entry(tag.clone()).or_default()
                } else {
                    &mut self.universal
                };
                bucket.push(index);
                self.rules.push(IndexedRule {
                    selector: selector.clone(),
                    declarations: rule.declarations.clone(),
                    media: rule.media.clone(),
                    origin,
                    order: index,
                });
            }
        }
    }

    /// Computes the style of every element in `document`.
    pub fn style(&self, document: &Document, viewport: Viewport, units: FontUnits) -> StyleMap {
        let active: Vec<bool> =
            self.rules.iter().map(|r| r.media.iter().all(|m| m.matches(viewport))).collect();
        let context = Context { document, viewport, active, substitutions: Substitutions::default(), units };
        let mut styles = StyleMap::new();
        let initial = Rc::new(ComputedStyle::default());
        let mut root_font_size = None;
        // Tree order guarantees that a parent is styled before its children.
        for id in document.descendants(document.root()) {
            if document.element(id).is_none() {
                continue;
            }
            let parent = document.parent(id).and_then(|p| styles.get(&p)).unwrap_or(&initial);
            let style = self.style_element(&context, id, parent, root_font_size);
            root_font_size.get_or_insert(style.font_size);
            styles.insert(id, Rc::new(style));
        }
        styles
    }

    fn style_element(
        &self,
        context: &Context,
        id: NodeId,
        parent: &ComputedStyle,
        root_font_size: Option<f32>,
    ) -> ComputedStyle {
        let Context { document, viewport, ref active, ref substitutions, units } = *context;
        let Some(element) = document.element(id) else { return ComputedStyle::inheriting(parent) };
        let by_id = element.attr("id").and_then(|i| self.by_id.get(i));
        let by_class = element.classes().filter_map(|c| self.by_class.get(c));
        let candidates = by_id
            .into_iter()
            .chain(by_class)
            .chain(self.by_tag.get(&element.name))
            .chain(std::iter::once(&self.universal))
            .flatten();

        let hints = hints(element);
        let inline = element.attr("style").map(parse_declarations).unwrap_or_default();
        // Importance reverses the order of origins.
        let layer = |origin, important| match (origin, important) {
            (Origin::UserAgent, false) => 0,
            (Origin::Author, false) => 1,
            (Origin::Author, true) => 2,
            (Origin::UserAgent, true) => 3,
        };
        type Key = (u8, bool, Specificity, usize);
        // Attributes give way to any style sheet of the page.
        let weakest = (layer(Origin::Author, false), false, Specificity::default(), 0);
        let mut matched: Vec<(Key, &Declaration)> = hints.iter().map(|d| (weakest, d)).collect();
        for &index in candidates {
            let rule = &self.rules[index];
            if active[index] && matches(&rule.selector, document, id) {
                matched.extend(rule.declarations.iter().map(|d| {
                    let key = (layer(rule.origin, d.important), false, rule.selector.specificity, rule.order);
                    (key, d)
                }));
            }
        }
        matched.extend(
            inline.iter().map(|d| ((layer(Origin::Author, d.important), true, Specificity::default(), 0), d)),
        );
        // The sort is stable, so declarations keep their order within a rule.
        matched.sort_by_key(|(key, _)| *key);
        let ordered = matched.iter().enumerate().map(|(index, ((origin, ..), declaration))| {
            if declaration.value != Value::Revert || *origin == 0 {
                return *declaration;
            }
            // Go back to what the user agent's style sheet says, if anything.
            let mut earlier = matched[..index].iter().rev();
            let reverted =
                earlier.find(|((origin, ..), d)| *origin == 0 && d.property == declaration.property);
            reverted.map_or(*declaration, |(_, d)| *d)
        });
        let ordered: Vec<&Declaration> = ordered.collect();
        ComputedStyle::compute(&ordered, parent, root_font_size, viewport, substitutions, units)
    }
}
