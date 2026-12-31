//! Style sheets for scripts: <https://drafts.csswg.org/cssom/#css-style-sheets>
//!
//! The engine loads and applies style sheets without any of this. Once a
//! script asks for one, both share a [`ScriptSheet`], and after the script has
//! changed that, the engine applies it instead of what was loaded.

mod adopted;
mod feature_values;
mod lists;
mod rule;
mod shared;
mod sheet;

pub use adopted::{adopted, set_adopted};
pub use feature_values::{FONT_FEATURE_VALUES_MAP, FONT_FEATURE_VALUES_RULE};
pub use lists::{Items, MEDIA_LIST, RULE_LIST, SHEET_LIST, sheet_list};
pub use rule::*;
pub use shared::{ImportedSheet, Rule as SheetRule, ScriptSheet};
pub use sheet::{SHEET, STYLE_SHEET, is_disabled, of_element, of_module, set_disabled};
