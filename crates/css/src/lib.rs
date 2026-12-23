//! CSS: syntax, selectors, the cascade and computed values.
//!
//! References: <https://drafts.csswg.org/css-syntax/>,
//! <https://drafts.csswg.org/selectors/>, <https://drafts.csswg.org/css-cascade/>
//!
//! Known gaps: layers, containers, nesting, `:has()`, dynamic pseudo-classes and
//! pseudo-element boxes. Declarations and rules that use them are dropped, as
//! the specs require for anything unsupported. Flow-relative properties assume
//! horizontal left-to-right text.

mod cascade;
mod selectors;
mod syntax;
mod values;

pub use cascade::{ComputedStyle, Edges, FontRequest, FontUnits, StyleEngine, StyleMap, Viewport};
pub use selectors::{SelectorList, Specificity, parse_selector_list};
pub use syntax::{Stylesheet, parse_stylesheet};
pub use values::{
    Align, BorderStyle, Clear, Color, Display, Distribute, FlexStyle, FlexWrap, Float, FontFamily, FontStyle,
    LengthPercentage, LineHeight, ListStyle, Overflow, Position, Size, TextAlign, VerticalAlign, WhiteSpace,
    grid,
};
