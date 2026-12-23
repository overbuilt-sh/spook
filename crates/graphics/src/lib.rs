//! Drawing: a list of primitives in, pixels out.
//!
//! Nothing here knows about documents or layout. A GPU backend can later take
//! the same [`DisplayList`].

mod bitmap;
mod canvas;
mod display_list;
mod rasterizer;
mod shapes;

pub use bitmap::Bitmap;
pub use display_list::{DisplayItem, DisplayList, LineCap, LineJoin, Radii, Stroke};
pub use rasterizer::Rasterizer;
