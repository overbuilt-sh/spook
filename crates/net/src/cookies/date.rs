//! <https://httpwg.org/http-extensions/draft-ietf-httpbis-rfc6265bis.html#name-dates>

use std::time::{Duration, SystemTime};

/// Up to `most` digits at the start, after which anything else may come.
fn number(text: &str, least: usize, most: usize) -> Option<i64> {
    let end = text.bytes().take_while(u8::is_ascii_digit).count();
    (least..=most).contains(&end).then(|| text[..end].parse().ok())?
}

fn time(token: &str) -> Option<[i64; 3]> {
    let mut parts = token.splitn(3, ':');
    // Only the seconds can have something after them.
    let mut whole = || parts.next().filter(|p| p.bytes().all(|b| b.is_ascii_digit()));
    let (hour, minute) = (whole()?, whole()?);
    Some([number(hour, 1, 2)?, number(minute, 1, 2)?, number(parts.next()?, 1, 2)?])
}

fn month(token: &str) -> Option<i64> {
    const NAMES: &str = "janfebmaraprmayjunjulaugsepoctnovdec";
    let at = NAMES.find(&token.get(..3)?.to_ascii_lowercase())?;
    (at % 3 == 0).then_some(at as i64 / 3 + 1)
}

pub fn parse(text: &str) -> Option<SystemTime> {
    let is_delimiter = |c: char| matches!(c, '\t' | ' '..='/' | ';'..='@' | '['..='`' | '{'..='~');
    let (mut clock, mut day, mut named, mut year) = (None, None, None, None);
    for token in text.split(is_delimiter).filter(|t| !t.is_empty()) {
        if clock.is_none() && time(token).is_some() {
            clock = time(token);
        } else if day.is_none() && number(token, 1, 2).is_some() {
            day = number(token, 1, 2);
        } else if named.is_none() && month(token).is_some() {
            named = month(token);
        } else if year.is_none() {
            year = number(token, 2, 4);
        }
    }
    let ([hour, minute, second], day, month, year) = (clock?, day?, named?, year?);
    let year = match year {
        70..=99 => year + 1900,
        0..=69 => year + 2000,
        _ => year,
    };
    let is_leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let length = match month {
        2 => 28 + i64::from(is_leap),
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    if !(1..=length).contains(&day) || year < 1601 || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    // Days since 1970, with years that start in March.
    let (y, m) = if month > 2 { (year, month - 3) } else { (year - 1, month + 9) };
    let days = y * 365 + y / 4 - y / 100 + y / 400 + (m * 153 + 2) / 5 + day - 1 - 719_468;
    let seconds = days * 86400 + hour * 3600 + minute * 60 + second;
    Some(SystemTime::UNIX_EPOCH + Duration::from_secs(seconds.max(0) as u64))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_are_read() {
        let seconds = |text| parse(text).map(|t| t.duration_since(SystemTime::UNIX_EPOCH).unwrap().as_secs());
        assert_eq!(seconds("Wed, 21 Oct 2015 07:28:00 GMT"), Some(1_445_412_480));
        assert_eq!(seconds("Wednesday, 21-Oct-15 07:28:00 GMT"), Some(1_445_412_480));
        assert_eq!(seconds("Thu, 29 Feb 2024 00:00:00 GMT"), Some(1_709_164_800));
        assert_eq!(seconds("Wed, 29 Feb 2023 00:00:00 GMT"), None);
        assert_eq!(seconds("nonsense"), None);
    }
}
