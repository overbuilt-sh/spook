//! Style sheets that come and go. Rules keep their numbers for as long as an
//! engine exists, so that what is known about elements stays true.

use super::{IndexedRule, Matches, Origin, Owned, Scope, StyleEngine, UNLAYERED, owner, rank};
use crate::hash::{FastMap, FastSet};
use crate::selectors::{Compound, PseudoElement};
use crate::syntax::{PageRule, Stylesheet};
use crate::values::scroll::ScrollPart;
use crate::values::{Declaration, Display, Length, Longhand, Value};
use spook_dom::NodeId;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

/// The rules of a style sheet in a tree.
#[derive(Debug)]
pub struct Block {
    sheet: Rc<Stylesheet>,
    /// The element that it is in, if that matters.
    owner: Option<NodeId>,
    pub(super) rules: Range<usize>,
}

/// What tells a style sheet from others.
type Mark = (*const Stylesheet, Option<NodeId>);

fn mark(own: &Owned) -> Mark {
    (Rc::as_ptr(&own.0), owner(own))
}

impl Block {
    fn mark(&self) -> Mark {
        (Rc::as_ptr(&self.sheet), self.owner)
    }

    fn owned(&self) -> Owned {
        (self.sheet.clone(), self.owner)
    }
}

/// The style sheets of one or more shadow trees.
#[derive(Default)]
pub struct Shadow {
    pub scope: Scope,
    blocks: Vec<Block>,
}

/// What came and went with the last update.
#[derive(Default)]
pub struct News {
    /// The new rules of the document's own tree.
    pub fresh: Scope,
    /// Whether some rules no longer apply.
    pub has_dead: bool,
    /// Whether rules that were there have another order.
    pub is_reordered: bool,
    /// Whether selectors ask for names that they did not ask for.
    pub has_names: bool,
    pub has_keyframes: bool,
    /// Whether other custom properties are registered, or in another way.
    pub has_properties: bool,
    /// Whether boxes may have other options for where to go.
    pub has_tries: bool,
    /// Whether calls may find other functions.
    pub has_functions: bool,
    /// The shadow roots with other style sheets than before.
    pub trees: Vec<NodeId>,
}

/// More rules than this that no longer apply are not worth their memory, if
/// they are most of them.
const MAX_DEAD: usize = 1000;

impl StyleEngine {
    /// Replaces all style sheets. Those that were there cost next to nothing.
    pub fn update(&mut self, author: Vec<Owned>, shadows: Vec<(NodeId, Vec<Owned>)>) {
        let known = self.rules.len();
        self.names.settle();
        self.dependencies.latest_sought.clear();
        let mut news = News::default();
        let (blocks, gone) = self.replace(&author, &mut news.fresh);
        news.is_reordered = self.settle(&blocks, known);
        self.blocks = blocks;
        news.has_dead = !gone.is_empty();
        gone.iter().for_each(|block| self.bury(block));
        self.shadow_trees(&shadows, &mut news);
        self.collect(&mut news);
        // From here on all names are known.
        for index in known..self.rules.len() {
            let rule = &self.rules[index];
            self.dependencies.add(&self.names, &rule.selector);
            let mut scope = rule.scope.as_ref();
            while let Some(rule) = scope.filter(|rule| self.seen_scopes.insert(Rc::as_ptr(rule))) {
                self.dependencies.scope(&self.names, rule);
                scope = rule.outer.as_ref();
            }
        }
        news.has_names = self.names.has_latest() || !self.dependencies.latest_sought.is_empty();
        self.news = news;
        self.version += 1;
    }

    /// Whether it is time to start over, as most rules no longer apply.
    pub fn is_worn(&self) -> bool {
        self.dead > MAX_DEAD && self.dead * 2 > self.rules.len()
    }

    /// The same, made from nothing.
    pub(in crate::cascade) fn anew(&self) -> Self {
        let owned = |blocks: &[Block]| -> Vec<Owned> { blocks.iter().map(Block::owned).collect() };
        let trees = self.trees.iter().map(|(root, index)| (*root, owned(&self.shadows[*index].blocks)));
        let mut engine = Self::with_shadows(owned(&self.blocks), trees);
        engine.register(&self.registrations);
        engine.encoding = self.encoding;
        engine
    }

    /// The blocks for these style sheets, and those that are left over.
    fn replace(&mut self, sheets: &[Owned], fresh: &mut Scope) -> (Vec<Block>, Vec<Block>) {
        let mut old: Vec<Option<Block>> = std::mem::take(&mut self.blocks).into_iter().map(Some).collect();
        let mut places: Option<FastMap<Mark, Vec<usize>>> = None;
        let mut scope = std::mem::take(&mut self.page);
        let mut blocks = Vec::with_capacity(sheets.len());
        let mut next = 0;
        for own in sheets {
            let wanted = mark(own);
            let is_next = old.get(next).and_then(Option::as_ref).is_some_and(|block| block.mark() == wanted);
            // Those that stay keep their order.
            let place = if is_next {
                Some(next)
            } else {
                let places = places.get_or_insert_with(|| {
                    let mut places: FastMap<Mark, Vec<usize>> = FastMap::default();
                    for (index, block) in old.iter().enumerate().skip(next) {
                        if let Some(block) = block {
                            places.entry(block.mark()).or_default().push(index);
                        }
                    }
                    places
                });
                places.get(&wanted).and_then(|all| all.iter().find(|index| **index >= next)).copied()
            };
            blocks.push(match place.and_then(|place| old[place].take()) {
                Some(block) => {
                    next = place.map_or(next, |place| place + 1);
                    block
                }
                None => {
                    let block = self.block(own, Origin::Author, &mut scope);
                    for index in block.rules.clone() {
                        fresh.add(&self.names, &self.rules[index].selector.subject, index as u32);
                    }
                    block
                }
            });
        }
        self.page = scope;
        (blocks, old.into_iter().flatten().collect())
    }

    /// Finds the rules for each shadow tree. Those with the same style sheets
    /// share them.
    fn shadow_trees(&mut self, shadows: &[(NodeId, Vec<Owned>)], news: &mut News) {
        let mut forms = std::mem::take(&mut self.forms);
        let (mut trees, mut used) = (FastMap::default(), FastSet::default());
        for (root, sheets) in shadows {
            let form: Vec<Mark> = sheets.iter().map(mark).collect();
            let index = *forms.entry(form).or_insert_with(|| {
                let known = self.rules.len();
                let mut scope = Scope::default();
                let blocks: Vec<Block> =
                    sheets.iter().map(|own| self.block(own, Origin::Author, &mut scope)).collect();
                self.settle(&blocks, known);
                self.shadows.push(Shadow { scope, blocks });
                self.shadows.len() - 1
            });
            used.insert(index);
            if self.trees.remove(root) != Some(index) {
                news.trees.push(*root);
            }
            trees.insert(*root, index);
        }
        news.trees.extend(std::mem::replace(&mut self.trees, trees).into_keys());
        forms.retain(|_, index| {
            let is_used = used.contains(index);
            if !is_used {
                let gone = std::mem::take(&mut self.shadows[*index]);
                gone.blocks.iter().for_each(|block| self.bury(block));
            }
            is_used
        });
        self.forms = forms;
    }

    /// Gathers what is not about elements, that of the strongest layers last.
    fn collect(&mut self, news: &mut News) {
        let ranks = layer_ranks(&self.blocks);
        // A page can reserve a layer for a track without any rules in it.
        let mut layers = HashMap::new();
        for (block, ranks) in self.blocks.iter().zip(&ranks) {
            for (path, rank) in block.sheet.layers.iter().zip(ranks) {
                if !path.iter().any(|name| name.starts_with('(')) {
                    layers.insert(path.clone(), *rank);
                }
            }
        }
        if layers != *self.cue_layers {
            news.is_reordered = true;
            self.cue_layers = Rc::new(layers);
        }
        let sheets = || self.blocks.iter().map(|block| &*block.sheet).zip(&ranks);
        self.counter_styles = layered(sheets(), |sheet| &sheet.counter_styles, |rule| rule.layer);
        self.view_transitions = layered(sheets(), |sheet| &sheet.view_transitions, |rule| rule.layer);
        self.font_faces = layered(sheets(), |sheet| &sheet.font_faces, |rule| rule.layer);
        self.font_palettes = layered(sheets(), |sheet| &sheet.font_palettes, |rule| rule.layer);
        self.font_feature_values = layered(sheets(), |sheet| &sheet.font_feature_values, |rule| rule.layer);
        let tries = layered(sheets(), |sheet| &sheet.position_tries, |rule| rule.layer);
        let mut tries: Vec<_> = tries.into_iter().map(|rule| (None, rule)).collect();
        let functions = layered(sheets(), |sheet| &sheet.functions, |rule| rule.layer);
        let mut functions: Vec<_> = functions.into_iter().map(|rule| (None, rule)).collect();
        // Shadow trees have no pages.
        let rank = |page: &PageRule, ranks: &[u32]| page.layer.map_or(UNLAYERED, |layer| ranks[layer]);
        let pages = sheets()
            .flat_map(|(sheet, ranks)| sheet.pages.iter().map(move |page| (rank(page, ranks), page.clone())));
        self.pages = pages.collect();
        let keyframes = layered(sheets(), |sheet| &sheet.keyframes, |rule| rule.layer);
        let mut keyframes: Vec<_> = keyframes.into_iter().map(|rule| (None, rule)).collect();
        let has_some = |index: usize| {
            self.shadows[index].blocks.iter().any(|Block { sheet, .. }| {
                !sheet.keyframes.is_empty() || !sheet.position_tries.is_empty() || !sheet.functions.is_empty()
            })
        };
        // These are the same for all trees. Those of the document are stronger.
        let has_properties =
            |index: usize| self.shadows[index].blocks.iter().any(|block| !block.sheet.properties.is_empty());
        let mut inner: Vec<_> = self.trees.values().copied().filter(|index| has_properties(*index)).collect();
        inner.sort_unstable();
        inner.dedup();
        let mut properties = Vec::new();
        for index in inner {
            let blocks = &self.shadows[index].blocks;
            let ranks = layer_ranks(blocks);
            let sheets = blocks.iter().map(|block| &*block.sheet).zip(&ranks);
            properties.extend(layered(sheets, |sheet| &sheet.properties, |rule| rule.layer));
        }
        properties.extend(layered(sheets(), |sheet| &sheet.properties, |rule| rule.layer));
        let trees = self.trees.iter().filter(|(_, index)| has_some(**index));
        let mut trees: Vec<_> = trees.map(|(root, index)| (*root, *index)).collect();
        // The same order each time.
        trees.sort_unstable();
        for (root, index) in trees {
            let blocks = &self.shadows[index].blocks;
            let ranks = layer_ranks(blocks);
            let sheets = blocks.iter().map(|block| &*block.sheet).zip(&ranks);
            let own = layered(sheets.clone(), |sheet| &sheet.keyframes, |rule| rule.layer);
            keyframes.extend(own.into_iter().map(|rule| (Some(root), rule)));
            let own = layered(sheets.clone(), |sheet| &sheet.position_tries, |rule| rule.layer);
            tries.extend(own.into_iter().map(|rule| (Some(root), rule)));
            let own = layered(sheets, |sheet| &sheet.functions, |rule| rule.layer);
            functions.extend(own.into_iter().map(|rule| (Some(root), rule)));
        }
        news.has_properties = self.properties.len() != properties.len()
            || self.properties.iter().zip(&properties).any(|(a, b)| !a.is_same(b));
        if news.has_properties {
            self.properties = properties;
            self.outermost.take();
        }
        let old = std::mem::replace(&mut self.position_tries, tries);
        news.has_tries = old.len() != self.position_tries.len()
            || old.iter().zip(&self.position_tries).any(|((from, a), (to, b))| {
                from != to || a.name != b.name || !Rc::ptr_eq(&a.declarations, &b.declarations)
            });
        let old = std::mem::replace(&mut self.functions, functions);
        news.has_functions = old.len() != self.functions.len()
            || old.iter().zip(&self.functions).any(|((from, a), (to, b))| {
                from != to
                    || !Rc::ptr_eq(&a.function, &b.function)
                    || a.media.len() != b.media.len()
                    || !a.media.iter().zip(&b.media).all(|(a, b)| Rc::ptr_eq(a, b))
            });
        let old = std::mem::replace(&mut self.keyframes, keyframes);
        news.has_keyframes = old.len() != self.keyframes.len()
            || old.iter().zip(&self.keyframes).any(|((from, a), (to, b))| {
                from != to || a.name != b.name || !Rc::ptr_eq(&a.frames, &b.frames)
            });
    }

    /// Takes in the rules of a style sheet.
    pub(super) fn block(&mut self, own: &Owned, origin: Origin, scope: &mut Scope) -> Block {
        let (sheet, owner) = (&own.0, owner(own));
        let first = self.rules.len();
        for rule in &sheet.rules {
            let mut around = rule.scope.as_ref();
            while let Some(rule) = around.filter(|rule| self.scopes.insert(Rc::as_ptr(rule))) {
                self.names.scope(rule);
                around = rule.outer.as_ref();
            }
            for selector in &rule.selectors.0 {
                let Compound { pseudo_element, nested, .. } = &selector.subject;
                if [pseudo_element, nested].contains(&&Some(PseudoElement::Other)) {
                    continue;
                }
                // Some parts have no style, but are hidden by that of the element.
                let part = pseudo_element.filter(|part| hides_part(*part));
                let declarations = match part {
                    Some(part) => hidden_parts(part, &rule.declarations),
                    None => rule.declarations.clone(),
                };
                if part.is_some() && declarations.is_empty() {
                    continue;
                }
                let index = self.rules.len();
                let mut selector = selector.clone();
                if part.is_some() {
                    selector.subject.pseudo_element = None;
                }
                self.names.number(&mut selector);
                scope.add(&self.names, &selector.subject, index as u32);
                self.rules.push(IndexedRule {
                    around: self.names.around(&selector),
                    selector,
                    declarations,
                    media: rule.media.clone(),
                    containers: rule.containers.clone(),
                    scope: rule.scope.clone(),
                    owner: owner.filter(|_| rule.scope.is_some()),
                    origin,
                    named_layer: rule.layer,
                    layer: UNLAYERED,
                    order: index,
                    is_starting: rule.is_starting,
                    is_dead: false,
                });
            }
        }
        Block { sheet: sheet.clone(), owner, rules: first..self.rules.len() }
    }

    /// Puts the rules of a tree in order. Returns whether the first `known`
    /// ones have another order among them than before.
    pub(super) fn settle(&mut self, blocks: &[Block], known: usize) -> bool {
        let ranks = layer_ranks(blocks);
        let mut moves = Vec::new();
        let mut order = 0;
        for (index, block) in blocks.iter().enumerate() {
            for (rule, number) in self.rules[block.rules.clone()].iter_mut().zip(block.rules.clone()) {
                rule.order = order;
                order += 1;
                if let Some(layer) = rule.named_layer {
                    let layer = ranks[index][layer];
                    let before = std::mem::replace(&mut rule.layer, layer);
                    if number < known {
                        moves.push((before, layer));
                    }
                }
            }
        }
        moves.sort_unstable();
        moves.dedup();
        !moves.windows(2).all(|pair| pair[0].0 < pair[1].0 && pair[0].1 < pair[1].1)
    }

    fn bury(&mut self, block: &Block) {
        self.dead += block.rules.len();
        self.rules[block.rules.clone()].iter_mut().for_each(|rule| rule.is_dead = true);
    }

    /// Whether any of these rules no longer applies.
    pub(in crate::cascade) fn has_dead(&self, matches: &Matches) -> bool {
        matches.own.iter().chain(&matches.parts).any(|(index, ..)| self.rules[*index as usize].is_dead)
    }
}

/// The rules of one kind in the style sheets of a tree, the strongest last.
fn layered<'a, T: Clone + 'a>(
    sheets: impl Iterator<Item = (&'a Stylesheet, &'a Vec<u32>)>,
    rules: impl Fn(&'a Stylesheet) -> &'a [T],
    layer: impl Fn(&T) -> Option<usize>,
) -> Vec<T> {
    let mut found: Vec<(u32, &T)> = Vec::new();
    for (sheet, ranks) in sheets {
        let rank = |rule: &T| layer(rule).map_or(UNLAYERED, |layer| ranks[layer]);
        found.extend(rules(sheet).iter().map(|rule| (rank(rule), rule)));
    }
    found.sort_by_key(|(rank, _)| *rank);
    found.into_iter().map(|(_, rule)| rule.clone()).collect()
}

/// How strong each layer of each style sheet of a tree is.
fn layer_ranks(blocks: &[Block]) -> Vec<Vec<u32>> {
    if blocks.iter().all(|block| block.sheet.layers.is_empty()) {
        return vec![Vec::new(); blocks.len()];
    }
    let mut names = Vec::new();
    let mut own: Vec<Vec<usize>> = Vec::new();
    for (index, block) in blocks.iter().enumerate() {
        let layers = block.sheet.layers.iter().map(|path| {
            let is_anonymous = path.iter().any(|name| name.starts_with('('));
            let layer = (path.clone(), if is_anonymous { index + 1 } else { 0 });
            names.iter().position(|known| *known == layer).unwrap_or_else(|| {
                names.push(layer);
                names.len() - 1
            })
        });
        own.push(layers.collect());
    }
    let ranks = rank(&names);
    own.into_iter().map(|layers| layers.into_iter().map(|layer| ranks[layer]).collect()).collect()
}

/// Shadow trees by their style sheets.
pub type Forms = HashMap<Vec<Mark>, usize>;

fn hides_part(part: PseudoElement) -> bool {
    matches!(part, PseudoElement::Scrollbar | PseudoElement::SpinButton)
}

/// What the declarations for such a part say about the element that has it.
fn hidden_parts(part: PseudoElement, declarations: &[Declaration]) -> Rc<[Declaration]> {
    let is_bar = part == PseudoElement::Scrollbar;
    let is_nothing = |value: &Value| matches!(value, Value::Length(Length::Px(size) | Length::Percent(size)) if *size == 0.0);
    let of = |declaration: &Declaration| {
        let (part, hides) = match (declaration.property, &declaration.value) {
            (Longhand::Display, Value::Display(display)) => {
                let part = if is_bar { ScrollPart::NoBars } else { ScrollPart::NoSteps };
                (part, *display == Display::None)
            }
            (Longhand::Appearance, Value::Appearance(name)) if !is_bar => {
                (ScrollPart::NoSteps, *name == "none")
            }
            (Longhand::Width, value) if is_bar => (ScrollPart::NoBarDown, is_nothing(value)),
            (Longhand::Height, value) if is_bar => (ScrollPart::NoBarAcross, is_nothing(value)),
            _ => return None,
        };
        let property = Longhand::Scroll(part);
        Some(Declaration { property, value: Value::Flag(hides), logical: false, ..declaration.clone() })
    };
    declarations.iter().filter_map(of).collect()
}
