//! The page for what the user can choose, and the views that it leads to: what
//! sites have stored, and what they may do.

use super::{Html, Screen, Theme, escape, icon, icons, styles, tile};
use crate::browser::Field;
use crate::commands::Command;
use crate::downloads::size;
use crate::powers::{Power, Said};
use crate::settings::{Appearance, Settings};
use spook_engine::{SiteData, Url};
use std::path::is_separator;

/// More sites than this have to be searched for.
const MOST: usize = 100;

pub struct Look<'a> {
    pub settings: &'a Settings,
    pub is_private: bool,
    /// What sites may do.
    pub permissions: &'a Said,
    /// Where downloads go.
    pub directory: &'a str,
    /// Which sites are looked for in a view.
    pub query: &'a str,
    /// What sites have stored, once that is known.
    pub sites: Option<&'a [SiteData]>,
}

impl Html {
    /// Starts a row with a name, for its control.
    fn setting(&mut self, name: &str) -> &mut Self {
        self.add("<div class='row set'><div class=name>").add(name).end()
    }

    fn rule(&mut self) -> &mut Self {
        self.add("<div class=rule></div>")
    }

    /// Several of which one is chosen.
    fn choices<const N: usize>(&mut self, name: &str, all: [(&str, bool, Command); N]) -> &mut Self {
        self.add(&format!("<div class='row choices' role=radiogroup aria-label='{name}'>"));
        for (label, is_chosen, command) in all {
            let class = if is_chosen { "choice on" } else { "choice" };
            self.start(class, &format!("role=radio aria-checked={is_chosen}"), command).add(label).end();
        }
        self.end()
    }

    fn switch(&mut self, name: &str, is_on: bool, command: Command) -> &mut Self {
        let class = if is_on { "switch on" } else { "switch" };
        let more = format!("role=switch aria-label='{name}' aria-checked={is_on}");
        self.start(class, &more, command).add("<div class=knob></div>").end()
    }

    /// A row that leads to a view of its own.
    fn leads(&mut self, name: &str, value: &str, screen: Screen) -> &mut Self {
        self.start("row set goes", "role=link", Command::Screen(screen));
        self.add("<div class=name>").add(name).add("</div><div class='value cut'>").say(value).end();
        self.add(&icon(icons::FORWARD)).end()
    }
}

fn count(sites: usize) -> String {
    match sites {
        0 => "None".to_owned(),
        1 => "1 site".to_owned(),
        _ => format!("{sites} sites"),
    }
}

/// What all sites have stored, in a few words.
fn total(sites: &[SiteData]) -> String {
    let bytes: u64 = sites.iter().map(|site| site.bytes).sum();
    let bytes = if bytes > 0 { format!(", {}", size(bytes)) } else { String::new() };
    count(sites.len()) + &bytes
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

/// What a site may do, as a sentence.
fn told<'a>(given: impl IntoIterator<Item = (&'a String, &'a bool)>) -> String {
    let mut told = String::new();
    for (name, may) in given {
        let power = Power::ALL.into_iter().find(|power| power.name() == name);
        let what = power.map_or(name.as_str(), |power| power.verb());
        let can = match (told.is_empty(), may) {
            (true, true) => "Can",
            (true, false) => "Cannot",
            (false, true) => ", can",
            (false, false) => ", cannot",
        };
        told += &format!("{can} {what}");
    }
    told
}

/// The name of a directory, or all of its path if it has none of its own.
fn name_of(directory: &str) -> &str {
    let name = directory.trim_end_matches(is_separator).rsplit(is_separator).next().unwrap_or_default();
    if name.is_empty() || name == "~" { directory } else { name }
}

pub fn html(out: &mut Html, theme: Theme, look: &Look) {
    let Look { settings, permissions, directory, sites, .. } = look;
    out.add(&theme.head(format_args!("{}{}", styles::PAGE, styles::SETTINGS)));
    out.add("<div class=page><h1>Settings</h1><h2>Appearance</h2>");
    let appearance =
        Appearance::ALL.map(|one| (one.label(), one == settings.appearance, Command::Appearance(one)));
    out.setting("Theme").choices("Theme", appearance).end().rule();
    let places = [("On top", false), ("At the side", true)]
        .map(|(label, is_so)| (label, is_so == settings.has_column, Command::Column(Some(is_so))));
    out.setting("Tabs").choices("Tabs", places).end().rule();
    out.setting("Bookmarks bar");
    out.switch("Bookmarks bar", settings.shows_bookmarks, Command::ToggleBookmarks).end();

    out.add("<h2>Browsing</h2>").setting("Search engine");
    out.start("button menu", "aria-haspopup=menu", Command::EngineMenu).say(settings.engine.name());
    out.add(&icon(icons::DOWN)).end().end().rule();
    out.setting("New tabs").add("<div class=home>");
    let home = settings.home.as_deref().unwrap_or_default();
    out.field(Field::Home, home, "Start page, or an address").end().end().rule();
    // One that was chosen has a button more, and so less room.
    let class = if settings.downloads.is_some() { "row set chosen" } else { "row set" };
    out.add(&format!("<div class='{class}'><div class=name>Downloads</div>"));
    // Its name is enough to see, but not for those who only hear it.
    out.add(&format!("<div class='value cut' role=group aria-label='{}'>", escape(directory)));
    out.say(name_of(directory)).add("</div><div class='row controls'>");
    if settings.downloads.is_some() {
        out.button("Reset", "", Command::ResetDirectory);
    }
    out.button("Change…", "", Command::ChooseDirectory).end().end();

    out.add("<h2>Privacy</h2>").setting("History");
    out.button("Clear…", "", Command::ClearMenu).end().rule();
    out.leads("Site data", &sites.map(total).unwrap_or_default(), Screen::Sites).rule();
    out.leads("Permissions", &count(permissions.len()), Screen::Permissions);
    out.add("<div class=foot>Spook ").add(env!("CARGO_PKG_VERSION"));
    out.add(" is an experiment. Please do not trust it with passwords that matter to you yet.</div></div>");
}

/// Starts a view: the way back, its name and, if there is anything in it, a
/// search and a button that clears it.
fn start_view(out: &mut Html, theme: Theme, screen: Screen, clear: Option<Command>, query: &str) {
    out.add(&theme.head(format_args!("{}{}{}", styles::PAGE, styles::LIST, styles::SITES)))
        .add("<div class=page><div class='row top'>");
    out.icon(icons::BACK, "Back to the settings", Command::Screen(Screen::Settings));
    out.add("<h1>").add(screen.title()).add("</h1>");
    if clear.is_some() || !query.is_empty() {
        out.add("<div class=search>").field(Field::Sites, query, "Search in sites").end();
    }
    if let Some(clear) = clear {
        out.button("Clear all…", "", clear);
    }
    out.end();
}

/// Ends a view, with what there is to say about its list.
fn end_view(out: &mut Html, found: usize, query: &str, empty: &str) {
    if found == 0 {
        let text = if query.trim().is_empty() { empty } else { "Nothing was found." };
        out.add("<div class=none>").add(text).end();
    } else if found > MOST {
        out.add(&format!("<div class=none>There are {} more. Search to find them.</div>", found - MOST));
    }
    out.end();
}

fn start_site(out: &mut Html, name: &str, address: &str) {
    out.add("<div class='row item'>");
    match Url::parse(address) {
        Ok(url) => out.add(&tile(None, Some(&url), name)),
        Err(_) => out.add("<div class='tile plain' aria-hidden=true>").add(&icon(icons::PAGE)).end(),
    };
    out.add("<div class=whose><div>").say(name).end();
}

/// The view of what sites have stored.
pub fn sites(out: &mut Html, theme: Theme, look: &Look) {
    let Look { query, is_private, .. } = look;
    let all = look.sites.unwrap_or_default();
    let clear = (!all.is_empty()).then_some(Command::ClearSitesMenu);
    start_view(out, theme, Screen::Sites, clear, query);
    let about = if *is_private {
        "What sites stored in private windows. It is gone once all of those are closed."
    } else {
        "Cookies and other data. Without them, sites do not know you anymore."
    };
    out.add("<div class=lead>").add(about).end();
    let words = query.trim().to_lowercase();
    let found: Vec<&SiteData> = all.iter().filter(|site| site.site.contains(&words)).collect();
    for site in found.iter().take(MOST) {
        start_site(out, &site.site, &format!("https://{}/", site.site));
        out.end().add("<div class=much>").say(&stored(site)).end();
        let remove = Command::ForgetSite(Some(site.site.clone()));
        out.icon(icons::CROSS, &format!("Remove {}", site.site), remove).end();
    }
    // Until it is known, there is nothing to say.
    let empty = if look.sites.is_some() { "Nothing is stored." } else { "" };
    end_view(out, found.len(), query, empty);
}

/// The view of what the user said when sites asked for something.
pub fn permissions(out: &mut Html, theme: Theme, look: &Look) {
    let Look { query, permissions, .. } = look;
    let clear = (!permissions.is_empty()).then_some(Command::ClearPermissionsMenu);
    start_view(out, theme, Screen::Permissions, clear, query);
    out.add("<div class=lead>What you allowed sites, or did not. Those that you remove ask again.</div>");
    let words = query.trim().to_lowercase();
    let found: Vec<_> = permissions.iter().filter(|(site, _)| site.contains(&words)).collect();
    for (site, given) in found.iter().take(MOST) {
        // Only those that are not secure have to stand out.
        start_site(out, site.strip_prefix("https://").unwrap_or(site), site);
        out.add("<div class=told>").say(&told(*given)).end().end();
        out.icon(icons::CROSS, &format!("Remove {site}"), Command::ForgetPermissions((*site).clone())).end();
    }
    end_view(out, found.len(), query, "No site has asked for anything yet.");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_stored_is_told_in_words() {
        let site = |cookies, bytes| SiteData { site: String::new(), cookies, bytes };
        let told = |cookies, bytes| stored(&site(cookies, bytes));
        assert_eq!(told(1, 0), "1 cookie");
        assert_eq!(told(3, 999), "3 cookies, 999 bytes");
        assert_eq!(told(0, 2_340_000), "2.3 MB");
        assert_eq!(total(&[]), "None");
        assert_eq!(total(&[site(2, 0)]), "1 site");
        assert_eq!(total(&[site(2, 1_200_000), site(0, 1_200_000)]), "2 sites, 2.4 MB");
    }

    #[test]
    fn what_sites_may_do_is_a_sentence() {
        let given = [("geolocation", false), ("later", true), ("notifications", true)];
        let given: std::collections::BTreeMap<String, bool> =
            given.map(|(name, may)| (name.to_owned(), may)).into();
        assert_eq!(told(&given), "Cannot see where you are, can later, can show notifications");
    }

    #[test]
    fn directories_have_short_names() {
        assert_eq!(name_of("~/Some/Long files"), "Long files");
        assert_eq!(name_of("/tmp/files/"), "files");
        for whole in ["Files", "~/", "/", ""] {
            assert_eq!(name_of(whole), whole);
        }
    }

    #[test]
    fn the_whole_path_of_downloads_is_only_told() {
        let mut out = Html::default();
        let mut settings = Settings::default();
        settings.downloads = Some("/a/b".into());
        let look = Look {
            settings: &settings,
            is_private: false,
            permissions: &Said::default(),
            directory: "/some/where's/Files",
            query: "",
            sites: None,
        };
        html(&mut out, Theme::Light, &look);
        assert!(out.text.contains("aria-label='/some/where&#39;s/Files'>Files</div>"), "{}", out.text);
    }
}
