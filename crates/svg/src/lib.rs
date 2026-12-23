//! SVG shapes: <https://svgwg.org/svg2-draft/>
//!
//! Known gaps: gradients, patterns, text, masks, `<use>`, clipping relative to the
//! size of a shape, and style
//! sheets that target SVG elements.

mod path;
mod render;
mod transform;

pub use path::parse_path;
pub use render::{clip_outline, mask, render};
