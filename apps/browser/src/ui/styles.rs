//! The style sheets of the interface, which are the files in `styles`.
//!
//! They are part of the program. Only with the feature `live-styles`, which is for developing, are they read again from
//! where they were when it was built, whenever something is drawn. See docs/building.md.

use std::fmt::{Display, Formatter, Result};

#[derive(Clone, Copy, Debug)]
pub struct Styles {
    #[cfg(feature = "live-styles")]
    name: &'static str,
    built: &'static str,
}

macro_rules! styles {
    ($name:literal) => {
        Styles {
            #[cfg(feature = "live-styles")]
            name: $name,
            built: include_str!(concat!("styles/", $name)),
        }
    };
}

/// What all parts have in common.
pub const SHARED: Styles = styles!("shared.css");
/// The colors. Those that are drawn around the pages are in [`super::Theme`] too.
pub const LIGHT: Styles = styles!("light.css");
pub const DARK: Styles = styles!("dark.css");
pub const SHARP_LIGHT: Styles = styles!("sharp-light.css");
pub const SHARP_DARK: Styles = styles!("sharp-dark.css");
/// The browser's own pages, each with more of its own.
pub const PAGE: Styles = styles!("page.css");
pub const START: Styles = styles!("start.css");
pub const SETTINGS: Styles = styles!("settings.css");
pub const SITES: Styles = styles!("settings-sites.css");
pub const LIST: Styles = styles!("list.css");
pub const BOOKMARKS: Styles = styles!("bookmarks.css");
/// Rows of downloads, on their page and in the panel.
pub const DOWNLOADS: Styles = styles!("downloads.css");
pub const DOWNLOADS_PAGE: Styles = styles!("downloads-page.css");
/// What is shown in place of a page that cannot be.
pub const INSTEAD: Styles = styles!("screens.css");
/// Tabs, in the bar and in the column.
pub const STRIP: Styles = styles!("strip.css");
pub const COLUMN: Styles = styles!("column.css");
pub const HEADER: Styles = styles!("header.css");
pub const BAR: Styles = styles!("bookmarks-bar.css");
pub const MENU: Styles = styles!("menu.css");
pub const SUGGESTIONS: Styles = styles!("suggestions.css");
pub const FIND: Styles = styles!("find.css");
pub const FEW_DOWNLOADS: Styles = styles!("downloads-few.css");
pub const BOOKMARK: Styles = styles!("bookmark-edit.css");
pub const SPACE: Styles = styles!("space.css");
pub const SHEET: Styles = styles!("sheet.css");
pub const NOTICE: Styles = styles!("notice.css");
/// Where a link leads.
pub const STATUS: Styles = styles!("status.css");

impl Display for Styles {
    fn fmt(&self, f: &mut Formatter) -> Result {
        #[cfg(feature = "live-styles")]
        if let Ok(text) = std::fs::read_to_string(live::folder().join(self.name)) {
            return f.write_str(&text);
        }
        f.write_str(self.built)
    }
}

#[cfg(feature = "live-styles")]
pub mod live {
    use std::path::Path;
    use std::time::{Duration, SystemTime};

    pub fn folder() -> &'static Path {
        Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src/ui/styles"))
    }

    fn times() -> Vec<(std::ffi::OsString, Option<SystemTime>)> {
        let files = std::fs::read_dir(folder()).into_iter().flatten().flatten();
        let mut times: Vec<_> = files
            .map(|file| (file.file_name(), file.metadata().and_then(|data| data.modified()).ok()))
            .collect();
        times.sort();
        times
    }

    /// Calls this each time that a style sheet was changed, until it says that nobody listens anymore.
    pub fn watch(mut changed: impl FnMut() -> bool + Send + 'static) {
        eprintln!("styles are read from {}", folder().display());
        std::thread::spawn(move || {
            let mut known = times();
            loop {
                std::thread::sleep(Duration::from_millis(200));
                let now = times();
                if now != known {
                    known = now;
                    if !changed() {
                        return;
                    }
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::Theme;

    #[test]
    fn every_file_is_used_and_cannot_end_the_style() {
        let code = include_str!("styles.rs");
        for file in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/src/ui/styles")).unwrap() {
            let path = file.unwrap().path();
            let name = path.file_name().unwrap().to_str().unwrap();
            assert!(code.contains(&format!("styles!(\"{name}\")")), "{name}");
            let text = std::fs::read_to_string(&path).unwrap();
            assert!(!text.contains('<'), "{name}");
            assert_eq!(text.matches('{').count(), text.matches('}').count(), "{name}");
        }
    }

    #[test]
    fn colors_around_the_pages_are_those_in_them() {
        for theme in [Theme::Light, Theme::Dark, Theme::SharpLight, Theme::SharpDark] {
            let head = theme.head("");
            for (name, [r, g, b]) in [
                ("chrome", theme.chrome()),
                ("pane", theme.pane()),
                ("line", theme.border()),
                ("accent", theme.accent()),
            ] {
                // The last one counts.
                let start = head.rfind(&format!("--{name}:")).unwrap() + name.len() + 3;
                assert_eq!(head[start..start + 7], format!("#{r:02x}{g:02x}{b:02x}"), "{name} of {theme:?}");
            }
        }
    }
}
