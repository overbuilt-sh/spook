//! SVG elements: where they are, and how they are drawn.
//!
//! References: <https://svgwg.org/svg2-draft/>,
//! <https://drafts.fxtf.org/css-masking/>
//!
//! Known gaps: vertical text, elements in other documents that `<use>` and
//! the like refer to, and `shape-rendering`.

mod clip;
mod filter;
mod fragment;
mod hits;
mod markers;
mod matrix;
mod measure;
mod paint;
mod path;
mod queries;
mod scene;
mod servers;
mod shapes;
pub mod smil;
mod text;

pub use clip::{Clip, clip_element, mask_element, shape_outline};
pub use filter::push_filters;
pub use fragment::Fragment;
pub use hits::hit;
pub use matrix::{IDENTITY, Matrix, invert, multiply, place};
pub use measure::{Area, Track, bounds, transform_area, union};
pub use paint::draw;
pub use path::{normalized, parse_path, segment_at};
pub use queries::{Letter, Placed, outermost};
pub use scene::{Host, Scene, Side, View, fit, href, view_box};
pub use text::{Piece, TextLayout};
