//! Time zones of the IANA database.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use super::data;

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

/// Names by their lowercase form.
type Names = BTreeMap<String, Rc<Name>>;

thread_local! {
    static NAMES: RefCell<Option<Rc<Names>>> = const { RefCell::new(None) };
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
        let primary = if matches!(primary, "Etc/UTC" | "Etc/GMT" | "GMT") { "UTC" } else { primary };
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
