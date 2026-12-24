//! What the user chose.

use crate::powers::Said;
use crate::search::Engine;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::path::PathBuf;

pub const FILE: &str = "settings.json";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Appearance {
    /// The same as the system.
    #[default]
    System,
    Light,
    Dark,
}

impl Appearance {
    pub const ALL: [Self; 3] = [Self::System, Self::Light, Self::Dark];

    pub fn name(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::System => "Like the system",
            Self::Light => "Light",
            Self::Dark => "Dark",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Settings {
    pub engine: Engine,
    pub appearance: Appearance,
    /// Whether the bookmarks have a bar of their own.
    pub shows_bookmarks: bool,
    /// Whether the tabs are in a column at the side, instead of along the top.
    pub has_column: bool,
    /// How wide that is, unless it only has icons.
    pub column: Option<f32>,
    pub has_icons_only: bool,
    /// Where new tabs go, instead of the start page.
    pub home: Option<String>,
    /// Where downloads go, instead of the usual directory.
    pub downloads: Option<PathBuf>,
    /// Whether the user knows that this is an experiment.
    pub knows_risks: bool,
    /// Whether the graphics card puts windows together, if that was chosen.
    pub uses_card: Option<bool>,
    /// What a later version wrote, to give it back.
    rest: Map<String, Value>,
}

/// What the user chose for sites, which is not the same in all spaces.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sites {
    /// How large they are shown, by host.
    pub zooms: BTreeMap<String, f32>,
    /// What they may do, by origin and then by name.
    pub permissions: Said,
    /// What a later version wrote, to give it back.
    rest: Map<String, Value>,
}

impl Sites {
    /// Takes out what is known.
    fn take(all: &mut Map<String, Value>) -> Self {
        let mut take = |name: &str| all.remove(name).unwrap_or_default();
        let zooms = match take("zooms") {
            Value::Object(zooms) => {
                let zoom = |(host, zoom): (String, Value)| Some((host, zoom.as_f64()? as f32));
                zooms.into_iter().filter_map(zoom).filter(|(_, zoom)| (0.2..=5.0).contains(zoom)).collect()
            }
            _ => BTreeMap::new(),
        };
        let permissions = match take("permissions") {
            Value::Object(sites) => sites.into_iter().map(|(site, given)| (site, answers(given))).collect(),
            _ => BTreeMap::new(),
        };
        Self { zooms, permissions, rest: Map::new() }
    }

    fn put(&self, all: &mut Map<String, Value>) {
        all.insert("zooms".into(), json!(self.zooms));
        all.insert("permissions".into(), json!(self.permissions));
    }

    pub fn from_text(text: &str) -> Option<Self> {
        let Value::Object(mut all) = serde_json::from_str(text).ok()? else { return None };
        let known = Self::take(&mut all);
        Some(Self { rest: all, ..known })
    }

    pub fn to_text(&self) -> String {
        let mut all = self.rest.clone();
        self.put(&mut all);
        Value::Object(all).to_string()
    }
}

impl Settings {
    /// What is missing or wrong is as if it was never chosen. The file also has
    /// what was chosen for the sites of the first space, as it always did.
    pub fn from_text(text: &str) -> Option<(Self, Sites)> {
        let Value::Object(mut all) = serde_json::from_str(text).ok()? else { return None };
        let sites = Sites::take(&mut all);
        let mut take = |name: &str| all.remove(name).unwrap_or_default();
        let text = |value: Value| value.as_str().map(str::to_owned).filter(|text| !text.is_empty());
        let engine = text(take("engine")).and_then(|name| Engine::from_name(&name)).unwrap_or_default();
        let name = text(take("appearance")).unwrap_or_default();
        let appearance = Appearance::ALL.into_iter().find(|a| a.name() == name).unwrap_or_default();
        let settings = Self {
            engine,
            appearance,
            shows_bookmarks: take("bookmarks_bar").as_bool().unwrap_or(false),
            has_column: take("tabs_at_side").as_bool().unwrap_or(false),
            column: take("side_width").as_f64().map(|width| width as f32),
            has_icons_only: take("side_icons").as_bool().unwrap_or(false),
            home: text(take("home")),
            downloads: text(take("downloads")).map(PathBuf::from),
            knows_risks: take("knows_risks").as_bool().unwrap_or(false),
            uses_card: take("graphics_card").as_bool(),
            rest: all,
        };
        Some((settings, sites))
    }

    pub fn to_text(&self, sites: &Sites) -> String {
        let mut all = self.rest.clone();
        let own = json!({
            "engine": self.engine.name(),
            "appearance": self.appearance.name(),
            "bookmarks_bar": self.shows_bookmarks,
            "home": self.home,
            "downloads": self.downloads,
            "knows_risks": self.knows_risks,
        });
        if let Value::Object(own) = own {
            all.extend(own);
        }
        all.extend(self.uses_card.map(|uses| ("graphics_card".to_owned(), json!(uses))));
        // Only what was chosen once is there.
        let column = [("tabs_at_side", self.has_column), ("side_icons", self.has_icons_only)];
        all.extend(
            column.into_iter().filter(|(_, is_so)| *is_so).map(|(name, _)| (name.to_owned(), json!(true))),
        );
        all.extend(self.column.map(|width| ("side_width".to_owned(), json!(width))));
        sites.put(&mut all);
        Value::Object(all).to_string()
    }
}

fn answers(given: Value) -> BTreeMap<String, bool> {
    let Value::Object(given) = given else { return BTreeMap::new() };
    given.into_iter().filter_map(|(name, answer)| Some((name, answer.as_bool()?))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_survive_along_with_those_of_later_versions() {
        let settings = Settings {
            engine: Engine::ALL[1],
            appearance: Appearance::Dark,
            shows_bookmarks: true,
            has_column: true,
            column: Some(250.0),
            has_icons_only: true,
            home: Some("https://example.org/".into()),
            downloads: Some("/tmp/somewhere".into()),
            knows_risks: true,
            uses_card: Some(true),
            rest: [("later".to_owned(), json!([1]))].into_iter().collect(),
        };
        let mut sites = Sites {
            zooms: [("example.org".to_owned(), 1.5)].into(),
            permissions: [("https://example.org".to_owned(), [("camera".to_owned(), false)].into())].into(),
            rest: Map::new(),
        };
        assert_eq!(Settings::from_text(&settings.to_text(&sites)), Some((settings, sites.clone())));
        sites.rest.insert("later".to_owned(), json!([1]));
        assert_eq!(Sites::from_text(&sites.to_text()), Some(sites));
    }

    #[test]
    fn wrong_values_are_as_if_nothing_was_chosen() {
        let odd = r#"{"engine":7,"appearance":"pink","zooms":{"a":"b","c":99},"home":""}"#;
        assert_eq!(Settings::from_text(odd), Some(Default::default()));
        assert_eq!(Settings::from_text("[]"), None);
    }
}
