//! <https://drafts.csswg.org/css-cascade/>

mod computed;
mod engine;

pub use computed::{ComputedStyle, Edges};
pub use engine::{StyleEngine, StyleMap, Viewport};
