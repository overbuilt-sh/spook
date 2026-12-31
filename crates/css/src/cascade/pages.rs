//! The styles of pages: <https://drafts.csswg.org/css-page-3/#page-properties>

use super::custom::Substitutions;
use super::{ComputedStyle, FontUnits, StyleEngine, Viewport};
use crate::syntax::{PageDeclarations, PageRule, parse_declarations};
use crate::values::page::{MarginBox, PageFacts, PageSize};
use crate::values::{Declaration, WritingMode};
use std::rc::Rc;

/// What a page looks like.
#[derive(Clone, Debug)]
pub struct PageStyle {
    /// Of the paper, in pixels.
    pub size: [f32; 2],
    /// How many quarters the paper is turned to the right in the end.
    pub turns: i8,
    /// Of the page box, with its margins.
    pub style: Rc<ComputedStyle>,
    /// The boxes in the margins that some rule is about.
    pub boxes: Vec<(MarginBox, Rc<ComputedStyle>)>,
}

impl ComputedStyle {
    /// Whether the first page of a document is on the left, if this is the
    /// style of its root: <https://drafts.csswg.org/css-page-3/#progression>
    pub fn starts_left(&self) -> bool {
        if self.writing.is_vertical() { self.writing == WritingMode::VerticalRl } else { self.rtl }
    }
}

impl StyleEngine {
    /// The style of a page. `paper` is the size that pages have by themselves,
    /// and `root` the style of the root element, from which they inherit.
    pub fn page_style(
        &self,
        page: PageFacts,
        root: &ComputedStyle,
        paper: [f32; 2],
        viewport: Viewport,
        units: FontUnits,
    ) -> PageStyle {
        let applies = |rule: &&PageRule| rule.media.iter().all(|media| media.matches(viewport));
        let strength = |rule: &PageRule| {
            if rule.selectors.is_empty() {
                return Some([0; 3]);
            }
            let matching = rule.selectors.iter().filter(|selector| selector.matches(page));
            matching.map(|selector| selector.specificity()).max()
        };
        let rules = self.pages.iter().filter(|(_, rule)| applies(&rule));
        let rules = rules.filter_map(|(layer, rule)| Some(((*layer, strength(rule)?), rule)));
        let mut rules: Vec<_> = rules.collect();
        rules.sort_by_key(|(strength, _)| *strength);
        let sorted = |declarations: Vec<&[Declaration]>| -> Vec<Declaration> {
            let all = || declarations.iter().flat_map(|list| list.iter());
            let important = all().filter(|d| d.important);
            all().filter(|d| !d.important).chain(important).cloned().collect()
        };
        // Browsers leave half an inch.
        let own = parse_declarations("margin: 0.5in");
        let lists = std::iter::once(&own[..]).chain(rules.iter().map(|(_, rule)| &*rule.page.declarations));
        let substitutions = Substitutions::default();
        let compute = |declarations: Vec<Declaration>, parent: &ComputedStyle| {
            let declarations: Vec<&Declaration> = declarations.iter().collect();
            let style = ComputedStyle::compute(
                declarations[..].into(),
                parent,
                Some(root),
                viewport,
                &substitutions,
                units,
                None,
            );
            Rc::new(style)
        };
        let style = compute(sorted(lists.collect()), root);
        let pick = |has: &dyn Fn(&PageDeclarations) -> Option<bool>| {
            let mut found: Option<(usize, bool)> = None;
            for (index, (_, rule)) in rules.iter().enumerate() {
                if let Some(important) = has(&rule.page)
                    && found.is_none_or(|(_, before)| important || !before)
                {
                    found = Some((index, important));
                }
            }
            found.map(|(index, _)| &rules[index].1.page)
        };
        let size = pick(&|page| page.size.as_ref().map(|(_, important)| *important));
        let size = match size.and_then(|page| page.size.as_ref()).map(|(size, _)| size) {
            Some(PageSize::Lengths(width, height)) => [width.clone(), height.clone()]
                .map(|side| style.own_length(&side, None, root.font_size, viewport, units, None)),
            Some(&PageSize::Paper(size, is_wide)) => {
                let [width, height] = size.unwrap_or(paper);
                match is_wide {
                    Some(true) => [width.max(height), width.min(height)],
                    Some(false) => [width.min(height), width.max(height)],
                    None => [width, height],
                }
            }
            None => paper,
        };
        // Nothing fits on paper without a size.
        let size = if size.iter().all(|side| *side > 0.0) { size } else { paper };
        let turns = pick(&|page| page.turns.map(|(_, important)| important));
        let turns = turns.and_then(|page| page.turns).map_or(0, |(turns, _)| turns);
        let mut boxes = Vec::new();
        for (_, place) in MarginBox::ALL {
            let own = rules.iter().flat_map(|(_, rule)| &rule.page.boxes);
            let own: Vec<&[Declaration]> =
                own.filter(|(other, _)| *other == place).map(|(_, declarations)| &**declarations).collect();
            if !own.is_empty() {
                let usual = parse_declarations(place.usual_alignment());
                let all = std::iter::once(&usual[..]).chain(own).collect();
                boxes.push((place, compute(sorted(all), &style)));
            }
        }
        PageStyle { size, turns, style, boxes }
    }
}
