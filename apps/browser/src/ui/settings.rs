//! The page for what the user can choose.

use super::{Html, Theme, icon, icons, library::LIST};
use crate::browser::Field;
use crate::commands::Command;
use crate::powers::{Power, Said};
use crate::settings::{Appearance, Settings};
use spook_engine::SiteData;

/// More sites than this have to be searched for.
const MOST: usize = 100;
/// Fewer than this are easy to look through.
const MANY: usize = 10;

pub struct Look<'a> {
    pub settings: &'a Settings,
    pub is_private: bool,
    /// What sites may do.
    pub permissions: &'a Said,
    /// Where downloads go.
    pub directory: &'a str,
    pub query: &'a str,
    /// What sites have stored, once that is known.
    pub sites: Option<&'a [SiteData]>,
}

const STYLE: &str = "\
    .group{border:1px solid var(--line);border-radius:12px;padding:2px 16px}\
    .set{min-height:52px;gap:16px}\
    .set + .set{border-top:1px solid var(--line)}\
    .name{flex:1;min-width:0;padding:9px 0}\
    .name div{font-size:12px;line-height:16px;color:var(--dim);white-space:normal}\
    .choices{background:var(--field);border-radius:9px;padding:2px;flex:none}\
    .choice{height:24px;line-height:24px;padding:0 12px;border-radius:7px;color:var(--soft)}\
    .choice:hover{color:var(--text)}\
    .choice.on{background:var(--active);color:var(--text);box-shadow:0 0 0 1px var(--active-line)}\
    .switch{width:38px;height:22px;border-radius:11px;background:var(--off);position:relative;flex:none}\
    .switch.on{background:var(--accent)}\
    .knob{position:absolute;left:2px;top:2px;width:18px;height:18px;border-radius:9px;background:white}\
    .on .knob{left:18px}\
    .home{width:250px;flex:0 1 250px;min-width:0}\
    .button svg{width:14px;height:14px;color:var(--dim)}\
    .menu{display:flex;align-items:center;gap:6px;padding-right:8px}\
    .page .search{margin-left:0;max-width:none}\
    .tools{margin:8px 0}\
    .list{margin:8px 16px}\
    .list .item .icon{visibility:visible;color:var(--dim)}\
    .about{color:var(--dim);font-size:12px;margin-top:26px;white-space:normal}";

impl Html {
    /// A row with a name, a line about it, and then its controls.
    fn setting(&mut self, name: &str, about: &str) -> &mut Self {
        self.add("<div class='row set'><div class=name>").add(name);
        if !about.is_empty() {
            self.add("<div class=cut>").say(about).end();
        }
        self.end()
    }
}

/// Whether there are enough sites for a search.
pub fn has_search(sites: &[SiteData]) -> bool {
    sites.len() > MANY
}

/// How much something is, for people.
fn size(bytes: u64) -> String {
    match bytes {
        0..1000 => format!("{bytes} bytes"),
        1000..1_000_000 => format!("{} KB", bytes / 1000),
        _ => format!("{:.1} MB", bytes as f64 / 1e6),
    }
}

fn stored(SiteData { cookies, bytes, .. }: &SiteData) -> String {
    let cookies = match cookies {
        0 => String::new(),
        1 => "1 cookie".to_owned(),
        count => format!("{count} cookies"),
    };
    let data = if *bytes > 0 { size(*bytes) } else { String::new() };
    let between = if cookies.is_empty() || data.is_empty() { "" } else { ", " };
    format!("{cookies}{between}{data}")
}

pub fn html(out: &mut Html, theme: Theme, look: &Look) {
    let Look { settings, permissions, is_private, directory, query, sites } = look;
    out.add(&theme.head(&format!("{}{LIST}{STYLE}", super::PAGE)));
    out.add("<div class=page><h1>Settings</h1><h2>General</h2><div class=group>");

    out.setting("Appearance", "").add("<div class='row choices' role=radiogroup aria-label=Appearance>");
    for choice in Appearance::ALL {
        let is_chosen = choice == settings.appearance;
        let class = if is_chosen { "choice on" } else { "choice" };
        out.start(class, &format!("role=radio aria-checked={is_chosen}"), Command::Appearance(choice))
            .add(choice.label())
            .end();
    }
    out.end().end();

    out.setting("Tabs", "").add("<div class='row choices' role=radiogroup aria-label=Tabs>");
    for (label, is_column) in [("Along the top", false), ("At the side", true)] {
        let is_chosen = is_column == settings.has_column;
        let class = if is_chosen { "choice on" } else { "choice" };
        let more = format!("role=radio aria-checked={is_chosen}");
        out.start(class, &more, Command::Column(Some(is_column))).add(label).end();
    }
    out.end().end();

    out.setting("Search with", "For words that are typed in the address field.");
    out.start("button menu", "aria-haspopup=menu", Command::EngineMenu).say(settings.engine.name());
    out.add(&icon(icons::DOWN)).end().end();

    out.setting("New tabs open", "").add("<div class=home>");
    out.field(Field::Home, settings.home.as_deref().unwrap_or_default(), "Spook’s start page").end().end();

    let class = if settings.shows_bookmarks { "switch on" } else { "switch" };
    out.setting("Bookmarks bar", "");
    let more = format!("role=switch aria-label='Bookmarks bar' aria-checked={}", settings.shows_bookmarks);
    out.start(class, &more, Command::ToggleBookmarks).add("<div class=knob></div>").end().end();

    out.setting("Downloads go to", directory);
    if settings.downloads.is_some() {
        out.button("Reset", "", Command::ResetDirectory);
    }
    out.button("Change…", "", Command::ChooseDirectory).end().end();

    out.add("<h2>Privacy</h2><div class=group>");
    out.setting("History", "The pages that you visited, on this computer only.");
    out.button("Clear…", "", Command::ClearMenu).end();
    let about = if *is_private {
        "What sites stored in private windows. It is gone once those are closed."
    } else {
        "Cookies and other data. Without them, sites do not know you anymore."
    };
    out.setting("Data of sites", about);
    let sites = sites.unwrap_or_default();
    if sites.is_empty() {
        out.add("<div class=hint>Nothing is stored</div>");
    } else {
        out.button("Clear all…", "", Command::ClearSitesMenu);
    }
    out.end().end();
    if !sites.is_empty() {
        write_sites(out, sites, query);
    }
    write_permissions(out, permissions);
    out.add("<div class=about>Spook ").add(env!("CARGO_PKG_VERSION"));
    out.add(" is an experiment. Please do not trust it with passwords that matter to you yet.</div></div>");
}

/// What the user said when sites asked for something.
fn write_permissions(out: &mut Html, permissions: &Said) {
    if permissions.is_empty() {
        return;
    }
    out.add("<h2>Permissions</h2><div class=list>");
    for (site, given) in permissions {
        let told = |(name, may): (&String, &bool)| {
            let power = Power::ALL.into_iter().find(|power| power.name() == name);
            let what = match power {
                Some(power) => power.verb(),
                None => name,
            };
            format!("{} {what}", if *may { "can" } else { "cannot" })
        };
        let told: Vec<String> = given.iter().map(told).collect();
        out.add("<div class='row item'><div class='title cut'>").say(site);
        out.add("</div><div class='site cut'>").say(&told.join(", ")).end();
        out.icon(icons::CROSS, "Forget", Command::ForgetPermissions(site.clone())).end();
    }
    out.end();
}

fn write_sites(out: &mut Html, sites: &[SiteData], query: &str) {
    let words = query.trim().to_lowercase();
    let found: Vec<&SiteData> = sites.iter().filter(|site| site.site.contains(&words)).collect();
    if has_search(sites) {
        out.add("<div class='row tools'><div class=search>");
        out.field(Field::Sites, query, "Search in sites").end().end();
    }
    out.add("<div class=list>");
    for site in found.iter().take(MOST) {
        out.add("<div class='row item'><div class='title cut'>").say(&site.site);
        out.add("</div><div class='site cut'>").say(&stored(site)).end();
        out.icon(icons::CROSS, "Remove", Command::ForgetSite(Some(site.site.clone()))).end();
    }
    let rest = found.len().saturating_sub(MOST);
    if found.is_empty() {
        out.add("<div class=none>Nothing was found.</div>");
    } else if rest > 0 {
        out.add(&format!("<div class=none>There are {rest} more. Search to find them.</div>"));
    }
    out.end();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_stored_is_told_in_words() {
        let told = |cookies, bytes| stored(&SiteData { site: String::new(), cookies, bytes });
        assert_eq!(told(1, 0), "1 cookie");
        assert_eq!(told(3, 999), "3 cookies, 999 bytes");
        assert_eq!(told(0, 2_340_000), "2.3 MB");
    }
}
