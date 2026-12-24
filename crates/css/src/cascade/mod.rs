//! <https://drafts.csswg.org/css-cascade/>

mod computed;
mod counters;
mod custom;
mod custom_map;
mod engine;
mod hints;
mod mathml;
mod presentation;
mod styles;

pub use computed::{ComputedStyle, Edges, FontRequest, FontUnits, Outline, Parts, TableStyle};
pub use counters::CounterStyles;
pub(crate) use custom::Substitutions;
pub use custom::{has_references, is_valid};
pub use engine::{Owned, StyleEngine, Viewport};
pub use presentation::is_attribute;
pub use styles::{Changes, StyleInput, StyleMap, Styles};
