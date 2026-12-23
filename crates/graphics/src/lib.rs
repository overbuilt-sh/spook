//! Drawing: a list of primitives in, pixels out.
//!
//! Nothing here knows about documents or layout. A GPU backend can later take
//! the same [`DisplayList`].

mod bitmap;
mod canvas;
mod display_list;
mod filter;
mod gradient;
mod line;
mod rasterizer;
mod shadow;
mod shapes;
pub mod surface;
mod trim;

pub use bitmap::Bitmap;
pub use display_list::{
    DisplayItem, DisplayList, LineCap, LineJoin, MaskLayer, Radii, Stroke, TextRun, Tiling,
};
pub use gradient::{Gradient, GradientLine};
pub use rasterizer::Rasterizer;
pub use surface::Surface;
