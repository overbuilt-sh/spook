//! Turns fragments into a display list, in tree order.

use spook_css::Color;
use spook_dom::{Document, NodeId};
use spook_graphics::{DisplayItem, DisplayList};
use spook_layout::{Fragment, FragmentContent, LayoutTree};

/// Returns the canvas background and everything to draw over it.
pub fn paint(document: &Document, tree: &LayoutTree) -> (Color, DisplayList) {
    let mut list = DisplayList::default();
    let Some(root) = &tree.root else { return (Color::WHITE, list) };
    // The canvas takes its background from <html>, or else from <body>.
    // https://drafts.csswg.org/css-backgrounds/#body-background
    let is_body = |f: &&Fragment| f.node.and_then(|n| document.element(n)).is_some_and(|e| e.name == "body");
    let source = Some(root)
        .filter(|f| f.style.background_color.a > 0)
        .or_else(|| root.children.iter().find(is_body).filter(|f| f.style.background_color.a > 0));
    let background = source.map_or(Color::WHITE, |f| f.style.background_color);
    paint_fragment(document, root, 0.0, 0.0, source.and_then(|f| f.node), &mut list);
    (background, list)
}

fn paint_fragment(
    document: &Document,
    fragment: &Fragment,
    x: f32,
    y: f32,
    canvas: Option<NodeId>,
    list: &mut DisplayList,
) {
    let style = &fragment.style;
    let visible = style.visible;
    let rect = fragment.rect.translate(x, y);
    let area = [rect.x, rect.y, rect.width, rect.height];
    match &fragment.content {
        _ if !visible => {}
        FragmentContent::Box => {
            let radii = fragment.corner_radii();
            let shown = canvas.is_none() || fragment.node != canvas;
            if style.background_color.a > 0 && shown && rect.width > 0.0 && rect.height > 0.0 {
                list.items.push(DisplayItem::Rect { rect: area, radii, color: style.background_color });
            }
            let (widths, colors, styles) = (fragment.border, style.border_color, style.border_style);
            let widths = [widths.top, widths.right, widths.bottom, widths.left];
            if widths.iter().any(|w| *w > 0.0) {
                list.items.push(DisplayItem::Border {
                    rect: area,
                    radii,
                    widths,
                    colors: [colors.top, colors.right, colors.bottom, colors.left],
                    styles: [styles.top, styles.right, styles.bottom, styles.left],
                });
            }
            if let Some(svg) = fragment.node.filter(|n| document.element(*n).is_some_and(|e| e.name == "svg"))
            {
                list.items.push(DisplayItem::PushClip { rect: area, radii: Default::default() });
                spook_svg::render(document, svg, area, style.color, &mut list.items);
                list.items.push(DisplayItem::Pop);
            }
        }
        FragmentContent::Text { shaped, metrics } => {
            let baseline = rect.y + metrics.ascent;
            let thickness = (style.font_size / 16.0).max(1.0);
            let mut line = |y: f32| {
                let rect = [rect.x, y, rect.width, thickness];
                list.items.push(DisplayItem::Rect { rect, radii: Default::default(), color: style.color });
            };
            if style.underline {
                line(baseline + style.font_size * 0.1);
            }
            if style.line_through {
                line(baseline - style.font_size * 0.28);
            }
            list.items.push(DisplayItem::Text {
                shaped: shaped.clone(),
                origin: [rect.x, baseline],
                size: style.font_size,
                color: style.color,
            });
        }
    }
    let clip = fragment.clip();
    if let Some(clip) = clip {
        let rect = clip.rect.translate(x, y);
        list.items.push(DisplayItem::PushClip {
            rect: [rect.x, rect.y, rect.width, rect.height],
            radii: clip.radii,
        });
    }
    for child in &fragment.children {
        paint_fragment(document, child, rect.x, rect.y, canvas, list);
    }
    if clip.is_some() {
        list.items.push(DisplayItem::Pop);
    }
}
