//! The order in which people write dates and times in numbers, for hosts that
//! have fields for them.

use super::calendar::Calendar;
use super::data::Section;
use super::locale;
use super::number::Symbols;
use super::pattern::{Item, Patterns, Skeleton};

/// A piece of a date in numbers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Piece {
    /// The letter of a field in the patterns of CLDR. Hours are `h` for clocks
    /// with 12 of them and `H` for the others.
    Field(char),
    Between(String),
}

/// How a language writes some fields, such as `yMd`, in the Gregorian calendar.
/// `j` stands for the hours as people there count them.
pub fn written(tag: &str, fields: &str) -> Vec<Piece> {
    let wanted = locale::canonicalize(tag);
    let data = locale::data_locale(&locale::default_locale(tag));
    let hours = wanted.map(|wanted| locale::hour_letters(&wanted)).unwrap_or_default();
    let is_half_day = hours.first().is_some_and(|letter| matches!(letter, 'h' | 'K'));
    let letter = if is_half_day { 'h' } else { 'H' };
    let section = Section::open(Calendar::new("gregory").section, &data);
    let names = Section::open("fields", &data);
    let symbols = Symbols::new(&data, "latn");
    let patterns = Patterns::new(&section, &names, symbols.get("decimal"), false);
    let fields = fields.chars().map(|field| (if field == 'j' { letter } else { field }, 1));
    let items = patterns.best(&Skeleton::new(fields)).into_iter();
    let pieces = items.filter_map(|item| match item {
        // Marks for the direction of text would only get in the way.
        Item::Literal(text) => {
            let text: String =
                text.chars().filter(|c| !matches!(c, '\u{200e}' | '\u{200f}' | '\u{61c}')).collect();
            (!text.is_empty()).then_some(Piece::Between(text))
        }
        Item::Field('K', _) => Some(Piece::Field('h')),
        Item::Field('k', _) => Some(Piece::Field('H')),
        Item::Field('L', _) => Some(Piece::Field('M')),
        Item::Field('b' | 'B', _) => Some(Piece::Field('a')),
        Item::Field(field, _) => Some(Piece::Field(field)),
    });
    pieces.collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(tag: &str, fields: &str) -> String {
        let pieces = written(tag, fields).into_iter();
        let pieces = pieces.map(|piece| match piece {
            Piece::Field(field) => field.to_string(),
            Piece::Between(text) => text.replace(['\u{202f}', '\u{a0}'], " "),
        });
        pieces.collect()
    }

    #[test]
    fn languages_have_their_own_order() {
        assert_eq!(text("en-US", "yMd"), "M/d/y");
        assert_eq!(text("en-GB", "yMd"), "d/M/y");
        assert_eq!(text("de", "yMd"), "d.M.y");
        assert_eq!(text("en-US", "jm"), "h:m a");
        assert_eq!(text("de-DE", "jms"), "H:m:s");
        assert_eq!(text("nonsense!", "yMd"), "M/d/y");
    }
}
