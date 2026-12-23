//! What people call time zones.
//!
//! Zones with the same clocks share names, such as "Central European Time".
//! These belong to metazones, which a zone can enter and leave.

use std::rc::Rc;

use super::data::{self, Section};
use super::locale;
use super::number::Symbols;
use super::zone::{Name, Zone, in_region};

/// How to write a time zone: "GMT+1", "CET" or "Germany Time", each short or long.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Style {
    Offset,
    Specific,
    Generic,
}

/// Half a year in milliseconds. Zones with daylight saving time have it once in that time.
const HALF_YEAR: f64 = 184.0 * 86_400_000.0;

pub struct Names<'a> {
    pub locale: &'a str,
    pub symbols: &'a Symbols,
    section: Rc<Section>,
}

impl<'a> Names<'a> {
    pub fn new(locale: &'a str, symbols: &'a Symbols) -> Self {
        Self { locale, symbols, section: Section::open("zones", locale) }
    }

    /// The name of a zone at a time in milliseconds since the Unix epoch.
    pub fn get(&self, zone: &Zone, time: f64, style: Style, is_long: bool) -> String {
        let offset = zone.offset(time);
        let width = if is_long { "long" } else { "short" };
        let name = match zone {
            Zone::Fixed(0) if style != Style::Offset => {
                self.section.get(&format!("metazone/GMT/{width}/standard")).map(str::to_owned)
            }
            Zone::Fixed(_) => None,
            Zone::Named(name, _) => match style {
                Style::Offset => None,
                Style::Specific => {
                    let kind = if offset.is_daylight { "daylight" } else { "standard" };
                    self.shared_name(name, time, width, kind).map(str::to_owned)
                }
                Style::Generic => self.generic(zone, name, time, width).or_else(|| self.location(name)),
            },
        };
        name.unwrap_or_else(|| self.offset(offset.seconds, is_long))
    }

    /// The distance from UTC in the way of the locale, such as "GMT+01:00".
    fn offset(&self, seconds: i32, is_long: bool) -> String {
        let formats = self.section.get("hourFormat").unwrap_or("+HH:mm;-HH:mm");
        let (ahead, behind) = formats.split_once(';').unwrap_or((formats, formats));
        let format = if seconds < 0 { behind } else { ahead };
        let total = seconds.unsigned_abs();
        let (hours, minutes, rest) = (total / 3600, total / 60 % 60, total % 60);
        // The hours are followed by a separator and the minutes.
        let (before, after) = format.split_once('H').unwrap_or((format, "H:mm"));
        let separator = after.trim_start_matches('H').split('m').next().unwrap_or(":");
        let mut text = before.to_owned();
        text += &if is_long { format!("{hours:02}") } else { hours.to_string() };
        if is_long || minutes > 0 || rest > 0 {
            text += &format!("{separator}{minutes:02}");
        }
        if rest > 0 {
            text += &format!("{separator}{rest:02}");
        }
        let format = self.section.get("gmtFormat").unwrap_or("GMT{0}");
        format.replace("{0}", &self.symbols.localize(&text))
    }

    /// The name of the zone, or of the metazone that it is in.
    fn shared_name(&self, zone: &Name, time: f64, width: &str, kind: &str) -> Option<&str> {
        let own = self.section.get(&format!("zone/{}/{width}/{kind}", zone.key));
        own.or_else(|| {
            let metazone = metazone(&zone.key, time)?;
            self.section.get(&format!("metazone/{metazone}/{width}/{kind}"))
        })
    }

    /// A name that is good all year round.
    fn generic(&self, zone: &Zone, name: &Name, time: f64, width: &str) -> Option<String> {
        if let Some(own) = self.section.get(&format!("zone/{}/{width}/generic", name.key)) {
            return Some(own.to_owned());
        }
        // Without daylight saving time, the name for standard time is good and precise.
        let has_daylight =
            [time - HALF_YEAR, time, time + HALF_YEAR].iter().any(|t| zone.offset(*t).is_daylight);
        let standard = if has_daylight { None } else { self.shared_name(name, time, width, "standard") };
        let shared = self.shared_name(name, time, width, "generic");
        if standard.is_some() && standard != shared {
            return standard.map(str::to_owned);
        }
        let shared = shared?;
        // The name means the most important zone of the reader's country, so others need more.
        let metazone = metazone(&name.key, time)?;
        let supplement = data::supplement();
        let mut tag = locale::canonicalize(self.locale)?;
        locale::maximize(&mut tag);
        let region = tag.tag.id.region.map_or_else(|| "001".to_owned(), |region| region.to_string());
        let main = supplement.get(&format!("metazone-in/{metazone}/{region}"));
        let main = main.or_else(|| supplement.get(&format!("metazone-in/{metazone}/001")))?;
        let is_same = main == name.key
            || Zone::parse(main).is_some_and(|main| main.offset(time).seconds == zone.offset(time).seconds);
        if is_same {
            return Some(shared.to_owned());
        }
        // It may be the most important one of its own country.
        let own = supplement.get(&format!("zone-region/{}", name.key));
        let own = own
            .filter(|region| supplement.get(&format!("metazone-in/{metazone}/{region}")) == Some(&name.key));
        let place = own.and_then(|region| self.region(region)).unwrap_or_else(|| self.city(name));
        let format = self.section.get("fallbackFormat").unwrap_or("{1} ({0})");
        Some(format.replace("{1}", shared).replace("{0}", &place))
    }

    /// Such as "Germany Time". Some zones are not at a place.
    fn location(&self, zone: &Name) -> Option<String> {
        data::supplement().get(&format!("zone-region/{}", zone.key))?;
        let format = self.section.get("regionFormat").unwrap_or("{0}");
        Some(format.replace("{0}", &self.place(zone)))
    }

    /// The country of a zone if that has no other, or the city.
    fn place(&self, zone: &Name) -> String {
        let supplement = data::supplement();
        if let Some(region) = supplement.get(&format!("zone-region/{}", zone.key)) {
            let is_main = supplement.get(&format!("primary-zone/{region}")) == Some(&zone.key);
            if (is_main || in_region(region).len() == 1)
                && let Some(name) = self.region(region)
            {
                return name;
            }
        }
        self.city(zone)
    }

    fn region(&self, region: &str) -> Option<String> {
        Section::open("names", self.locale).get(&format!("region/{region}")).map(str::to_owned)
    }

    fn city(&self, zone: &Name) -> String {
        let city = self.section.get(&format!("zone/{}/exemplarCity", zone.key));
        city.map_or_else(|| zone.key.rsplit('/').next().unwrap_or_default().replace('_', " "), str::to_owned)
    }
}

fn metazone(key: &str, time: f64) -> Option<String> {
    let supplement = data::supplement();
    let uses = supplement.get(&format!("metazones/{key}"))?;
    // The moments are written like "1996-10-27T01:00", so that their order is that of text.
    let (days, rest) = ((time / 86_400_000.0).floor() as i64, time.rem_euclid(86_400_000.0) as i64 / 60_000);
    let (year, month, day) = super::zone_rules::date_of(days);
    let now = format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}", rest / 60, rest % 60);
    let is_early = year < 1000;
    uses.split(' ').find_map(|period| {
        let mut fields = period.split('|');
        let (from, to, metazone) = (fields.next()?, fields.next()?, fields.next()?);
        let has_begun = from.is_empty() || (!is_early && *from <= *now);
        let has_ended = !to.is_empty() && !is_early && *to <= *now;
        (has_begun && !has_ended).then(|| metazone.to_owned())
    })
}
