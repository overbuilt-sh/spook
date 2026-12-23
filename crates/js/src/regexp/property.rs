//! `\p{...}`: which names JavaScript allows, and what they stand for.

use std::ops::RangeInclusive;

use icu_properties::props::{GeneralCategory, GeneralCategoryGroup, Script};
use icu_properties::script::ScriptWithExtensions;
use icu_properties::{CodePointMapData, CodePointSetData, PropertyParser};

use super::set::CharSet;

/// The characters with a property, for the text inside `\p{}`.
pub fn lookup(text: &str) -> Option<CharSet> {
    match text.split_once('=') {
        Some(("General_Category" | "gc", value)) => category(value),
        Some(("Script" | "sc", value)) => {
            let script = PropertyParser::<Script>::new().get_strict(value)?;
            Some(collect(CodePointMapData::<Script>::new().iter_ranges_for_value(script)))
        }
        Some(("Script_Extensions" | "scx", value)) => {
            let script = PropertyParser::<Script>::new().get_strict(value)?;
            Some(collect(ScriptWithExtensions::new().get_script_extensions_ranges(script)))
        }
        Some(_) => None,
        None => binary(text).or_else(|| category(text)),
    }
}

/// The characters with a property that is either there or not.
pub fn binary(name: &str) -> Option<CharSet> {
    Some(match name {
        "Any" => CharSet::all(),
        "ASCII" => CharSet::from_ranges([(0, 0x7F)]),
        "Assigned" => category("Unassigned")?.complement(),
        // The tables only know another short name for this one.
        "space" => binary("White_Space")?,
        _ => collect(CodePointSetData::new_for_ecma262(name.as_bytes())?.iter_ranges()),
    })
}

fn category(name: &str) -> Option<CharSet> {
    let group = PropertyParser::<GeneralCategoryGroup>::new().get_strict(name)?;
    Some(collect(CodePointMapData::<GeneralCategory>::new().iter_ranges_for_group(group)))
}

fn collect(ranges: impl Iterator<Item = RangeInclusive<u32>>) -> CharSet {
    CharSet::from_ranges(ranges.map(RangeInclusive::into_inner))
}
