//! <https://drafts.csswg.org/css-cascade/>

mod computed;
mod custom;
mod engine;
mod hints;

pub use computed::{ComputedStyle, Edges, FontRequest, FontUnits};
pub use custom::{has_references, is_valid};
pub use engine::{StyleEngine, StyleMap, Viewport};
