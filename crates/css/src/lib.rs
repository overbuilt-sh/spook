//! CSS: syntax, selectors, the cascade and computed values.
//!
//! References: <https://drafts.csswg.org/css-syntax/>,
//! <https://drafts.csswg.org/selectors/>, <https://drafts.csswg.org/css-cascade/>
//!
//! Known gaps: containers, scopes and `::first-line`. Declarations and rules that
//! use them are dropped, as the specs require for anything unsupported.
//! Flow-relative properties assume horizontal text.

mod cascade;
mod cssom;
mod selectors;
mod syntax;
mod values;

pub use cascade::{
    ComputedStyle, CounterStyles, Edges, FontRequest, FontUnits, Outline, Parts, StyleEngine, StyleMap,
    TableStyle, Viewport,
};
pub use cssom::{
    DeclarationText, declaration_texts, font_style, is_property, media_matches, media_text, value_text,
};
pub use selectors::{SelectorList, Specificity, Tree as SelectorTree, parse_selector_list};
pub use syntax::{Import, Stylesheet, imports, parse_stylesheet, parse_stylesheet_at, supports};
pub use values::{
    Align, AspectRatio, BorderStyle, Clear, Color, Display, Distribute, FlexStyle, FlexWrap, Float,
    FontFamily, FontStyle, FontUnit, LengthPercentage, LineHeight, ListStyle, MouseCursor, Overflow,
    PointerEvents, Position, Size, TextAlign, TextStyle, UnicodeBidi, VerticalAlign, WhiteSpace, align,
    background, clamp, color_space, columns, content, decoration, filter, font, grid, image, shape, svg,
    text,
};
