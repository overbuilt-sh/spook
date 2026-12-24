//! <https://drafts.csswg.org/css-cascade/>

mod computed;
mod counters;
mod custom;
mod custom_map;
mod effects;
mod engine;
mod hints;
mod mathml;
mod mix;
mod pages;
mod presentation;
mod registered;
mod styles;
mod typed;
mod zoom;

pub use computed::{ComputedStyle, Edges, FontRequest, FontUnits, Outline, Parts, TableStyle};
pub use counters::CounterStyles;
pub(crate) use custom::Substitutions;
pub use custom::{has_references, is_valid};
pub use effects::{Effect, Effects, Keyframe};
pub use engine::{Owned, PARTS, StyleEngine, Viewport};
pub use mix::Mixed;
pub use pages::PageStyle;
pub use presentation::is_attribute;
pub use registered::Registration;
pub(crate) use registered::{Definition, property_rule};
pub use styles::{Changes, Moving, StyleInput, StyleMap, Styles};
pub(crate) use typed::resolved;
