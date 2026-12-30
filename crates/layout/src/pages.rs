//! Pages for printing: <https://drafts.csswg.org/css-page-3/>
//!
//! As with columns, the content is laid out once, as wide as the first page,
//! and then cut where a plan says. How high pages are can depend on their
//! names, which depend on what is on them, so that can take a few plans.
//!
//! Known gaps: all pages have content as wide as the first one, and breaks in
//! columns do not start pages.

use crate::boxes;
use crate::breaks::{Breaking, Cuts, Pages, Planner, apply, hoist, page_name};
use crate::columns::{MAX_COLUMNS, MAX_FILLS, MAX_FRAGMENTS, anonymous, reach};
use crate::cut::Cutter;
use crate::fragment::FragmentContent;
use crate::position::{self, Surroundings};
use crate::turn::{turn_size, upright};
use crate::{Boxes, Fragment, Input, LayoutTree, Pending, Rect, fill_window, start};
use spook_css::anchor::Flow;
use spook_css::page::PageFacts;
use spook_css::{ComputedStyle, Overflow, Position, WritingMode};
use std::rc::Rc;

/// More pages than this are not told apart.
const MAX_PAGES: usize = MAX_COLUMNS;
/// How often to plan again because pages have other heights than expected.
const MAX_PLANS: usize = 6;

/// What is on one page.
pub struct PrintedPage {
    /// From the corner of the page, without its margins.
    pub tree: LayoutTree,
    pub name: Option<Rc<str>>,
    /// Whether it is only there so that the next one is on the right side.
    pub is_blank: bool,
}

/// Lays out a document in pages. The viewport is as large as the first one, and
/// `size` tells how large each of them is, without margins.
pub fn layout_pages(input: &Input, size: &dyn Fn(PageFacts) -> [f32; 2]) -> Vec<PrintedPage> {
    let Input { document, root, styles, counter_styles, viewport, sources, .. } = *input;
    let mut known = Boxes::default();
    let pending = Pending { all: true, ..Pending::default() };
    known.begin(document, styles, &pending, sources.pictures, [viewport.width, viewport.height]);
    let built = boxes::build(document, root, styles, counter_styles, sources.pictures, &mut known);
    let Some((mut root, has_vertical, has_foreign, _)) = built else {
        let tree = LayoutTree {
            root: None,
            height: viewport.height,
            overflow: [Overflow::Hidden; 2],
            anchors: Vec::new(),
            has_foreign: false,
        };
        return vec![PrintedPage { tree, name: None, is_blank: false }];
    };
    fill_window(&mut root, viewport);
    let writing = root.style.writing;
    let layout = start(&root, [viewport.width, viewport.height], input);
    layout.cutting.set(true);
    layout.fills.set(MAX_FILLS);
    let seen = |size: [f32; 2]| turn_size(size, WritingMode::HorizontalTb, writing);
    let window = seen([viewport.width, viewport.height]);
    let area = |[width, height]: [f32; 2]| Rect { x: 0.0, y: 0.0, width, height };
    let (mut content, _) = layout.root(&root, window);
    // Margins end with the page.
    content.rect.y = content.rect.y.min(window[1]);
    let whole = Rect { height: content.rect.y + content.rect.height, ..area(window) };
    let style = content.style.clone();
    let mut strip = Fragment {
        breaking: Some(Box::new(Breaking { stacks: true, grows: true, ..Breaking::default() })),
        children: vec![content].into(),
        ..Fragment::plain(anonymous(&style).into(), whole)
    };
    let flow = Flow { writing, rtl: style.rtl };
    let around = Surroundings::first_page(area(window), flow);
    strip.children.edit(|children| layout.settle_all(&mut children[0], around));
    hoist(&mut strip, false, false);

    let first_name = page_name(&strip, false).clone();
    let fresh =
        Pages { starts_left: style.starts_left(), names: [(0, first_name)].into(), ..Pages::default() };
    let height = |pages: &Pages, index| seen(size(pages.facts(index)))[1].max(1.0);
    let plan = |strip: &Fragment, mut pages: Pages| {
        let mut count = 1;
        let mut tries = 0;
        loop {
            let mut cuts = Cuts::new(height(&pages, 0), 1);
            (1..=count).for_each(|index| cuts.push(height(&pages, index)));
            let mut planner = Planner::for_pages(&layout, cuts, fresh.clone());
            let plan = planner.plan(strip, 0.0);
            let found = planner.pages.take().unwrap_or_default();
            let needed = planner.cuts.starts(planner.bottom).len();
            tries += 1;
            if tries >= MAX_PLANS || (found == pages && needed <= count) {
                return (planner, plan, found);
            }
            (pages, count) = (found, count.max(needed).min(MAX_PAGES));
        }
    };
    let (mut planner, first, mut pages) = plan(&strip, fresh.clone());
    apply(&mut strip, first);
    let placed = layout.placed.get();
    strip.children.edit(|children| layout.settle_all(&mut children[0], around));
    if layout.placed.get() != placed {
        // Boxes in columns have their place only now.
        hoist(&mut strip, false, false);
        let second;
        (planner, second, pages) = plan(&strip, pages);
        apply(&mut strip, second);
    }
    let starts = planner.cuts.starts(planner.bottom.max(reach(&strip, 0.0)));
    let mut cutter = Cutter::for_pages(starts, MAX_FRAGMENTS.saturating_sub(layout.added.get()));
    let mut pieces = Vec::new();
    cutter.cut(strip, 0.0, None, None, &mut pieces);
    layout.cutting.set(false);

    let empty = |rect: Rect| Fragment { rect, ..Fragment::plain(style.clone(), rect) };
    let mut roots: Vec<Fragment> = Vec::new();
    for (index, piece) in pieces {
        while roots.len() <= index {
            roots.push(empty(Rect { height: 0.0, ..area(window) }));
        }
        let mut children = piece.children.into_vec().into_iter();
        let Some(mut root) = children.next() else { continue };
        if root.node.is_none() {
            // Only something that left the root element is here.
            let mut own = empty(Rect { height: 0.0, ..area(window) });
            own.children = vec![root].into();
            root = own;
        }
        let [x, y] = [root.rect.x, root.rect.y];
        let rest = children.map(|mut child| {
            child.shift([-x, -y]);
            child
        });
        root.children.edit(|children| children.extend(rest));
        roots[index] = root;
    }
    // The margin of the last box does not need a page.
    while roots.len() > 1 && roots.last().is_some_and(|root| root.children.is_empty()) {
        roots.pop();
    }
    let mut fixed: Vec<Fragment> = Vec::new();
    for root in &mut roots {
        layout.finish(root);
        take_fixed(root, [0.0; 2], &mut fixed);
    }
    let trees = roots.into_iter().enumerate().map(|(index, mut root)| {
        let facts = pages.facts(index);
        let size = size(facts);
        let own = seen(size);
        let [x, y] = [root.rect.x, root.rect.y];
        let own_fixed = fixed.iter().cloned().map(|mut child| {
            child.shift([-x, -y]);
            child
        });
        root.children.edit(|children| children.extend(own_fixed));
        layout.fills.set(MAX_FILLS);
        layout.settle_all(&mut root, Surroundings::new(area([window[0], own[1]]), flow));
        if has_vertical {
            upright(&mut root, writing, own);
        }
        let end = position::end(&root, 0.0, 0.0, position::Reach::default());
        let tree = LayoutTree {
            root: Some(root),
            height: end.max(size[1]),
            overflow: [Overflow::Hidden; 2],
            anchors: Vec::new(),
            has_foreign,
        };
        PrintedPage { tree, name: facts.name.map(Into::into), is_blank: facts.is_blank }
    });
    trees.collect()
}

/// The box of a page itself, with its borders.
pub fn page_box(style: &Rc<ComputedStyle>, rect: Rect) -> LayoutTree {
    let root = Fragment { border: style.border_width, ..Fragment::plain(style.clone(), rect) };
    let height = rect.y + rect.height;
    LayoutTree {
        root: Some(root),
        height,
        overflow: [Overflow::Hidden; 2],
        has_foreign: false,
        anchors: Vec::new(),
    }
}

/// Takes out the placeholders of boxes that are on every page, each once, and
/// relative to the page.
fn take_fixed(fragment: &mut Fragment, [x, y]: [f32; 2], out: &mut Vec<Fragment>) {
    if !fragment.children.summary().is_open || fragment.is_box() && fragment.style.contains_fixed() {
        return;
    }
    let [x, y] = [x + fragment.rect.x, y + fragment.rect.y];
    let writing = fragment.style.writing;
    fragment.children.edit(|children| {
        let mut index = 0;
        while index < children.len() {
            let child = &mut children[index];
            if let FragmentContent::OutOfFlow(found) = &child.content {
                if found.node.style.position == Position::Fixed && found.area.is_none() {
                    let mut child = children.remove(index);
                    child.shift([x, y]);
                    let is_new = out.iter().all(|other| {
                        let FragmentContent::OutOfFlow(other) = &other.content else { return true };
                        let FragmentContent::OutOfFlow(own) = &child.content else { return true };
                        !Rc::ptr_eq(&other.node, &own.node)
                    });
                    if is_new {
                        out.push(child);
                    }
                    continue;
                }
            } else if child.style.writing == writing {
                take_fixed(child, [x, y], out);
            }
            index += 1;
        }
    });
}
