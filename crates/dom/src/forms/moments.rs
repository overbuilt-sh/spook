//! Dates and times in form controls:
//! <https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#dates-and-times>

/// Days from the start of 1970 to a date in the Gregorian calendar.
pub fn days(year: i64, month: i64, day: i64) -> i64 {
    // Years start in March here, so that a leap day comes last.
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let of_era = year - era * 400;
    let of_year = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468
}

/// The year, month and day of such a number.
pub fn date_of(days: i64) -> (i64, i64, i64) {
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let of_era = shifted.rem_euclid(146_097);
    let year = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year + year / 4 - year / 100);
    let month = (5 * of_year + 2) / 153;
    let day = of_year - (153 * month + 2) / 5 + 1;
    let month = if month < 10 { month + 3 } else { month - 9 };
    (year + era * 400 + i64::from(month <= 2), month, day)
}

/// The Monday that the first week of a year starts with.
pub fn first_monday(year: i64) -> i64 {
    let fourth = days(year, 1, 4);
    fourth - (fourth + 3).rem_euclid(7)
}

/// A date or time as a number: milliseconds, or months for `month`.
pub fn moment(kind: &str, text: &str) -> Option<f64> {
    let digits = |s: &str, least: usize| -> Option<i64> {
        (s.len() >= least && s.len() <= 6 && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse().ok())?
    };
    let two = |s: &str, max: i64| digits(s, 2).filter(|n| s.len() == 2 && *n <= max);
    let month = |s: &str| {
        let (year, month) = s.split_once('-')?;
        Some((digits(year, 4).filter(|y| *y > 0)?, two(month, 12).filter(|m| *m > 0)?))
    };
    let date = |s: &str| {
        let (year, month, day) = super::date::parse(s)?;
        Some(days(year.into(), month.into(), day.into()))
    };
    let time = |s: &str| {
        let mut parts = s.split(':');
        let (hours, minutes) = (two(parts.next()?, 23)?, two(parts.next()?, 59)?);
        let millis = match parts.next() {
            None => 0,
            Some(seconds) => {
                let (whole, fraction) = seconds.split_once('.').unwrap_or((seconds, "0"));
                let places = fraction.len() as u32;
                let fraction = digits(fraction, 1).filter(|_| places <= 3)?;
                two(whole, 59)? * 1000 + fraction * 10_i64.pow(3 - places)
            }
        };
        parts.next().is_none().then_some((hours * 60 + minutes) * 60_000 + millis)
    };
    const DAY: f64 = 86_400_000.0;
    Some(match kind {
        "date" => date(text)? as f64 * DAY,
        "month" => {
            let (year, month) = month(text)?;
            ((year - 1970) * 12 + month - 1) as f64
        }
        "week" => {
            let (year, week) = text.split_once("-W")?;
            let (year, week) = (digits(year, 4).filter(|y| *y > 0)?, two(week, 53).filter(|w| *w > 0)?);
            let monday = first_monday(year) + (week - 1) * 7;
            (monday < first_monday(year + 1)).then_some(monday as f64 * DAY)?
        }
        "time" => time(text)? as f64,
        "datetime-local" => {
            let (day, clock) = text.split_once('T')?;
            date(day)? as f64 * DAY + time(clock)? as f64
        }
        _ => return None,
    })
}

/// The value of a control with such a number.
pub fn moment_text(kind: &str, value: f64) -> String {
    let clock = |millis: i64| {
        let (seconds, rest) = (millis / 1000, millis % 1000);
        let mut text = format!("{:02}:{:02}", seconds / 3600, seconds / 60 % 60);
        if seconds % 60 != 0 || rest != 0 {
            text.push_str(&format!(":{:02}", seconds % 60));
        }
        if rest != 0 {
            text.push_str(format!(".{rest:03}").trim_end_matches('0'));
        }
        text
    };
    const DAY: i64 = 86_400_000;
    // A clock wraps at midnight even for numbers outside the range of i64.
    if kind == "time" {
        return clock(value.floor().rem_euclid(DAY as f64) as i64);
    }
    let value = value.floor() as i64;
    let (year, month, day) = date_of(value.div_euclid(DAY));
    let date = format!("{year:04}-{month:02}-{day:02}");
    match kind {
        "date" => date,
        "month" => format!("{:04}-{:02}", 1970 + value.div_euclid(12), value.rem_euclid(12) + 1),
        "week" => {
            let day = value.div_euclid(DAY);
            let year =
                [year + 1, year, year - 1].into_iter().find(|y| first_monday(*y) <= day).unwrap_or(year);
            format!("{year:04}-W{:02}", (day - first_monday(year)) / 7 + 1)
        }
        _ => format!("{date}T{}", clock(value.rem_euclid(DAY))),
    }
}
