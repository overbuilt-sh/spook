//! Drawing: a list of primitives in, pixels out.
//!
//! Nothing here knows about documents or layout. A GPU backend can later take
//! the same [`DisplayList`].

mod display_list;
mod rasterizer;

pub use display_list::{DisplayItem, DisplayList, LineCap, LineJoin, Stroke};
pub use rasterizer::Rasterizer;
