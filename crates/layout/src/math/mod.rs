//! Formulas: <https://w3c.github.io/mathml-core/#presentation-markup>
//!
//! Every element is laid out once, or twice if it has signs that grow with
//! what is next to them. The width that a formula takes by itself is that of
//! laying it out.
//!
//! Known gaps: letters of both directions in the same text, and lines that
//! break.

mod build;
mod dictionary;
mod schemata;

pub use build::formula;

use crate::block::{Contents, Intrinsic, LaidOut, Layout, Sizing, Space, inset};
use crate::boxes::BoxNode;
use crate::position::{placeholder, relative_offset};
use crate::{Fragment, FragmentContent, Rect};
use dictionary::{DEFAULT, Entry, Form};
use spook_css::{ComputedStyle, Display, Edges, LengthPercentage, TextAlign, Viewport};
use spook_text::{FontMetrics, Growth, MathConstant, ShapedText, Stretched};
use std::cell::{Cell, OnceCell};
use std::rc::Rc;
use std::sync::Arc;

/// The content of a MathML element.
#[derive(Clone)]
pub struct Formula {
    kind: Kind,
    children: Vec<Rc<BoxNode>>,
    /// Boxes that are positioned absolutely.
    asides: Vec<Rc<BoxNode>>,
    /// The sign that this is about, if it is an embellished operator.
    core: Option<Rc<Operator>>,
    /// Whether this only is there for its size.
    is_space: bool,
}

type Written = Option<Box<str>>;

#[derive(Clone)]
enum Kind {
    /// Things next to each other. Those directly in a formula always have
    /// space around their signs.
    Row {
        is_root: bool,
    },
    /// Letters on their own.
    Text(String),
    /// Anything else that is not a formula: its only child.
    Other,
    Space {
        height: Written,
    },
    Fraction {
        bar: Written,
    },
    Root,
    Padded(Padding),
    /// What comes after the base: pairs of what is below and above. Those from
    /// `before` on go in front of it.
    /// `divider` is what is between them.
    Scripts {
        pairs: Vec<[Option<usize>; 2]>,
        before: usize,
        divider: Option<usize>,
    },
    /// The indices of what goes under and over, and whether those are accents.
    Limits {
        scripts: [Option<usize>; 2],
        accents: [bool; 2],
    },
}

/// The attributes of `<mpadded>`.
#[derive(Clone)]
struct Padding {
    above: Written,
    below: Written,
    before: Written,
    raise: Written,
}

/// What `<mo>` says about itself.
struct Operator {
    sign: String,
    form: Cell<Form>,
    /// Whether the element names the form.
    is_form_given: bool,
    stretchy: Option<bool>,
    symmetric: Option<bool>,
    large: Option<bool>,
    movable: Option<bool>,
    /// The space before and after it.
    space: [Written; 2],
    /// Its least and greatest size.
    sizes: [Written; 2],
    style: Rc<ComputedStyle>,
    known: OnceCell<Entry>,
}

impl Operator {
    /// The only letter of the sign.
    fn letter(&self) -> Option<char> {
        let mut letters = self.sign.chars();
        letters.next().filter(|_| letters.next().is_none())
    }

    fn is_horizontal(&self) -> bool {
        self.letter().is_some_and(dictionary::is_horizontal)
    }

    fn entry(&self) -> Entry {
        *self.known.get_or_init(|| {
            let form = self.form.get();
            let mut found = dictionary::find(&self.sign, form);
            if !self.is_form_given {
                let others = [Form::Infix, Form::Postfix, Form::Prefix];
                found = found.or_else(|| others.iter().find_map(|form| dictionary::find(&self.sign, *form)));
            }
            let entry = found.unwrap_or(DEFAULT);
            Entry {
                space: entry.space,
                stretchy: self.stretchy.unwrap_or(entry.stretchy),
                symmetric: self.symmetric.unwrap_or(entry.symmetric),
                large: self.large.unwrap_or(entry.large),
                movable: self.movable.unwrap_or(entry.movable),
            }
        })
    }
}

/// How large the sign of an embellished operator should get.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Stretch {
    #[default]
    None,
    Across(f32),
    /// How far above and below the baseline.
    Down([f32; 2]),
}

/// What formulas know about the boxes in them.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Metrics {
    /// How far the content goes above and below the baseline, if that is not
    /// up to the size of the box.
    ink: Option<[f32; 2]>,
    /// How far it leans over what comes after it.
    lean: f32,
}

/// What the boxes in a formula are in.
#[derive(Clone, Copy)]
struct Around {
    width: f32,
    height: Option<f32>,
    rtl: bool,
}

/// A box in a formula that has yet to find its place.
struct Piece {
    fragment: Fragment,
    margin: Edges<f32>,
    /// The size of the margin box. The last two are from the baseline.
    width: f32,
    above: f32,
    below: f32,
    ink: [f32; 2],
    lean: f32,
}

/// Pieces of a formula around its baseline, with y pointing down.
#[derive(Default)]
struct Sheet {
    fragments: Vec<Fragment>,
    width: f32,
    above: f32,
    below: f32,
    ink: Option<[f32; 2]>,
    lean: f32,
}

impl Sheet {
    fn grow(&mut self, above: f32, below: f32) {
        (self.above, self.below) = (self.above.max(above), self.below.max(below));
    }

    /// Puts the baseline of a piece this far below that of the sheet.
    fn place(&mut self, mut piece: Piece, x: f32, y: f32) {
        self.grow(piece.above - y, piece.below + y);
        self.put(&mut piece, x, y);
        self.fragments.push(piece.fragment);
    }

    fn put(&self, piece: &mut Piece, x: f32, y: f32) {
        piece.fragment.shift([x + piece.margin.left, y - piece.above + piece.margin.top]);
    }

    fn draw(&mut self, mut fragment: Fragment, x: f32, y: f32) {
        fragment.shift([x, y]);
        self.fragments.push(fragment);
    }
}

fn piece_of_text(
    node: &BoxNode,
    text: &str,
    shaped: Arc<ShapedText>,
    metrics: FontMetrics,
    rtl: bool,
) -> Fragment {
    Fragment {
        scrolling: None,
        node: node.node,
        style: node.style.clone(),
        rect: Rect {
            x: 0.0,
            y: -metrics.ascent,
            width: shaped.width,
            height: metrics.ascent + metrics.descent,
        },
        border: Edges::default(),
        ends: [true; 2],
        content: FragmentContent::Text {
            text: text.into(),
            shaped,
            ascent: metrics.ascent,
            lines: None,
            rtl,
            origin: None,
        },
        children: Vec::new().into(),
        cut: None,
        breaking: None,
    }
}

/// The sign that a box is about, if it is an embellished operator.
fn core(node: &BoxNode) -> Option<&Rc<Operator>> {
    node.formula()?.core.as_ref()
}

impl Layout<'_> {
    fn constant(&self, style: &ComputedStyle, constant: MathConstant) -> f32 {
        self.shaper.math_constant(&style.font(), constant)
    }

    /// Reads a length from an attribute.
    fn written(&self, style: &ComputedStyle, value: &Written) -> Option<LengthPercentage> {
        let [width, height] = self.window;
        let units = |font: &_, unit| self.shaper.unit(font, unit);
        // There is no `calc()` in attributes.
        let value = value.as_deref().filter(|value| !value.contains('('))?;
        style.read_length(value, self.root_font_size, Viewport::screen(width, height), &units)
    }

    fn pixels(&self, style: &ComputedStyle, value: &Written) -> Option<f32> {
        self.written(style, value).filter(|length| !length.has_percentage()).map(|length| length.resolve(0.0))
    }

    /// The space around an operator.
    fn space(&self, operator: &Operator) -> [f32; 2] {
        let known = operator.entry().space.map(|space| space * operator.style.font_size);
        [0, 1].map(|side| {
            let written = self.written(&operator.style, &operator.space[side]);
            written.map_or(known[side], |space| space.resolve(known[side]))
        })
    }

    /// Lays out the content of a MathML element. `width` is that of its content
    /// box, if it is known already, and `around` that of what is around it.
    #[inline(never)]
    pub fn formula(
        &self,
        node: &BoxNode,
        formula: &Formula,
        width: Option<f32>,
        (around, height): (f32, Option<f32>),
    ) -> Contents {
        let stretch = self.stretch.take();
        let style = &node.style;
        let all = &formula.children;
        let basis = Around { width: around, height, rtl: style.rtl };
        let mut sheet = match &formula.kind {
            Kind::Row { is_root } => {
                let spaced = *is_root || formula.core.is_none();
                self.row(all, spaced, stretch, basis)
            }
            Kind::Text(text) => self.token(node, text, formula.core.as_deref(), stretch),
            Kind::Other => {
                let mut sheet = Sheet::default();
                let piece = self.piece(&all[0], Stretch::None, basis);
                (sheet.width, sheet.above, sheet.below) = (piece.width, piece.above, piece.below);
                sheet.place(piece, 0.0, 0.0);
                sheet
            }
            Kind::Space { height } => {
                let above = self.pixels(style, height).unwrap_or(0.0).max(0.0);
                Sheet { above, below: -above, ..Sheet::default() }
            }
            Kind::Fraction { bar } => self.fraction(style, all, bar, stretch, basis, width),
            Kind::Root => self.root_of(node, all, basis),
            Kind::Padded(padding) => self.padded(style, all, padding, stretch, basis),
            Kind::Scripts { pairs, before, divider } => {
                self.scripts(style, all, (pairs, *before, *divider), stretch, basis)
            }
            Kind::Limits { scripts, accents } => {
                let moves = style.math.compact && core(&all[0]).is_some_and(|core| core.entry().movable);
                match moves {
                    true => self.scripts(style, all, (&[*scripts], 1, None), stretch, basis),
                    false => self.limits(style, all, (*scripts, *accents), stretch, basis),
                }
            }
        };
        let own_width = sheet.width;
        let width = width.unwrap_or(own_width);
        let is_block = style.display == Display::Math;
        // The rest of a fraction is around its middle.
        let spare = match &formula.kind {
            Kind::Row { is_root: true } if is_block && node.node.is_some() && own_width <= width => {
                (width - own_width) / 2.0
            }
            Kind::Row { .. } if node.node.is_none() => match style.text_align.of_lines() {
                TextAlign::Center => (width - own_width) / 2.0,
                TextAlign::Right => width - own_width,
                TextAlign::End if !style.rtl => width - own_width,
                TextAlign::Start | TextAlign::Justify if style.rtl => width - own_width,
                _ => 0.0,
            },
            Kind::Limits { .. } => (width - own_width) / 2.0,
            _ if style.rtl => width - own_width,
            _ => 0.0,
        };
        for fragment in &mut sheet.fragments {
            if style.rtl {
                fragment.rect.x = own_width - fragment.rect.x - fragment.rect.width;
            }
            let is_bar = matches!(formula.kind, Kind::Fraction { .. });
            fragment.shift([if is_bar { 0.0 } else { spare }, sheet.above]);
        }
        let height = (sheet.above + sheet.below).max(0.0);
        let area = Rect { x: 0.0, y: 0.0, width, height };
        sheet.fragments.extend(formula.asides.iter().map(|node| placeholder(node, area, [0.0; 2])));
        Contents {
            fragments: sheet.fragments,
            height,
            first_baseline: Some(sheet.above),
            last_baseline: Some(sheet.above),
            formula: Metrics { ink: sheet.ink, lean: sheet.lean },
            // The width is known by now, not before.
            width: Some(own_width),
            ..Contents::default()
        }
    }

    /// The width of a formula by itself.
    pub fn formula_width(&self, node: &BoxNode, formula: &Formula, intrinsic: Intrinsic) -> f32 {
        let around = if intrinsic == Intrinsic::Min { 0.0 } else { 1e6 };
        let (before, cutting) = (self.measuring.replace(true), self.cutting.replace(false));
        let contents = self.formula(node, formula, None, (around, None));
        self.measuring.set(before);
        self.cutting.set(cutting);
        contents.width.unwrap_or(0.0)
    }

    fn piece(&self, node: &BoxNode, stretch: Stretch, around: Around) -> Piece {
        let Around { width, height, rtl } = around;
        self.stretch.set(stretch);
        let laid = self.block(node, Space::new(width, height, Sizing::ShrinkToFit, true));
        self.stretch.set(Stretch::None);
        let LaidOut { mut fragment, mut margin, first_baseline, formula, .. } = laid;
        let style = &node.style;
        let size = fragment.rect.height;
        let baseline = match style.display.is_table() {
            // Its middle is where the bars of fractions are.
            true => size / 2.0 + self.constant(style, MathConstant::AxisHeight),
            false => first_baseline.unwrap_or(size),
        };
        let [x, y] = relative_offset(style, width, height, rtl);
        // Everything gets mirrored in the end.
        fragment.shift([if rtl { -x } else { x }, y]);
        let [mut over, mut under] = formula.ink.unwrap_or([baseline, size - baseline]);
        if style.border_width.top > 0.0 {
            over = baseline;
        }
        if style.border_width.bottom > 0.0 {
            under = size - baseline;
        }
        let mut lean = formula.lean;
        if lean != 0.0 {
            lean += inset(style, width).right + margin.right;
        }
        if rtl {
            (margin.left, margin.right) = (margin.right, margin.left);
        }
        Piece {
            width: margin.left + fragment.rect.width + margin.right,
            above: margin.top + baseline,
            below: size - baseline + margin.bottom,
            ink: [over + margin.top, under + margin.bottom],
            lean,
            margin,
            fragment,
        }
    }

    /// Lays out the text of an element, or a sign as large as it should be.
    fn token(&self, node: &BoxNode, text: &str, core: Option<&Operator>, stretch: Stretch) -> Sheet {
        let style = &node.style;
        let font = style.font();
        let show = |found: Stretched, down: f32| {
            let Stretched { shaped, ink } = found;
            let mut width = shaped.width;
            if self.measuring.get()
                && let Some(letter) = core.and_then(Operator::letter)
                && !matches!(stretch, Stretch::Across(_))
            {
                width = self.shaper.widest_stretch(&font, (letter, style.rtl)).unwrap_or(width);
            }
            let (above, below) = (ink.above - down, ink.below + down);
            // As large as what is seen, so that nothing takes it for smaller.
            let metrics = FontMetrics { ascent: ink.above, descent: ink.below, ..self.shaper.metrics(&font) };
            let mut sheet =
                Sheet { width, above, below, ink: Some([above, below]), lean: ink.lean, ..Sheet::default() };
            sheet.draw(piece_of_text(node, text, shaped, metrics, style.rtl), 0.0, down);
            sheet
        };
        if let Some(operator) = core
            && let Some(letter) = operator.letter()
        {
            let entry = operator.entry();
            let grow = |growth, size| self.shaper.stretch(&font, (letter, style.rtl), growth, size);
            let axis = || self.constant(style, MathConstant::AxisHeight);
            let grown = match stretch {
                Stretch::Across(size) if entry.stretchy && operator.is_horizontal() => {
                    grow(Growth::Across, size).map(|found| (found, 0.0))
                }
                Stretch::Down(around) if entry.stretchy && !operator.is_horizontal() => {
                    let around = self.target(operator, around, axis());
                    grow(Growth::Down, around[0] + around[1]).map(|found| {
                        let own = found.ink.above - found.ink.below;
                        (found, (own - (around[0] - around[1])) / 2.0)
                    })
                }
                _ if !entry.stretchy && entry.large && !style.math.compact => {
                    let size = self.constant(style, MathConstant::DisplayOperatorMinHeight);
                    grow(Growth::Down, size).map(|found| {
                        let own = found.ink.above - found.ink.below;
                        let down = if entry.symmetric { own / 2.0 - axis() } else { 0.0 };
                        (found, down)
                    })
                }
                _ => None,
            };
            if let Some((found, down)) = grown {
                return show(found, down);
            }
        }
        // Letters know where their text goes.
        let rtl = (!text.chars().any(char::is_alphanumeric)).then_some(style.rtl);
        let shaped = self.shaper.shape_in(&font, text, rtl);
        let ink = self.shaper.ink(&font, &shaped);
        let mut sheet = Sheet {
            width: shaped.width,
            above: ink.above,
            below: ink.below,
            ink: Some([ink.above, ink.below]),
            lean: ink.lean,
            ..Sheet::default()
        };
        let metrics = self.shaper.metrics(&font);
        sheet.draw(piece_of_text(node, text, shaped, metrics, style.rtl), 0.0, 0.0);
        sheet
    }

    /// How far above and below the baseline a sign should go.
    fn target(&self, operator: &Operator, around: [f32; 2], axis: f32) -> [f32; 2] {
        let [mut above, mut below] = around;
        if operator.entry().symmetric {
            let half = (above - axis).max(below + axis);
            (above, below) = (half + axis, half - axis);
        }
        let style = &operator.style;
        let font = style.font();
        let whole = || {
            let shaped = self.shaper.shape_in(&font, &operator.sign, Some(style.rtl));
            let ink = self.shaper.ink(&font, &shaped);
            ink.above + ink.below
        };
        let limit = |value| self.written(style, value).map(|size| size.resolve(whole()));
        let least = limit(&operator.sizes[0]).unwrap_or_else(whole).max(0.0);
        let most = limit(&operator.sizes[1]).unwrap_or(f32::INFINITY).max(least);
        let size = above + below;
        let resized = |size: f32, to: f32| {
            let above = (above - axis).max(0.0) * to / size + axis;
            [above, to - above]
        };
        match size {
            _ if size <= 0.0 => [least / 2.0 + axis, least / 2.0 - axis],
            _ if size < least => resized(size, least),
            _ if most < size => resized(size, most),
            _ => [above, below],
        }
    }

    /// Lays out boxes next to each other.
    fn row(&self, nodes: &[Rc<BoxNode>], spaced: bool, stretch: Stretch, basis: Around) -> Sheet {
        let grows =
            |node: &BoxNode| core(node).is_some_and(|core| core.entry().stretchy && !core.is_horizontal());
        let mut pieces: Vec<Option<Piece>> = nodes
            .iter()
            .map(|node| match stretch {
                Stretch::None => (!grows(node)).then(|| self.piece(node, Stretch::None, basis)),
                _ => {
                    let own = if core(node).is_some() { stretch } else { Stretch::None };
                    Some(self.piece(node, own, basis))
                }
            })
            .collect();
        if pieces.iter().any(Option::is_none) {
            let tallest = |pieces: &[Option<Piece>]| {
                let all = pieces.iter().flatten().map(|piece| piece.ink);
                all.reduce(|most, own| [most[0].max(own[0]), most[1].max(own[1])])
            };
            let around = tallest(&pieces).unwrap_or_else(|| {
                let alone: Vec<_> =
                    nodes.iter().map(|node| Some(self.piece(node, Stretch::Down([0.0; 2]), basis))).collect();
                tallest(&alone).unwrap_or_default()
            });
            for (piece, node) in pieces.iter_mut().zip(nodes) {
                if piece.is_none() {
                    *piece = Some(self.piece(node, Stretch::Down(around), basis));
                }
            }
        }
        let mut sheet = Sheet { above: f32::NEG_INFINITY, below: f32::NEG_INFINITY, ..Sheet::default() };
        let (mut x, mut lean) = (0.0, 0.0);
        let mut ink = [f32::NEG_INFINITY; 2];
        for (piece, node) in pieces.into_iter().flatten().zip(nodes) {
            let core = core(node);
            let is_slanted = core.is_none() && piece.lean != 0.0;
            if !is_slanted {
                x += lean;
            }
            let space = core.filter(|_| spaced).map_or([0.0; 2], |core| self.space(core));
            x += space[0];
            lean = if is_slanted { piece.lean } else { 0.0 };
            ink = [ink[0].max(piece.ink[0]), ink[1].max(piece.ink[1])];
            let width = piece.width;
            sheet.place(piece, x, 0.0);
            x += width + space[1];
        }
        if nodes.is_empty() {
            return Sheet::default();
        }
        (sheet.width, sheet.lean, sheet.ink) = (x + lean, lean, Some(ink));
        sheet
    }
}
