//! Changing the settings.

use super::{Browser, Effect, Field};
use crate::commands::Command;
use crate::pages::Order;
use crate::search::{self, Engine};
use crate::settings::{Appearance, Settings};
use crate::store;
use crate::ui::menu::{Item, Menu};
use crate::ui::{Html, Screen, Theme, settings};
use spook_engine::{Needs, Url};
use std::path::{Path, PathBuf};

/// A path as people write it.
fn shortened(path: &Path) -> String {
    let home = std::env::home_dir().filter(|_| cfg!(not(windows)));
    match home.and_then(|home| path.strip_prefix(home).ok().map(Path::to_owned)) {
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

impl Browser {
    pub(super) fn settings_html(&self, out: &mut Html, screen: Screen) {
        let all = self.shared.settings.borrow();
        let sites = self.space.sites.borrow();
        let directory = all.downloads.clone().or_else(store::downloads).unwrap_or_default();
        let look = settings::Look {
            settings: &all,
            permissions: &sites.permissions,
            is_private: self.is_private,
            directory: &shortened(&directory),
            query: &self.library.sites_query,
            sites: self.library.stored.as_deref(),
        };
        match screen {
            Screen::Sites => settings::sites(out, self.theme, &look),
            Screen::Permissions => settings::permissions(out, self.theme, &look),
            _ => settings::html(out, self.theme, &look),
        }
    }

    /// Changes the settings for all windows.
    pub(super) fn choose(&mut self, change: impl FnOnce(&mut Settings)) {
        change(&mut self.shared.settings.borrow_mut());
        self.effects.push(Effect::SettingsChanged);
    }

    /// What the system looks like, which the user can overrule.
    pub fn set_system_theme(&mut self, theme: Theme) {
        self.system_theme = theme;
        self.update_theme();
    }

    /// What the user asked the system for.
    pub fn set_needs(&mut self, needs: Needs) {
        if self.needs != needs {
            (self.needs, self.is_stale) = (needs, true);
            self.send(Order::Needs(needs));
            self.update_theme();
        }
    }

    pub(super) fn update_theme(&mut self) {
        let theme = match self.shared.settings.borrow().appearance {
            Appearance::System => self.system_theme,
            Appearance::Light => Theme::Light,
            Appearance::Dark => Theme::Dark,
        };
        let theme = if self.needs.more_contrast { theme.sharp() } else { theme };
        if self.theme != theme {
            (self.theme, self.is_stale) = (theme, true);
            self.send(Order::PrefersDark(theme.is_dark()));
        }
    }

    /// Where new tabs go, unless that is the start page.
    pub(super) fn home(&self) -> Option<Url> {
        search::address(self.shared.settings.borrow().home.as_deref()?)
    }

    pub fn set_directory(&mut self, directory: PathBuf) {
        self.choose(|settings| settings.downloads = Some(directory));
    }

    pub(super) fn ask_for_sites(&self) {
        self.send(Order::SiteData(self.id, self.whose()));
    }

    /// Nothing is left to search in.
    fn end_site_search(&mut self) {
        self.library.sites_query.clear();
        self.typing.take_if(|typing| typing.field == Field::Sites);
    }

    fn permissions_changed(&mut self) {
        self.shared.tell_permits(&self.space);
        self.effects.push(Effect::SettingsChanged);
    }

    pub(super) fn run_choices(&mut self, command: Command) {
        match command {
            Command::Appearance(appearance) => self.choose(|settings| settings.appearance = appearance),
            Command::Column(wanted) => {
                self.scroll = 0.0;
                self.choose(|settings| settings.has_column = wanted.unwrap_or(!settings.has_column));
            }
            Command::ToggleIcons => {
                if self.column().is_some() {
                    self.choose(|settings| settings.has_icons_only = !settings.has_icons_only);
                }
            }
            Command::EngineMenu => {
                let item = |engine: Engine| Item::new(engine.name(), Command::Engine(engine));
                self.show_menu(Menu::new(self.mouse, Engine::ALL.into_iter().map(item).collect()));
            }
            Command::Engine(engine) => self.choose(|settings| settings.engine = engine),
            Command::ChooseDirectory => self.effects.push(Effect::ChooseDirectory),
            Command::ResetDirectory => self.choose(|settings| settings.downloads = None),
            Command::ClearSitesMenu => {
                let items = vec![Item::new("Clear Data of All Sites", Command::ForgetSite(None))];
                self.show_menu(Menu::new(self.mouse, items));
            }
            Command::ForgetSite(site) => {
                if site.is_none() {
                    self.end_site_search();
                }
                self.send(Order::ForgetSite(self.whose(), site));
                self.ask_for_sites();
            }
            Command::ClearPermissionsMenu => {
                let items = vec![Item::new("Forget All Permissions", Command::ClearPermissions)];
                self.show_menu(Menu::new(self.mouse, items));
            }
            Command::ClearPermissions => {
                self.end_site_search();
                self.shared.private_permits.borrow_mut().clear();
                self.space.sites.borrow_mut().permissions.clear();
                self.permissions_changed();
            }
            Command::ForgetPermissions(site) => {
                self.shared.private_permits.borrow_mut().remove(&site);
                self.space.sites.borrow_mut().permissions.remove(&site);
                self.permissions_changed();
            }
            command => self.run_spaces(command),
        }
    }
}
