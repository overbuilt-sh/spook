//! The corner that the mouse makes a box larger or smaller with:
//! <https://drafts.csswg.org/css-ui/#resize>

use super::*;
use crate::hits::{MarkerHit, compose};
use spook_css::Overflow;
use spook_graphics::{Stroke, StrokeShape};
use spook_layout::Fragment;

/// How large the corner is, at most.
pub const GRIP: f32 = 15.0;

/// Whether the user can change the size of a box.
// Known gap: frames, pictures and films have no such corner, which is up to browsers.
fn is_resizable(document: &Document, fragment: &Fragment) -> bool {
    let style = &fragment.style;
    let is_html = |name| {
        let element = fragment.node.and_then(|node| document.element(node));
        element.is_some_and(|element| element.is_html(name))
    };
    let is_cut = style.overflow_x != Overflow::Visible || style.overflow_y != Overflow::Visible;
    let is_box = matches!(fragment.content, FragmentContent::Box)
        && !matches!(style.display, Display::Inline | Display::Row)
        && !style.display.is_table()
        && !style.display.is_row_group();
    style.resizes() != [false; 2]
        && style.visible
        && !style.is_part
        && is_box
        && (is_cut || is_html("textarea"))
        // Fields on one line have none in any browser.
        && !is_html("input")
}

/// Places are relative to the border box.
pub struct Grip {
    /// Where the mouse finds it, `[x, y, width, height]`.
    pub area: [f32; 4],
    /// The corner of the padding box, and how large it is from there.
    corner: [f32; 2],
    size: f32,
    is_left: bool,
}

impl Grip {
    /// The one of a box, if that has one and the fragment is its last piece.
    pub fn of(document: &Document, fragment: &Fragment) -> Option<Self> {
        if !is_resizable(document, fragment) {
            return None;
        }
        let (own, is_left) = (fragment.own_sides(), fragment.style.resizes_on_left());
        if !own.bottom || !(if is_left { own.left } else { own.right }) {
            return None;
        }
        let (border, [width, height]) = (&fragment.border, [fragment.rect.width, fragment.rect.height]);
        // Something of a small box has to be left for what is in it.
        let across = (width - border.left - border.right) / 2.0;
        let down = (height - border.top - border.bottom) / 2.0;
        let size = (GRIP * fragment.style.scale).min(across).min(down);
        if size <= 0.0 {
            return None;
        }
        let y = height - border.bottom;
        let (x, left, beside) = match is_left {
            true => (border.left, 0.0, border.left),
            false => (width - border.right, width - border.right - size, border.right),
        };
        let area = [left, y - size, size + beside, size + border.bottom];
        Some(Self { area, corner: [x, y], size, is_left })
    }

    /// Two lines across the corner of a box that is at a place.
    pub fn drawing(&self, [left, top]: [f32; 2]) -> DisplayItem {
        use spook_text::OutlineCommand::{Line, Move};

        let path = [Move([-12.0, -3.0]), Line([-3.0, -12.0]), Move([-7.0, -3.0]), Line([-3.0, -7.0])];
        let scale = self.size / GRIP;
        let across = if self.is_left { -scale } else { scale };
        // Seen on light and dark boxes, whatever the color of the text is.
        let color = spook_css::Color::rgb(127, 127, 127);
        DisplayItem::Path {
            path: path.into_iter().collect(),
            transform: [across, 0.0, 0.0, scale, left + self.corner[0], top + self.corner[1]],
            fill: None,
            even_odd: false,
            stroke: Some(Stroke { brush: color.into(), shape: StrokeShape::plain(1.0) }),
        }
    }
}

/// What the mouse looks like over the corner of a box.
pub(super) fn cursor(style: &ComputedStyle) -> MouseCursor {
    match style.resizes() {
        [true, false] => MouseCursor::EastWestResize,
        [false, true] => MouseCursor::NorthSouthResize,
        _ if style.resizes_on_left() => MouseCursor::NorthEastSouthWestResize,
        _ => MouseCursor::NorthWestSouthEastResize,
    }
}

/// The mouse holds the corner of a box. All sizes are in the pixels of its own
/// style, across and down.
pub struct Resizing {
    /// The document that the page showed at the time.
    pub page: Rc<View>,
    view: Rc<View>,
    pub node: NodeId,
    pub cursor: MouseCursor,
    axes: [bool; 2],
    is_left: bool,
    /// Where the mouse was in the window of the page, and how to get from a way
    /// there to one in the box. This stays the same even if the box moves as it
    /// grows, so that it cannot run away from the mouse.
    from: [f32; 2],
    turn: [f32; 4],
    /// What `width` and `height` were, and the least that leaves a corner to hold,
    /// the most and the least that they can be.
    start: [f32; 2],
    limits: [[f32; 3]; 2],
    now: [Option<f32>; 2],
}

impl Resizing {
    /// Whether the box is still there.
    pub fn goes_on(&self) -> bool {
        let frame = self.view.frame();
        let document = self.view.document.borrow();
        document.is_connected(self.node) && frame.laid.find(&document, self.node).is_some()
    }

    /// What to set in the style of the element once the mouse is at a point in
    /// the window of the page.
    pub fn follow(&mut self, to: [f32; 2]) -> Vec<(String, String)> {
        let [across, down] = [to[0] - self.from[0], to[1] - self.from[1]];
        let [a, b, c, d] = self.turn;
        let mut by = [a * across + c * down, b * across + d * down];
        if self.is_left {
            by[0] = -by[0];
        }
        let mut values = Vec::new();
        for (axis, name) in ["width", "height"].into_iter().enumerate().filter(|(axis, _)| self.axes[*axis]) {
            let [grip, most, least] = self.limits[axis];
            let new = (self.start[axis] + by[axis]).round().max(grip).min(most).max(least);
            // What did not change yet stays as it was written.
            let is_same = match self.now[axis] {
                Some(now) => now == new,
                None => by[axis].round() == 0.0 || (new - self.start[axis]).abs() < 0.5,
            };
            if new.is_finite() && !is_same {
                self.now[axis] = Some(new);
                values.push((name.to_owned(), format!("{new}px")));
            }
        }
        values
    }
}

impl View {
    /// How to get from a way in the window of the page to one in a box, before
    /// any transforms.
    fn turn_to(&self, node: NodeId) -> [f32; 4] {
        let own = self.frame().painting.hits.turn_of(node, |live| live.get().transform);
        let around = self.around.as_ref().and_then(|(around, frame)| Some((around.upgrade()?, *frame)));
        let Some((around, frame)) = around else { return own };
        let zoom = around.zoom_of(frame);
        compose(own, around.turn_to(frame)).map(|part| part / zoom)
    }

    /// Takes hold of the corner at a point in the window of this document, if there
    /// is one. `from` is the same point in the window of the page.
    pub fn hold_corner(
        self: &Rc<Self>,
        page: &Rc<Self>,
        [x, y]: [f32; 2],
        from: [f32; 2],
    ) -> Option<Resizing> {
        let (node, _, Some(MarkerHit::Corner)) = self.hit_detail(x, y)? else { return None };
        let style = self.style_of(node)?;
        let turn = self.turn_to(node).map(|part| part / style.scale);
        let frame = self.frame();
        let document = self.document.borrow();
        let fragment = frame.laid.find(&document, node)?;
        let around = frame.laid.places(&document, node).first()?.around;
        let fragment = fragment.cut.as_deref().map_or(fragment, |cut| &*cut.whole);
        let [_, _, width, height] = fragment.content_area();
        let whole = [fragment.rect.width, fragment.rect.height];
        let start = if style.border_box { whole } else { [width, height] };
        let border = &fragment.border;
        let borders = [border.left + border.right, border.top + border.bottom];
        let sizes = [[&style.max_width, &style.min_width], [&style.max_height, &style.min_height]];
        let limits = [0, 1].map(|axis| {
            // Known gap: layout still keeps to other limits, but the style then says more.
            let [most, least] = sizes[axis].map(|size| match size {
                Size::Fixed(length) if axis == 0 || !length.has_percentage() => Some(length.resolve(around)),
                _ => None,
            });
            let grip = (GRIP * style.scale + borders[axis]).min(whole[axis]) - (whole[axis] - start[axis]);
            let limits = [grip.max(0.0), most.unwrap_or(f32::INFINITY), least.unwrap_or(0.0)];
            limits.map(|limit| limit / style.scale)
        });
        Some(Resizing {
            page: page.clone(),
            view: self.clone(),
            node,
            cursor: cursor(&style),
            axes: style.resizes(),
            is_left: style.resizes_on_left(),
            from,
            turn,
            start: start.map(|size| size / style.scale),
            limits,
            now: [None; 2],
        })
    }
}
