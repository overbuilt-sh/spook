//! Drawing: a list of primitives in, pixels out.
//!
//! Nothing here knows about documents or layout. A GPU backend can later take
//! the same [`DisplayList`].

mod animation;
mod bitmap;
mod brush;
mod canvas;
mod contents;
mod damage;
mod density;
mod display_list;
pub mod effects;
mod filler;
mod filter;
mod frames;
pub mod gamut;
mod gradient;
mod icon;
mod kept;
mod line;
mod live;
mod painted;
mod partial;
mod profile;
mod rasterizer;
mod scene;
mod shadow;
mod shapes;
pub mod stroke;
pub mod surface;
pub mod thick;
mod track;
mod trim;
pub mod vector;

pub use animation::{Animation, Contents};
pub use bitmap::{Bitmap, PICTURES};
pub use brush::{Brush, GradientShape, ShapeGradient, ShapePattern, Spread};
pub use display_list::{
    DisplayItem, DisplayList, LineCap, LineJoin, MaskLayer, Radii, Shift, Stroke, StrokeShape, TextRun,
    Tiling,
};
pub use gradient::{Gradient, GradientLine};
pub use live::{Live, Look, LookPart};
pub use rasterizer::Rasterizer;
pub use scene::{Moment, Scene, Snapshot};
pub use stroke::outline as stroke_outline;
pub use surface::Surface;
pub use track::Track;
