//! CSS: syntax, selectors, the cascade and computed values.
//!
//! References: <https://drafts.csswg.org/css-syntax/>,
//! <https://drafts.csswg.org/selectors/>, <https://drafts.csswg.org/css-cascade/>
//!
//! Known gaps: containers, scopes, nesting, `:has()`, dynamic pseudo-classes and
//! `::first-line`. Declarations and rules that use them are dropped, as the
//! specs require for anything unsupported. Flow-relative properties assume
//! horizontal left-to-right text.

mod cascade;
mod selectors;
mod syntax;
mod values;

pub use cascade::{
    ComputedStyle, CounterStyles, Edges, FontRequest, FontUnits, Outline, Parts, StyleEngine, StyleMap,
    TableStyle, Viewport,
};
pub use selectors::{SelectorList, Specificity, parse_selector_list};
pub use syntax::{Import, Stylesheet, imports, parse_stylesheet, parse_stylesheet_at};
pub use values::{
    Align, AspectRatio, BorderStyle, Clear, Color, Display, Distribute, FlexStyle, FlexWrap, Float,
    FontFamily, FontStyle, FontUnit, LengthPercentage, LineHeight, ListStyle, Overflow, Position, Size,
    TextAlign, TextStyle, VerticalAlign, WhiteSpace, background, clamp, color_space, content, grid, image,
    shape, text,
};
