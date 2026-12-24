//! The pages for the history and the bookmarks.

use super::{Html, Theme, icon, icons, tile};
use crate::bookmarks::{Bookmark, Bookmarks};
use crate::browser::Field;
use crate::commands::Command;
use crate::history::{Seen, marked, short};
use crate::ui::Screen;

const DAY: i64 = 24 * 60 * 60;

pub const LIST: &str = "\
    .item{height:36px;padding:0 10px;margin:0 -10px;border-radius:8px;gap:12px}\
    .item:hover{background:var(--hover)}\
    .item b{font-weight:650}\
    .item .icon{width:24px;height:24px;visibility:hidden}\
    .item:hover .icon{visibility:visible}\
    .item .icon:hover{background:var(--down)}\
    .time{width:42px;flex:none;color:var(--dim);font-size:12px}\
    .title{flex:0 1 auto}\
    .site{flex:1 1 0;color:var(--dim);font-size:12px}\
    .none{padding:48px 0;text-align:center;color:var(--dim)}";

/// The day that a time is on: its number, and the seconds since it began.
fn day(time: u64, offset: i64) -> (i64, i64) {
    let local = i64::try_from(time).unwrap_or(0) + offset;
    (local.div_euclid(DAY), local.rem_euclid(DAY))
}

/// What a day is called, seen from today.
pub fn name_of_day(day: i64, today: i64) -> String {
    const DAYS: [&str; 7] = ["Thursday", "Friday", "Saturday", "Sunday", "Monday", "Tuesday", "Wednesday"];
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
    match today - day {
        0 => return "Today".into(),
        1 => return "Yesterday".into(),
        _ => {}
    }
    let (year, month, date) = civil(day);
    let weekday = DAYS[day.rem_euclid(7) as usize];
    let year = if year == civil(today).0 { String::new() } else { format!(" {year}") };
    format!("{weekday}, {date} {}{year}", MONTHS[month - 1])
}

/// The year, month and date of a day since 1970.
/// <https://howardhinnant.github.io/date_algorithms.html#civil_from_days>
fn civil(day: i64) -> (i64, usize, i64) {
    let day = day + 719_468;
    let era = day.div_euclid(146_097);
    let of_era = day.rem_euclid(146_097);
    let year = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year + year / 4 - year / 100);
    let shifted = (5 * of_year + 2) / 153;
    let month = if shifted < 10 { shifted + 3 } else { shifted - 9 };
    (year + era * 400 + i64::from(month <= 2), month as usize, of_year - (153 * shifted + 2) / 5 + 1)
}

pub struct HistoryLook<'a> {
    pub query: &'a str,
    pub words: &'a [String],
    pub found: &'a [Seen],
    /// Whether there are more.
    pub has_more: bool,
    pub now: u64,
    /// Of the local time from UTC, in seconds.
    pub offset: i64,
}

pub fn history(out: &mut Html, theme: Theme, look: &HistoryLook) {
    let HistoryLook { query, words, found, has_more, now, offset } = look;
    out.add(&theme.head(&format!("{}{LIST}", super::PAGE)));
    out.add("<div class=page><div class='row top'><h1>History</h1><div class=search>");
    out.field(Field::History, query, "Search in history").add("</div>");
    out.button("Import…", "", Command::ImportHistory);
    out.button("Clear…", "", Command::ClearMenu).end();
    let (today, _) = day(*now, *offset);
    let mut last = None;
    for seen in *found {
        let (day, second) = day(seen.last, *offset);
        if last.replace(day) != Some(day) {
            out.add("<h2>").say(&name_of_day(day, today)).add("</h2>");
        }
        let time = format!("{:02}:{:02}", second / 3600, second / 60 % 60);
        out.start("row item", "role=link", Command::Go(seen.url.clone()));
        out.add(&format!("<div class=time>{time}</div>{}", tile(None, Some(&seen.url), &seen.title)));
        let title = if seen.title.is_empty() { short(&seen.url) } else { &seen.title };
        out.add("<div class='title cut'>").add(&marked(title, words));
        out.add("</div><div class='site cut'>").add(&marked(short(&seen.url), words)).end();
        out.icon(icons::CROSS, "Remove", Command::Forget(seen.url.to_string())).end();
    }
    if found.is_empty() {
        let text = if query.is_empty() {
            "Pages that you visit show up here. Those from another browser can be imported from its file."
        } else {
            "Nothing was found."
        };
        out.add(&format!("<div class=none>{text}</div>"));
    }
    if *has_more {
        out.add("<div class=more>").button("Show more", "", Command::MoreHistory).end();
    }
    out.end();
}

pub fn bookmarks(out: &mut Html, theme: Theme, all: &Bookmarks, query: &str, words: &[String]) {
    const OWN: &str = "\
        .item .icon.edit{visibility:hidden}\
        .item:hover .icon.edit{visibility:visible}\
        .folder{color:var(--dim);flex:none}";
    out.add(&theme.head(&format!("{}{LIST}{OWN}", super::PAGE)));
    out.add("<div class=page><div class='row top'><h1>Bookmarks</h1><div class=search>");
    out.field(Field::Bookmarks, query, "Search in bookmarks").add("</div>");
    out.button("New folder", "", Command::NewFolder);
    out.button("Import…", "", Command::ImportBookmarks);
    if !all.list.is_empty() {
        out.button("Export…", "", Command::ExportBookmarks);
    }
    out.end().add("<div class=list>");
    let found: Vec<(usize, &Bookmark)> = if words.is_empty() {
        all.walk()
    } else {
        all.suggest(words, usize::MAX).into_iter().map(|one| (0, one)).collect()
    };
    for (depth, one) in &found {
        let indent = format!("style='margin-left:{}px'", *depth as f32 * 24.0 - 10.0);
        match one.url() {
            Some(url) => {
                out.start("row item", &format!("role=link {indent}"), Command::Go(url.clone())).add(&tile(
                    None,
                    Some(url),
                    &one.title,
                ));
                out.add("<div class='title cut'>").add(&marked(one.name(), words));
                out.add("</div><div class='site cut'>").add(&marked(short(url), words)).end();
            }
            None => {
                out.start("row item", &indent, Command::EditBookmark(one.id));
                out.add(&format!("<div class=folder>{}</div>", icon(icons::FOLDER)));
                out.add("<div class='title cut'>").say(one.name()).add("</div><div class=site></div>");
            }
        }
        out.icon(icons::DOTS, "More", Command::BookmarkMenu(one.id)).end();
    }
    if found.is_empty() {
        let text = if words.is_empty() {
            "Keep a page here with the star in the address field, or import a file from another browser."
        } else {
            "Nothing was found."
        };
        out.add(&format!("<div class=none>{text}</div>"));
    }
    out.end().end();
}

/// The bar below the address, for the bookmarks that are in no folder.
pub fn bar(out: &mut Html, theme: Theme, all: &Bookmarks) {
    const STYLE: &str = "\
        body{background:var(--pane)}\
        .bar{height:32px;padding:0 6px;gap:2px;overflow:hidden}\
        .one{height:26px;padding:0 8px;border-radius:7px;gap:7px;max-width:170px;box-sizing:border-box;\
             color:var(--soft);font-size:12px;flex:none}\
        .one:hover,.one.down{background:var(--hover);color:var(--text)}\
        .folder{color:var(--dim);flex:none}\
        .empty{color:var(--dim);font-size:12px;padding:0 8px}";
    out.add(&theme.head(STYLE)).add("<div class='row bar'>");
    // More than this never fit.
    for one in all.list.iter().take(60) {
        let command = match one.url() {
            Some(url) => Command::Go(url.clone()),
            None => Command::FolderMenu(one.id),
        };
        out.start("row one", "", command);
        match one.url() {
            Some(url) => out.add(&tile(None, Some(url), &one.title)),
            None => out.add(&format!("<div class=folder>{}</div>", icon(icons::FOLDER))),
        };
        out.add("<div class=cut>").say(one.name()).end().end();
    }
    if all.list.is_empty() {
        out.add("<div class=empty>Your bookmarks go here.</div>");
        out.start("row one", "", Command::Screen(Screen::Bookmarks)).add("Import some").end();
    }
    out.end();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days_have_names() {
        // The 24th of December 2026.
        let today = 20_811;
        assert_eq!(name_of_day(today, today), "Today");
        assert_eq!(name_of_day(today - 1, today), "Yesterday");
        assert_eq!(name_of_day(today - 2, today), "Tuesday, 22 December");
        assert_eq!(name_of_day(today - 366, today), "Tuesday, 23 December 2025");
        assert_eq!(name_of_day(0, today), "Thursday, 1 January 1970");
        assert_eq!(day(20_811 * 86_400 - 60, 7200), (today, 7140));
    }
}
