//! Box generation: <https://drafts.csswg.org/css-display/#box-generation>

use crate::Pictures;
use crate::block::Cache;
use crate::replaced::{Natural, embedded_size};
use spook_css::{
    ComputedStyle, Display, Edges, Float, LengthPercentage, ListStyle, Overflow, Position, Size, StyleMap,
};
use spook_dom::{Document, Element, NodeId};
use std::rc::Rc;

pub struct BoxNode {
    pub node: Option<NodeId>,
    pub style: Rc<ComputedStyle>,
    pub content: BoxContent,
    /// The natural size of an element drawn as a picture.
    pub replaced: Option<Natural>,
    /// List item marker text.
    pub marker: Option<String>,
    pub cache: Cache,
}

/// A block container holds either blocks or inline content, never both. A flex or
/// grid container only holds items.
pub enum BoxContent {
    Blocks(Vec<Rc<BoxNode>>),
    Inlines(Vec<InlineItem>),
    Flex(Vec<Rc<BoxNode>>),
    Grid(Vec<Rc<BoxNode>>),
}

pub enum InlineItem {
    Text {
        text: String,
        node: Option<NodeId>,
        style: Rc<ComputedStyle>,
    },
    LineBreak {
        style: Rc<ComputedStyle>,
    },
    /// `start` and `end` are unset where a block inside cuts the box in two.
    Open {
        node: NodeId,
        style: Rc<ComputedStyle>,
        start: bool,
    },
    Close {
        end: bool,
    },
    Atomic(Rc<BoxNode>),
    /// Absolutely positioned. Its place here only matters if it has no other.
    OutOfFlow(Rc<BoxNode>),
    Float(Rc<BoxNode>),
}

impl InlineItem {
    /// Whether blocks could hold this just as well.
    fn is_aside(&self) -> bool {
        matches!(self, Self::OutOfFlow(_) | Self::Float(_))
    }
}

enum Item {
    Inline(InlineItem),
    Block(Rc<BoxNode>),
}

pub fn build(document: &Document, styles: &StyleMap, pictures: Pictures) -> Option<BoxNode> {
    let root = document.children(document.root()).find(|n| document.element(*n).is_some())?;
    let style = styles.get(&root)?;
    let body = document
        .children(root)
        .find(|n| document.element(*n).is_some_and(|e| e.name == "body"))
        .and_then(|body| Some((body, styles.get(&body)?)));
    // The window clips and scrolls in place of the root element, or else the body:
    // <https://drafts.csswg.org/css-overflow/#overflow-propagation>
    let mut propagated = None;
    for (node, style) in std::iter::once((root, style)).chain(body) {
        if propagated.is_none() && style.clips_overflow() {
            let mut style = (**style).clone();
            (style.overflow_x, style.overflow_y) = (Overflow::Visible, Overflow::Visible);
            propagated = Some((node, Rc::new(style)));
        }
    }
    let builder = Builder { document, styles, pictures, propagated };
    (style.display != Display::None).then(|| builder.container(root, style))
}

impl BoxNode {
    pub fn new(node: Option<NodeId>, style: Rc<ComputedStyle>, content: BoxContent) -> Self {
        Self { node, style, content, replaced: None, marker: None, cache: Cache::default() }
    }
}

struct Builder<'a> {
    document: &'a Document,
    styles: &'a StyleMap,
    pictures: Pictures<'a>,
    /// The element whose overflow applies to the window, and its style without it.
    propagated: Option<(NodeId, Rc<ComputedStyle>)>,
}

impl Builder<'_> {
    fn container(&self, id: NodeId, style: &Rc<ComputedStyle>) -> BoxNode {
        let style = match &self.propagated {
            Some((node, style)) if *node == id => style,
            _ => style,
        };
        let mut items = Vec::new();
        let mut flex = holds_items(style.display);
        let replaced = self.replaced(id);
        if replaced.is_some() {
            flex = false;
        } else if let Some(text) = self.document.element(id).and_then(|e| replacement_text(e, true)) {
            items.push(Item::Inline(InlineItem::Text { text, node: Some(id), style: style.clone() }));
            flex = false;
        } else if flex {
            self.flex_items(id, style, &mut items);
        } else {
            self.children(id, style, &mut Vec::new(), &mut items);
        }
        let marker = (style.display == Display::ListItem).then(|| self.marker(id, style)).flatten();
        let content = if flex {
            let mut items = wrap_inlines(items, style);
            items.sort_by_key(|item| item.style.flex.order);
            match style.display {
                Display::Grid | Display::InlineGrid => BoxContent::Grid(items),
                _ => BoxContent::Flex(items),
            }
        } else {
            contents(items, style)
        };
        BoxNode { node: Some(id), style: style.clone(), content, replaced, marker, cache: Cache::default() }
    }

    /// The natural size of an element that shows a picture or the like.
    fn replaced(&self, id: NodeId) -> Option<Natural> {
        (self.pictures)(id).or_else(|| embedded_size(self.document.element(id)?))
    }

    /// Every child element becomes an item, even an inline one, and so does
    /// every run of text: <https://drafts.csswg.org/css-flexbox/#flex-items>
    fn flex_items(&self, id: NodeId, style: &Rc<ComputedStyle>, items: &mut Vec<Item>) {
        for child in self.document.children(id) {
            if let Some(text) = self.document.text(child) {
                let (text, style) = (text.to_owned(), style.clone());
                items.push(Item::Inline(InlineItem::Text { text, node: Some(id), style }));
            } else if let Some(style) = self.styles.get(&child) {
                match style.display {
                    Display::None => {}
                    Display::Contents => self.flex_items(child, style, items),
                    _ => items.push(Item::Block(self.container(child, style).into())),
                }
            }
        }
    }

    /// Adds the boxes of `id`'s children. `open` holds the inline elements
    /// around them, so that a block inside can split those in two.
    fn children(
        &self,
        id: NodeId,
        style: &Rc<ComputedStyle>,
        open: &mut Vec<(NodeId, Rc<ComputedStyle>)>,
        items: &mut Vec<Item>,
    ) {
        for child in self.document.children(id) {
            if let Some(text) = self.document.text(child) {
                items.push(Item::Inline(InlineItem::Text {
                    text: text.to_owned(),
                    node: Some(id),
                    style: style.clone(),
                }));
                continue;
            }
            let (Some(element), Some(style)) = (self.document.element(child), self.styles.get(&child)) else {
                continue;
            };
            match style.display {
                Display::None => {}
                _ if element.name == "br" => {
                    items.push(Item::Inline(InlineItem::LineBreak { style: style.clone() }));
                }
                Display::Contents => self.children(child, style, open, items),
                _ if style.position.leaves_flow() => {
                    items.push(Item::Inline(InlineItem::OutOfFlow(self.container(child, style).into())));
                }
                _ if style.float != Float::None => {
                    items.push(Item::Inline(InlineItem::Float(self.container(child, style).into())));
                }
                Display::Inline if self.replaced(child).is_some() => {
                    // Laid out as a unit, like an inline-block.
                    let mut style = (**style).clone();
                    style.display = Display::InlineBlock;
                    let node = self.container(child, &style.into());
                    items.push(Item::Inline(InlineItem::Atomic(node.into())));
                }
                Display::Inline => {
                    items.push(Item::Inline(InlineItem::Open {
                        node: child,
                        style: style.clone(),
                        start: true,
                    }));
                    open.push((child, style.clone()));
                    match replacement_text(element, false) {
                        Some(text) => items.push(Item::Inline(InlineItem::Text {
                            text,
                            node: Some(child),
                            style: style.clone(),
                        })),
                        None => self.children(child, style, open, items),
                    }
                    open.pop();
                    items.push(Item::Inline(InlineItem::Close { end: true }));
                }
                Display::InlineBlock | Display::InlineFlex | Display::InlineGrid => {
                    items.push(Item::Inline(InlineItem::Atomic(self.container(child, style).into())));
                }
                Display::Block | Display::FlowRoot | Display::ListItem | Display::Flex | Display::Grid => {
                    items.extend(open.iter().map(|_| Item::Inline(InlineItem::Close { end: false })));
                    let block = self.container(child, style);
                    items.push(Item::Block(open.iter().rev().fold(block, |b, (_, s)| carry(b, s)).into()));
                    items.extend(open.iter().map(|(node, style)| {
                        Item::Inline(InlineItem::Open { node: *node, style: style.clone(), start: false })
                    }));
                }
            }
        }
    }

    fn marker(&self, id: NodeId, style: &ComputedStyle) -> Option<String> {
        let bullet = match style.list_style {
            ListStyle::None => return None,
            ListStyle::Disc => "•",
            ListStyle::Circle => "◦",
            ListStyle::Square => "▪",
            _ => "",
        };
        if !bullet.is_empty() {
            return Some(bullet.to_owned());
        }
        let number =
            |id: NodeId, name: &str| self.document.element(id)?.attr(name)?.trim().parse::<i32>().ok();
        let start = self.document.parent(id).and_then(|p| number(p, "start")).unwrap_or(1);
        // Count back to the start of the list or the last explicit value.
        let mut before = 0;
        let mut current = Some(id);
        let mut base = start;
        while let Some(item) = current {
            if self.document.element(item).is_some_and(|e| e.name == "li") {
                if let Some(value) = number(item, "value") {
                    base = value;
                    break;
                }
                before += 1;
            }
            current = self.document.previous_element(item);
        }
        let explicit = current.is_some();
        let index = base.saturating_add(before - i32::from(!explicit));
        Some(match style.list_style {
            ListStyle::LowerAlpha => format!("{}.", alphabetic(index, b'a')),
            ListStyle::UpperAlpha => format!("{}.", alphabetic(index, b'A')),
            _ => format!("{index}."),
        })
    }
}

/// Whether all children of a box become items.
fn holds_items(display: Display) -> bool {
    matches!(display, Display::Flex | Display::InlineFlex | Display::Grid | Display::InlineGrid)
}

fn alphabetic(index: i32, first: u8) -> String {
    if index < 1 {
        return index.to_string();
    }
    let mut digits = Vec::new();
    let mut n = index as u32;
    while n > 0 {
        n -= 1;
        digits.push((first + (n % 26) as u8) as char);
        n /= 26;
    }
    digits.iter().rev().collect()
}

/// Stand-in text for elements that are not drawn from their children.
fn replacement_text(element: &Element, container: bool) -> Option<String> {
    let attr = |name| element.attr(name).filter(|v| !v.is_empty()).map(str::to_owned);
    match element.name.as_str() {
        "img" => Some(attr("alt").unwrap_or_default()),
        "input" if container => {
            let kind = element.attr("type").unwrap_or("text").to_ascii_lowercase();
            let label = match kind.as_str() {
                "submit" => Some("Submit".to_owned()),
                "reset" => Some("Reset".to_owned()),
                "checkbox" | "radio" | "password" => return Some(String::new()),
                _ => attr("placeholder"),
            };
            Some(attr("value").or(label).unwrap_or_default())
        }
        _ => None,
    }
}

/// Gives a block the effects of an inline box that it splits.
fn carry(block: BoxNode, inline: &Rc<ComputedStyle>) -> BoxNode {
    if inline.position == Position::Static && !inline.is_stacking_context() {
        return block;
    }
    let mut style = ComputedStyle::inheriting(inline);
    style.display = Display::Block;
    style.position = inline.position;
    style.inset = inline.inset.clone();
    style.z_index = inline.z_index;
    style.opacity = inline.opacity;
    BoxNode::new(None, style.into(), BoxContent::Blocks(vec![block.into()]))
}

fn contents(items: Vec<Item>, parent: &Rc<ComputedStyle>) -> BoxContent {
    let visible = |item: &Item| match item {
        Item::Inline(item) => !item.is_aside() && matters(item),
        Item::Block(_) => false,
    };
    if items.iter().all(|i| matches!(i, Item::Inline(_))) && items.iter().any(visible) {
        let inlines = items.into_iter().filter_map(|i| match i {
            Item::Inline(item) => Some(item),
            Item::Block(_) => None,
        });
        return BoxContent::Inlines(inlines.collect());
    }
    BoxContent::Blocks(wrap_inlines(items, parent))
}

/// Wraps runs of inline content in anonymous blocks.
fn wrap_inlines(items: Vec<Item>, parent: &Rc<ComputedStyle>) -> Vec<Rc<BoxNode>> {
    let mut anonymous = ComputedStyle::inheriting(parent);
    anonymous.display = Display::Block;
    anonymous.ellipsis = parent.ellipsis && !holds_items(parent.display);
    let anonymous = Rc::new(anonymous);
    let mut blocks = Vec::new();
    let mut run = Vec::new();
    let flush = |run: &mut Vec<InlineItem>, blocks: &mut Vec<Rc<BoxNode>>| {
        let run = std::mem::take(run);
        if !run.iter().any(|item| !item.is_aside() && matters(item)) {
            blocks.extend(run.into_iter().filter_map(|item| match item {
                InlineItem::OutOfFlow(block) | InlineItem::Float(block) => Some(block),
                _ => None,
            }));
        } else {
            blocks.push(BoxNode::new(None, anonymous.clone(), BoxContent::Inlines(run)).into());
        }
    };
    for item in items {
        match item {
            Item::Inline(item) => run.push(item),
            Item::Block(block) => {
                flush(&mut run, &mut blocks);
                blocks.push(block);
            }
        }
    }
    flush(&mut run, &mut blocks);
    blocks
}

/// Whether an item keeps a run of inline content from being dropped.
fn matters(item: &InlineItem) -> bool {
    match item {
        InlineItem::Text { text, style, .. } => is_solid(text, style),
        InlineItem::LineBreak { .. } | InlineItem::Atomic(_) => true,
        InlineItem::OutOfFlow(_) | InlineItem::Float(_) => true,
        // An empty one can still have a border, or place something else.
        InlineItem::Open { style, .. } => style.position != Position::Static || has_edges(style),
        InlineItem::Close { .. } => false,
    }
}

/// Whether an inline box has a margin, border or padding at its start or end.
fn has_edges(style: &ComputedStyle) -> bool {
    let Edges { left, right, .. } = &style.margin;
    let zero = |size: &Size| matches!(size, Size::Auto | Size::Fixed(LengthPercentage::Px(0.0)));
    !(zero(left) && zero(right))
        || style.border_width.left != 0.0
        || style.border_width.right != 0.0
        || style.padding.left != LengthPercentage::ZERO
        || style.padding.right != LengthPercentage::ZERO
}

/// Whether text is more than spaces that collapse.
fn is_solid(text: &str, style: &ComputedStyle) -> bool {
    !text.is_empty()
        && (!style.white_space.collapses_spaces() || !text.bytes().all(|b| b.is_ascii_whitespace()))
}

/// Whether inline content has any line with a height:
/// <https://drafts.csswg.org/css2/visuren.html#phantom-line-box>
pub fn makes_line(items: &[InlineItem]) -> bool {
    items.iter().any(|item| match item {
        InlineItem::Text { text, style, .. } => is_solid(text, style),
        InlineItem::LineBreak { .. } | InlineItem::Atomic(_) => true,
        InlineItem::Open { style, .. } => has_edges(style),
        InlineItem::Close { .. } | InlineItem::OutOfFlow(_) | InlineItem::Float(_) => false,
    })
}
