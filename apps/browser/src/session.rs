//! The windows and tabs that are open, between launches.

use crate::tabs::Saved;
use serde_json::{Value, json};
use spook_engine::{Url, Visit};

pub const FILE: &str = "session.json";

/// Entries of the history of a tab that are kept, around the current one.
const MAX_VISITS: usize = 25;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SavedWindow {
    pub tabs: Vec<Saved>,
    pub active: usize,
    pub place: Option<Place>,
    /// Whether the tabs are in no window, until the user comes back to them.
    pub is_resting: bool,
}

/// Where a window is on the screen, in logical pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Place {
    pub position: Option<(f64, f64)>,
    pub size: (f64, f64),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Session {
    pub windows: Vec<SavedWindow>,
    /// Whether the browser is running, or was until it stopped unexpectedly.
    pub is_running: bool,
    /// How often in a row it stopped soon after it started.
    pub crashes: u64,
}

impl Session {
    pub fn to_text(&self) -> String {
        let windows: Vec<Value> = self.windows.iter().map(window_to_json).collect();
        json!({ "version": 1, "running": self.is_running, "crashes": self.crashes, "windows": windows })
            .to_string()
    }

    /// Anything that is missing or wrong is left out.
    pub fn from_text(text: &str) -> Option<Self> {
        let value: Value = serde_json::from_str(text).ok()?;
        let windows = value.get("windows")?.as_array()?.iter().filter_map(window_from_json).collect();
        Some(Self {
            windows,
            is_running: value["running"].as_bool().unwrap_or(false),
            crashes: value["crashes"].as_u64().unwrap_or(0),
        })
    }
}

fn window_to_json(window: &SavedWindow) -> Value {
    let tabs: Vec<Value> = window.tabs.iter().map(tab_to_json).collect();
    let mut value = json!({ "active": window.active, "tabs": tabs });
    if let Some(Place { position, size }) = window.place {
        value["size"] = json!([size.0, size.1]);
        if let Some((x, y)) = position {
            value["position"] = json!([x, y]);
        }
    }
    if window.is_resting {
        value["resting"] = true.into();
    }
    value
}

fn pair(value: &Value) -> Option<(f64, f64)> {
    Some((value.get(0)?.as_f64()?, value.get(1)?.as_f64()?))
}

fn index(value: &Value) -> usize {
    value.as_u64().and_then(|index| usize::try_from(index).ok()).unwrap_or(0)
}

fn window_from_json(value: &Value) -> Option<SavedWindow> {
    let tabs: Vec<Saved> = value.get("tabs")?.as_array()?.iter().map(tab_from_json).collect();
    let place = pair(&value["size"]).map(|size| Place { position: pair(&value["position"]), size });
    (!tabs.is_empty()).then(|| SavedWindow {
        active: index(&value["active"]).min(tabs.len() - 1),
        tabs,
        place,
        is_resting: value["resting"].as_bool().unwrap_or(false),
    })
}

fn tab_to_json(tab: &Saved) -> Value {
    let first = tab.current.saturating_sub(MAX_VISITS / 2);
    let visits = tab.visits.iter().skip(first).take(MAX_VISITS);
    let visits: Vec<Value> =
        visits.map(|v| json!({ "url": v.url.as_str(), "title": v.title, "scroll": v.scroll })).collect();
    let mut value = json!({ "current": tab.current - first, "visits": visits });
    if tab.is_pinned {
        value["pinned"] = true.into();
    }
    if let Some(screen) = &tab.screen {
        value["screen"] = screen.as_str().into();
    }
    value
}

fn tab_from_json(value: &Value) -> Saved {
    let visit = |value: &Value| {
        Some(Visit {
            url: Url::parse(value["url"].as_str()?).ok()?,
            title: value["title"].as_str().unwrap_or("").to_owned(),
            scroll: value["scroll"].as_f64().unwrap_or(0.0) as f32,
        })
    };
    let visits: Vec<Visit> = value["visits"].as_array().into_iter().flatten().filter_map(visit).collect();
    Saved {
        current: index(&value["current"]).min(visits.len().saturating_sub(1)),
        visits,
        is_pinned: value["pinned"].as_bool().unwrap_or(false),
        screen: value["screen"].as_str().map(str::to_owned),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn visit(number: usize) -> Visit {
        let url = Url::parse(&format!("https://example.org/{number}")).unwrap();
        Visit { url, title: format!("“{number}” <b>"), scroll: 1.5 }
    }

    #[test]
    fn sessions_survive() {
        let tab = Saved { visits: vec![visit(1), visit(2)], current: 1, is_pinned: true, screen: None };
        let empty = Saved { screen: Some("start".into()), ..Saved::default() };
        let place = Some(Place { position: Some((10.0, -20.0)), size: (900.0, 700.0) });
        let window = SavedWindow { tabs: vec![tab, empty], active: 1, place, is_resting: true };
        let session = Session { windows: vec![window], is_running: true, crashes: 1 };
        assert_eq!(Session::from_text(&session.to_text()), Some(session));
    }

    #[test]
    fn long_histories_are_cut_around_the_current_page() {
        let tab = Saved { visits: (0..100).map(visit).collect(), current: 60, ..Saved::default() };
        let back = tab_from_json(&tab_to_json(&tab));
        assert_eq!(back.visits.len(), MAX_VISITS);
        assert_eq!(back.visits[back.current], visit(60));
    }

    #[test]
    fn broken_files_do_no_harm() {
        for text in ["", "{", "[]", "{\"windows\":3}"] {
            assert_eq!(Session::from_text(text), None);
        }
        let odd = r#"{"windows":[{"tabs":[]},{"active":9,"tabs":[{"current":7,"visits":[{"url":"x"},{"url":"about:blank"}]}]}]}"#;
        let session = Session::from_text(odd).unwrap();
        assert_eq!(session.windows.len(), 1);
        assert_eq!((session.windows[0].active, session.windows[0].tabs[0].current), (0, 0));
    }
}
