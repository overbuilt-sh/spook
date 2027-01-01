//! Choosing dates and times for a page.

use super::{Theme, icon, icons};
use crate::ui::popup::Outcome;
use spook_engine::moments::{date_of, days, first_monday, moment, moment_text};
use spook_engine::{Picker, PickerKind};
use std::fmt::Write;

const DAY: f64 = 86_400_000.0;
const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const WEEKDAYS: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];

/// Days are counted from the first of 1970, and times in minutes.
#[derive(Clone, Debug, PartialEq)]
pub struct Calendar {
    kind: PickerKind,
    /// Where the keys are.
    day: i64,
    chosen: Option<i64>,
    time: Option<i64>,
    now: (i64, i64),
    limits: [Option<f64>; 2],
    can_clear: bool,
    has_half_days: bool,
    /// The first day of weeks, from Monday.
    week_start: i64,
    /// Whether it shows the months of a year.
    shows_year: bool,
}

fn name(kind: PickerKind) -> &'static str {
    match kind {
        PickerKind::Month => "month",
        PickerKind::Week => "week",
        PickerKind::Time => "time",
        PickerKind::DateAndTime => "datetime-local",
        PickerKind::Date | PickerKind::Color | PickerKind::Text => "date",
    }
}

/// 0 for Monday.
fn weekday(day: i64) -> i64 {
    (day + 3).rem_euclid(7)
}

fn days_in(year: i64, month: i64) -> i64 {
    let (next, after) = if month == 12 { (year + 1, 1) } else { (year, month + 1) };
    days(next, after, 1) - days(year, month, 1)
}

impl Calendar {
    /// `now` is the local time in seconds since 1970.
    pub fn new(picker: &Picker, now: i64) -> Self {
        let kind = picker.kind;
        let now = (now.div_euclid(86_400), now.rem_euclid(86_400) / 60);
        let number = moment(name(kind), &picker.value);
        let (mut chosen, mut time) = (None, None);
        if let Some(number) = number {
            match kind {
                PickerKind::Month => {
                    let months = number as i64;
                    chosen = Some(days(1970 + months.div_euclid(12), months.rem_euclid(12) + 1, 1));
                }
                PickerKind::Time => time = Some((number / 60_000.0) as i64),
                _ => chosen = Some((number / DAY).floor() as i64),
            }
            if kind == PickerKind::DateAndTime {
                time = Some((number.rem_euclid(DAY) / 60_000.0) as i64);
            }
        }
        let limits = picker.limits.each_ref().map(|limit| moment(name(kind), limit.as_deref()?));
        let mut calendar = Self {
            kind,
            day: chosen.unwrap_or(now.0),
            chosen,
            time,
            now,
            limits,
            can_clear: picker.can_clear,
            has_half_days: picker.has_half_days,
            week_start: i64::from(picker.week_start),
            shows_year: kind == PickerKind::Month,
        };
        // Nobody wants to go through years to where the first possible day is.
        if chosen.is_none() && !calendar.is_possible(calendar.day) {
            let first = limits[0].filter(|_| kind != PickerKind::Month && kind != PickerKind::Time);
            calendar.day = match first.map(|first| (first / DAY).floor() as i64) {
                Some(first) if first > calendar.day => first,
                _ => limits[1].map_or(calendar.day, |last| calendar.day_of(last)),
            };
        }
        calendar
    }

    fn day_of(&self, number: f64) -> i64 {
        match self.kind {
            PickerKind::Month => {
                let months = number as i64;
                days(1970 + months.div_euclid(12), months.rem_euclid(12) + 1, 1)
            }
            PickerKind::Time => self.day,
            _ => (number / DAY).floor() as i64,
        }
    }

    fn has_time(&self) -> bool {
        matches!(self.kind, PickerKind::Time | PickerKind::DateAndTime)
    }

    pub fn width(&self) -> f32 {
        match self.kind {
            PickerKind::Time => 214.0,
            PickerKind::DateAndTime => 454.0,
            _ => 244.0,
        }
    }

    /// The number of what a day stands for, as `moment` has it.
    fn number(&self, day: i64) -> f64 {
        match self.kind {
            PickerKind::Month => {
                let (year, month, _) = date_of(day);
                ((year - 1970) * 12 + month - 1) as f64
            }
            PickerKind::Week => (day - weekday(day)) as f64 * DAY,
            _ => day as f64 * DAY,
        }
    }

    /// Whether the page accepts something of this day.
    fn is_possible(&self, day: i64) -> bool {
        if self.kind == PickerKind::Time {
            return true;
        }
        let number = self.number(day);
        // The last moment of the day counts for the limit at the start.
        let end = if self.kind == PickerKind::DateAndTime { number + DAY - 1.0 } else { number };
        self.limits[0].is_none_or(|min| end >= min) && self.limits[1].is_none_or(|max| number <= max)
    }

    /// What goes into the control now.
    fn value(&self) -> Option<String> {
        let time = self.time.unwrap_or(self.now.1);
        let number = match self.kind {
            PickerKind::Time => self.time? as f64 * 60_000.0,
            PickerKind::DateAndTime => self.chosen? as f64 * DAY + time as f64 * 60_000.0,
            _ => self.number(self.chosen?),
        };
        Some(moment_text(name(self.kind), number))
    }

    fn give(&self, closes: bool) -> Outcome {
        Outcome { value: self.value(), closes }
    }

    fn choose(&mut self, day: i64) -> Outcome {
        if !self.is_possible(day) {
            return Outcome::default();
        }
        (self.day, self.chosen) = (day, Some(day));
        if self.kind == PickerKind::DateAndTime {
            self.time.get_or_insert(self.now.1);
        }
        self.give(self.kind != PickerKind::DateAndTime)
    }

    fn set_time(&mut self, time: i64) -> Outcome {
        self.time = Some(time.rem_euclid(24 * 60));
        if self.kind == PickerKind::DateAndTime {
            self.chosen.get_or_insert(self.day);
        }
        self.give(false)
    }

    /// Goes some months forth or back.
    fn turn(&mut self, by: i64) {
        let (year, month, day) = date_of(self.day);
        let months = year * 12 + month - 1 + by;
        let (year, month) = (months.div_euclid(12), months.rem_euclid(12) + 1);
        if (1..=9999).contains(&year) {
            self.day = days(year, month, day.min(days_in(year, month)));
        }
    }

    pub fn press(&mut self, id: &str) -> Outcome {
        let step = if self.shows_year { 12 } else { 1 };
        match id {
            "before" => self.turn(-step),
            "after" => self.turn(step),
            "title" => self.shows_year = !self.shows_year || self.kind == PickerKind::Month,
            "clear" => return Outcome { value: Some(String::new()), closes: true },
            "done" => return Outcome { value: None, closes: true },
            "now" if self.kind == PickerKind::Time => return self.set_time(self.now.1),
            "now" => {
                if self.has_time() {
                    self.time = Some(self.now.1);
                }
                return self.choose(self.now.0);
            }
            _ => {
                let Some((kind, number)) = id.split_once('-') else { return Outcome::default() };
                let Ok(number) = number.parse::<i64>() else { return Outcome::default() };
                let time = self.time.unwrap_or(self.now.1 / 60 * 60);
                match kind {
                    "day" => return self.choose(number),
                    "month" => {
                        let (year, _, day) = date_of(self.day);
                        let day = days(year, number, day.min(days_in(year, number)));
                        if self.kind == PickerKind::Month {
                            return self.choose(day);
                        }
                        (self.day, self.shows_year) = (day, false);
                    }
                    "hour" => return self.set_time(number * 60 + time % 60),
                    "minute" => return self.set_time(time / 60 * 60 + number),
                    _ => {}
                }
            }
        }
        Outcome::default()
    }

    pub fn key(&mut self, key: &str) -> Outcome {
        if key == "Enter" || key == " " {
            return match self.kind {
                PickerKind::Time => Outcome { value: None, closes: true },
                _ if self.shows_year && self.kind != PickerKind::Month => {
                    self.shows_year = false;
                    Outcome::default()
                }
                PickerKind::DateAndTime if self.chosen == Some(self.day) => {
                    Outcome { value: None, closes: true }
                }
                _ => self.choose(self.day),
            };
        }
        if self.kind == PickerKind::Time {
            let time = self.time.unwrap_or(self.now.1);
            return match key {
                "ArrowUp" => self.set_time(time - 1),
                "ArrowDown" => self.set_time(time + 1),
                "ArrowLeft" => self.set_time(time - 60),
                "ArrowRight" => self.set_time(time + 60),
                _ => Outcome::default(),
            };
        }
        match (key, self.shows_year) {
            ("ArrowLeft", false) => self.day -= 1,
            ("ArrowRight", false) => self.day += 1,
            ("ArrowUp", false) => self.day -= 7,
            ("ArrowDown", false) => self.day += 7,
            ("Home", false) => self.day -= (weekday(self.day) - self.week_start).rem_euclid(7),
            ("End", false) => self.day += 6 - (weekday(self.day) - self.week_start).rem_euclid(7),
            ("PageUp", false) => self.turn(-1),
            ("PageDown", false) => self.turn(1),
            ("ArrowLeft", true) => self.turn(-1),
            ("ArrowRight", true) => self.turn(1),
            ("ArrowUp", true) => self.turn(-3),
            ("ArrowDown", true) => self.turn(3),
            ("PageUp", true) => self.turn(-12),
            ("PageDown", true) => self.turn(12),
            _ => {}
        }
        self.day = self.day.clamp(days(1, 1, 1), days(9999, 12, 31));
        Outcome::default()
    }

    /// The element that the keys are on.
    pub fn focused(&self) -> String {
        match self.kind {
            PickerKind::Time => format!("hour-{}", self.time.unwrap_or(self.now.1) / 60),
            _ if self.shows_year => format!("month-{}", date_of(self.day).1),
            _ => format!("day-{}", self.day),
        }
    }

    pub fn html(&self, theme: Theme) -> String {
        const STYLE: &str = "\
            body{background:var(--pane)}\
            .all{display:flex;gap:14px;padding:10px}\
            .part{flex:1}\
            .head{height:28px;margin-bottom:6px}\
            .title{font-weight:600;padding:4px 7px;border-radius:7px}\
            .title.on:hover{background:var(--hover)}\
            .space{flex:1}\
            .days{display:grid;grid-template-columns:repeat(7,1fr);text-align:center}\
            .months{display:grid;grid-template-columns:repeat(3,1fr);gap:4px;text-align:center}\
            .times{display:grid;grid-template-columns:repeat(6,1fr);text-align:center}\
            .times.wide{grid-template-columns:repeat(4,1fr)}\
            .names{color:var(--dim);font-size:11px;margin-bottom:2px}\
            .cell{height:28px;line-height:28px;border-radius:8px}\
            .months .cell{height:44px;line-height:44px}\
            .cell:hover{background:var(--hover)}\
            .other{color:var(--dim)}\
            .off{color:var(--off)}\
            .off:hover{background:none}\
            .now{color:var(--accent);font-weight:600}\
            .at{box-shadow:inset 0 0 0 1.5px var(--accent)}\
            .week{background:var(--mark);border-radius:0}\
            .chosen,.chosen:hover{background:var(--accent);color:var(--on-accent);font-weight:600}\
            .foot{gap:8px;margin-top:8px}\
            .what{color:var(--dim);font-size:11px;line-height:16px;margin:4px 0 2px}";
        let mut html = theme.head(STYLE) + "<div class=all>";
        if self.kind != PickerKind::Time {
            html += "<div class=part>";
            self.write_days(&mut html);
            html += "</div>";
        }
        if self.has_time() {
            html += "<div class=part>";
            self.write_times(&mut html);
            html += "</div>";
        }
        html += "</div>";
        html
    }

    fn write_days(&self, html: &mut String) {
        let (year, month, _) = date_of(self.day);
        let title = match self.shows_year {
            true => year.to_string(),
            false => format!("{} {year}", MONTHS[month as usize - 1]),
        };
        let what = if self.shows_year { "year" } else { "month" };
        let class = if self.kind == PickerKind::Month { "" } else { " on" };
        let _ = write!(
            html,
            "<div class='row head'><div class='title{class}' id=title role=button aria-live=polite>{title}</div>\
             <div class=space></div>\
             <div class=icon id=before role=button aria-label='Previous {what}'>{}</div>\
             <div class=icon id=after role=button aria-label='Next {what}'>{}</div></div>",
            icon(icons::BACK),
            icon(icons::FORWARD)
        );
        if self.shows_year {
            self.write_months(html, year, month);
        } else {
            self.write_month(html, year, month);
        }
        let now = match self.kind {
            PickerKind::Month => "This Month",
            PickerKind::Week => "This Week",
            PickerKind::DateAndTime => "Now",
            _ => "Today",
        };
        *html += "<div class='row foot'>";
        if self.is_possible(self.now.0) {
            let _ = write!(html, "<div class=button id=now role=button>{now}</div>");
        }
        *html += "<div class=space></div>";
        if self.can_clear {
            *html += "<div class=button id=clear role=button>Clear</div>";
        }
        *html += "</div>";
    }

    fn write_month(&self, html: &mut String, year: i64, month: i64) {
        *html += "<div class='days names' aria-hidden=true>";
        for index in 0..7 {
            let name = WEEKDAYS[(self.week_start + index).rem_euclid(7) as usize];
            let _ = write!(html, "<div>{}</div>", &name[..2]);
        }
        *html += "</div><div class=days role=grid>";
        let first = days(year, month, 1);
        let start = first - (weekday(first) - self.week_start).rem_euclid(7);
        for day in start..start + 42 {
            let (own_year, own_month, number) = date_of(day);
            let is_week = self.kind == PickerKind::Week;
            let same_week = |other: i64| other - weekday(other) == day - weekday(day);
            let is_chosen = self.chosen.is_some_and(|c| c == day || (is_week && same_week(c)));
            let mut class = String::from("cell");
            for (is_so, name) in [
                (own_month != month, " other"),
                (!self.is_possible(day), " off"),
                (day == self.now.0, " now"),
                (is_week && !is_chosen && same_week(self.day), " week"),
                (is_chosen, " chosen"),
                (day == self.day && !is_chosen && !is_week, " at"),
            ] {
                if is_so {
                    class += name;
                }
            }
            let _ = write!(
                html,
                "<div class='{class}' id=day-{day} role=gridcell aria-selected={is_chosen} aria-disabled={} \
                 aria-label='{} {number} {} {own_year}'>{number}</div>",
                !self.is_possible(day),
                WEEKDAYS[weekday(day) as usize],
                MONTHS[own_month as usize - 1],
            );
        }
        *html += "</div>";
        if self.kind == PickerKind::Week {
            let monday = self.day - weekday(self.day);
            // A week belongs to the year that its Thursday is in.
            let week_year = date_of(monday + 3).0;
            let week = (monday - first_monday(week_year)) / 7 + 1;
            let _ = write!(html, "<div class=what>Week {week}, {week_year}</div>");
        }
    }

    fn write_months(&self, html: &mut String, year: i64, month: i64) {
        *html += "<div class=months role=grid>";
        for (index, name) in (1..).zip(MONTHS) {
            let day = days(year, index, 1);
            let is_in = |day: i64| {
                let (y, m, _) = date_of(day);
                (y, m) == (year, index)
            };
            let is_chosen = self.chosen.is_some_and(is_in);
            let is_possible = self.kind != PickerKind::Month || self.is_possible(day);
            let mut class = String::from("cell");
            for (is_so, name) in [
                (!is_possible, " off"),
                (is_in(self.now.0), " now"),
                (is_chosen, " chosen"),
                (index == month && !is_chosen, " at"),
            ] {
                if is_so {
                    class += name;
                }
            }
            let _ = write!(
                html,
                "<div class='{class}' id=month-{index} role=gridcell aria-selected={is_chosen} \
                 aria-disabled={} aria-label='{name} {year}'>{}</div>",
                !is_possible,
                &name[..3]
            );
        }
        *html += "</div>";
    }

    fn hour_text(&self, hour: i64) -> String {
        if !self.has_half_days {
            return format!("{hour:02}");
        }
        let half = if hour < 12 { "AM" } else { "PM" };
        format!("{} {half}", if hour % 12 == 0 { 12 } else { hour % 12 })
    }

    fn write_times(&self, html: &mut String) {
        let shown = match self.time {
            Some(time) if self.has_half_days => {
                let half = if time < 12 * 60 { "AM" } else { "PM" };
                let hour = if time / 60 % 12 == 0 { 12 } else { time / 60 % 12 };
                format!("{hour}:{:02} {half}", time % 60)
            }
            Some(time) => format!("{:02}:{:02}", time / 60, time % 60),
            None => "Time".to_owned(),
        };
        let wide = if self.has_half_days { " wide" } else { "" };
        let _ = write!(
            html,
            "<div class='row head'><div class=title aria-live=polite>{shown}</div></div>\
             <div class=what>Hour</div><div class='times{wide}' role=grid aria-label=Hour>"
        );
        let chosen = self.time.map(|time| (time / 60, time % 60));
        let cell = |html: &mut String, kind: &str, number: i64, is_chosen: bool, text: &str| {
            let class = if is_chosen { "cell chosen" } else { "cell" };
            let _ = write!(
                html,
                "<div class='{class}' id={kind}-{number} role=gridcell aria-selected={is_chosen}>{text}</div>"
            );
        };
        for hour in 0..24 {
            cell(html, "hour", hour, chosen.is_some_and(|(h, _)| h == hour), &self.hour_text(hour));
        }
        *html += "</div><div class=what>Minute</div><div class=times role=grid aria-label=Minute>";
        for minute in (0..60).step_by(5) {
            cell(html, "minute", minute, chosen.is_some_and(|(_, m)| m == minute), &format!("{minute:02}"));
        }
        *html += "</div><div class='row foot'>";
        if self.kind == PickerKind::Time {
            *html += "<div class=button id=now role=button>Now</div>";
            if self.can_clear {
                *html += "<div class=button id=clear role=button>Clear</div>";
            }
        }
        *html += "<div class=space></div><div class='button main' id=done role=button>Done</div></div>";
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn calendar(kind: PickerKind, value: &str, limits: [Option<&str>; 2]) -> Calendar {
        let picker = Picker {
            kind,
            value: value.to_owned(),
            limits: limits.map(|limit| limit.map(str::to_owned)),
            can_clear: true,
            has_half_days: false,
            week_start: 0,
            offers: Vec::new(),
        };
        // 24 December 2026, 10:30
        Calendar::new(&picker, days(2026, 12, 24) * 86_400 + 37_800)
    }

    #[test]
    fn days_are_chosen_with_keys_and_mouse() {
        let mut dates = calendar(PickerKind::Date, "", [None, None]);
        dates.key("ArrowDown");
        dates.key("ArrowDown");
        let given = dates.key("Enter");
        assert_eq!((given.value.as_deref(), given.closes), (Some("2027-01-07"), true));
        dates.press("before");
        assert!(dates.html(Theme::Light).contains("December 2026"));
        let id = format!("day-{}", days(2026, 12, 31));
        assert_eq!(dates.press(&id).value.as_deref(), Some("2026-12-31"));
        dates.press("before");
        assert_eq!(date_of(dates.day), (2026, 11, 30));
    }

    #[test]
    fn limits_keep_days_from_being_chosen() {
        let mut dates = calendar(PickerKind::Date, "", [Some("2027-02-03"), None]);
        assert_eq!(date_of(dates.day), (2027, 2, 3));
        dates.key("ArrowLeft");
        assert_eq!(dates.key("Enter"), Outcome::default());
        let mut months = calendar(PickerKind::Month, "2020-05", [None, Some("2020-06")]);
        assert_eq!(months.press("month-7"), Outcome::default());
        assert_eq!(months.press("month-6").value.as_deref(), Some("2020-06"));
    }

    #[test]
    fn weeks_and_times_have_their_own_values() {
        let mut weeks = calendar(PickerKind::Week, "", [None, None]);
        assert!(weeks.html(Theme::Dark).contains("Week 52, 2026"));
        assert_eq!(weeks.key("Enter").value.as_deref(), Some("2026-W52"));
        let mut time = calendar(PickerKind::Time, "", [None, None]);
        assert_eq!(time.press("hour-7").value.as_deref(), Some("07:00"));
        let given = time.press("minute-45");
        assert_eq!((given.value.as_deref(), given.closes), (Some("07:45"), false));
        let mut both = calendar(PickerKind::DateAndTime, "2026-01-05T08:15", [None, None]);
        assert_eq!(both.press("hour-9").value.as_deref(), Some("2026-01-05T09:15"));
        let id = format!("day-{}", days(2026, 1, 6));
        assert_eq!(both.press(&id).value.as_deref(), Some("2026-01-06T09:15"));
    }
}
