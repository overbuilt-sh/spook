//! <https://drafts.csswg.org/css-cascade/>

mod computed;
mod counters;
mod custom;
mod engine;
mod hints;
mod presentation;

pub use computed::{ComputedStyle, Edges, FontRequest, FontUnits, Outline, Parts, TableStyle};
pub use counters::CounterStyles;
pub(crate) use custom::Substitutions;
pub use custom::{has_references, is_valid};
pub use engine::{StyleEngine, StyleMap, Viewport};
