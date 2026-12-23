//! SVG shapes: <https://svgwg.org/svg2-draft/>
//!
//! Known gaps: gradients, patterns, text, clipping, masks, `<use>`, and style
//! sheets that target SVG elements.

mod path;
mod render;
mod transform;

pub use path::parse_path;
pub use render::render;
