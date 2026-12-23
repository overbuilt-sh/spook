//! Time zones of the IANA database.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use super::data;
use super::zone_rules::{Offset, Rules};

/// A name of a time zone.
#[derive(Debug, PartialEq)]
pub struct Name {
    /// The name as it is written in the database.
    pub identifier: String,
    /// The current name of the zone, which other names stand for.
    pub primary: String,
    /// What the zone is called in our tables.
    pub key: String,
}

/// A time zone, by its name or by its distance from UTC.
#[derive(Clone, Debug)]
pub enum Zone {
    Named(Rc<Name>, Rc<Rules>),
    /// Minutes ahead of UTC.
    Fixed(i32),
}

impl Zone {
    /// Finds what a script or the host asks for.
    pub fn parse(text: &str) -> Option<Self> {
        if text.starts_with(['+', '-']) {
            return parse_offset(text).map(Self::Fixed);
        }
        let name = find(text)?;
        let rules = RULES.with_borrow_mut(|cache| {
            if let Some(rules) = cache.get(&name.identifier) {
                return Some(Rc::clone(rules));
            }
            let rules = Rc::new(Rules::parse(jiff_tzdb::get(&name.identifier)?.1)?);
            cache.insert(name.identifier.clone(), Rc::clone(&rules));
            Some(rules)
        });
        Some(Self::Named(name, rules?))
    }

    /// The offset at a time in milliseconds since the Unix epoch.
    pub fn offset(&self, time: f64) -> Offset {
        self.offset_at((time / 1000.0).floor() as i64)
    }

    /// The offset at a time in seconds since the Unix epoch.
    pub fn offset_at(&self, time: i64) -> Offset {
        match self {
            Self::Named(_, rules) => rules.at(time),
            Self::Fixed(minutes) => Offset { seconds: minutes * 60, is_daylight: false },
        }
    }

    /// The name, or an offset such as "+01:00".
    pub fn identifier(&self) -> String {
        match self {
            Self::Named(name, _) => name.identifier.clone(),
            Self::Fixed(minutes) => {
                let sign = if *minutes < 0 { '-' } else { '+' };
                format!("{sign}{:02}:{:02}", minutes.abs() / 60, minutes.abs() % 60)
            }
        }
    }
}

/// Reads offsets such as "+01", "+0130" and "+01:30".
fn parse_offset(text: &str) -> Option<i32> {
    let (sign, digits) = text.split_at_checked(1)?;
    let (hours, minutes) = match digits.len() {
        2 => (digits, "00"),
        4 => digits.split_at_checked(2)?,
        5 => digits.split_once(':')?,
        _ => return None,
    };
    let number = |text: &str, limit: i32| -> Option<i32> {
        let is_number = text.len() == 2 && text.bytes().all(|b| b.is_ascii_digit());
        text.parse().ok().filter(|number| is_number && *number < limit)
    };
    let total = number(hours, 24)? * 60 + number(minutes, 60)?;
    Some(if sign == "-" { -total } else { total })
}

/// Names by their lowercase form.
type Names = BTreeMap<String, Rc<Name>>;

thread_local! {
    static NAMES: RefCell<Option<Rc<Names>>> = const { RefCell::new(None) };
    static RULES: RefCell<BTreeMap<String, Rc<Rules>>> = const { RefCell::new(BTreeMap::new()) };
}

fn names() -> Rc<Names> {
    NAMES.with_borrow_mut(|names| Rc::clone(names.get_or_insert_with(|| Rc::new(read_names()))))
}

fn read_names() -> Names {
    let supplement = data::supplement();
    let mut keys = BTreeMap::new();
    for (key, aliases) in supplement.with_prefix("zone/") {
        aliases.split(' ').for_each(|alias| {
            keys.insert(alias, key);
        });
    }
    let available =
        jiff_tzdb::available().filter(|name| *name != "Factory" && !name.starts_with("posixrules"));
    let read = available.map(|name| {
        let key = keys.get(name).copied().unwrap_or(name);
        let primary = supplement.get(&format!("zone-iana/{key}")).unwrap_or(key);
        let is_utc = matches!(primary, "Etc/UTC" | "Etc/GMT" | "GMT");
        let (key, primary) = if is_utc { ("Etc/UTC", "UTC") } else { (key, primary) };
        let name = Name { identifier: name.to_owned(), primary: primary.to_owned(), key: key.to_owned() };
        (name.identifier.to_lowercase(), Rc::new(name))
    });
    read.collect()
}

/// Finds a zone by any of its names, in any case.
pub fn find(name: &str) -> Option<Rc<Name>> {
    names().get(&name.to_ascii_lowercase()).cloned()
}

/// The primary names of all zones, in order.
pub fn all() -> Vec<String> {
    let mut all: Vec<String> =
        names().values().filter(|n| n.identifier == n.primary).map(|n| n.primary.clone()).collect();
    all.sort_unstable();
    all
}

/// The primary names of the zones in a region, in order.
pub fn in_region(region: &str) -> Vec<String> {
    let supplement = data::supplement();
    let zones = supplement.with_prefix("zone-region/").filter(|(_, r)| *r == region);
    let mut all: Vec<String> = zones.filter_map(|(zone, _)| Some(find(zone)?.primary.clone())).collect();
    all.sort_unstable();
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offsets_are_zones() {
        let read = |text: &str| Zone::parse(text).map(|zone| zone.identifier());
        assert_eq!(read("+0130").as_deref(), Some("+01:30"));
        assert_eq!(read("-00").as_deref(), Some("+00:00"));
        assert_eq!(read("europe/kiev").as_deref(), Some("Europe/Kiev"));
        assert!(
            ["+1", "+24", "+01:60", "+01:30:00", "+01:3", "\u{2212}01"]
                .iter()
                .all(|text| read(text).is_none())
        );
    }

    #[test]
    fn zones_have_one_primary_name() {
        assert_eq!(find("asia/CALCUTTA").unwrap().primary, "Asia/Kolkata");
        assert_eq!(find("Etc/GMT").unwrap().primary, "UTC");
        assert_eq!(find("Atlantic/Reykjavik").unwrap().primary, "Atlantic/Reykjavik");
        assert_eq!(find("Nowhere"), None);
        assert_eq!(in_region("DE"), ["Europe/Berlin", "Europe/Busingen"]);
        // Every name leads to a zone with that name.
        for name in names().values() {
            assert_eq!(find(&name.primary).unwrap().identifier, name.primary);
        }
    }
}
