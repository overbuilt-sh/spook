//! The knowledge and algorithms behind `Intl`, apart from its objects, which
//! are in `builtins/intl`.
//!
//! What languages, numbers and dates look like comes from a table of our own,
//! see [`data`]. What needs elaborate algorithms comes from the ICU4X crates.

pub mod collate;
pub mod data;
pub mod decimal;
pub mod list;
pub mod locale;
pub mod number;
pub mod plural;
pub mod zone;

use std::rc::Rc;

use crate::value::Value;
use locale::Locale;

/// The internal slots of an object of `Intl`.
#[derive(Debug)]
pub struct Object {
    pub service: Service,
    /// The function that `format` or `compare` gave.
    pub bound: Option<Value>,
}

impl From<Service> for Object {
    fn from(service: Service) -> Self {
        Self { service, bound: None }
    }
}

#[derive(Debug)]
pub enum Service {
    Locale(Rc<Locale>),
    Collator(Rc<collate::Collator>),
    NumberFormat(Rc<number::NumberFormat>),
    ListFormat(Rc<list::ListFormat>),
    PluralRules(Rc<plural::PluralRules>),
}

/// What there is to know about the host, and what `toLocaleString` uses unless
/// it is told otherwise. All of it is empty until something needs it.
#[derive(Debug, Default)]
pub struct Defaults {
    pub locale: Option<Rc<str>>,
    pub collator: Option<Rc<collate::Collator>>,
    pub number_format: Option<Rc<number::NumberFormat>>,
}

/// The values that an option can have.
pub trait Choice: Copy + PartialEq + 'static {
    const ALL: &'static [Self];

    fn name(self) -> &'static str;
}

/// Makes an enumeration for an option from the texts that scripts use.
macro_rules! choices {
    ($($(#[$doc:meta])* $name:ident { $($variant:ident = $text:literal),* $(,)? })*) => {
        $(
            $(#[$doc])*
            #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
            pub enum $name { $($variant,)* }

            impl $crate::intl::Choice for $name {
                const ALL: &'static [Self] = &[$(Self::$variant,)*];

                fn name(self) -> &'static str {
                    match self { $(Self::$variant => $text,)* }
                }
            }
        )*
    };
}
pub(crate) use choices;

/// The units that `NumberFormat` supports, apart from combinations with "-per-".
pub const UNITS: &[&str] = &[
    "acre",
    "bit",
    "byte",
    "celsius",
    "centimeter",
    "day",
    "degree",
    "fahrenheit",
    "fluid-ounce",
    "foot",
    "gallon",
    "gigabit",
    "gigabyte",
    "gram",
    "hectare",
    "hour",
    "inch",
    "kilobit",
    "kilobyte",
    "kilogram",
    "kilometer",
    "liter",
    "megabit",
    "megabyte",
    "meter",
    "microsecond",
    "mile",
    "mile-scandinavian",
    "milliliter",
    "millimeter",
    "millisecond",
    "minute",
    "month",
    "nanosecond",
    "ounce",
    "percent",
    "petabyte",
    "pound",
    "second",
    "stone",
    "terabit",
    "terabyte",
    "week",
    "yard",
    "year",
];
