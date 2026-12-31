//! Typing in the fields of the interface, and suggestions for the address.

use super::{Browser, Held};
use crate::commands::Command;
use crate::edit::{Edit, Step};
use crate::history;
use crate::search;
use crate::ui::suggestions::{Kind, Suggestion};
use crate::ui::{FIELD_PADDING, Typed, find, header};
use spook_engine::{Key, Modifiers, Url};
use std::borrow::Cow;
use unicode_segmentation::UnicodeSegmentation;

/// Most that are offered at once.
const MOST: usize = 8;
const MOST_TABS: usize = 2;
const MOST_BOOKMARKS: usize = 3;

/// The fields that text can be typed in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Address,
    /// Searches in the page.
    Find,
    /// Searches in the pages for the history and the bookmarks.
    History,
    Bookmarks,
    BookmarkName,
    SpaceName,
    /// In the settings: where new tabs go, and which sites their views list.
    Home,
    Sites,
    /// The answer to a script.
    Answer,
    UserName,
    Password,
}

impl Field {
    const ALL: [Self; 11] = [
        Self::Address,
        Self::Find,
        Self::History,
        Self::Bookmarks,
        Self::BookmarkName,
        Self::SpaceName,
        Self::Home,
        Self::Sites,
        Self::Answer,
        Self::UserName,
        Self::Password,
    ];

    /// The id of its element.
    pub fn id(self) -> &'static str {
        match self {
            Self::Address => "address",
            Self::Find => "find",
            Self::History => "history",
            Self::Bookmarks => "bookmarks",
            Self::BookmarkName => "bookmark-name",
            Self::SpaceName => "space-name",
            Self::Home => "home",
            Self::Sites => "sites",
            Self::Answer => "answer",
            Self::UserName => "user-name",
            Self::Password => "password",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|field| field.id() == id)
    }
}

/// The field that has the focus, and its text.
pub struct Typing {
    pub field: Field,
    pub edit: Edit,
    /// How far the text is moved to the left, so that the caret shows.
    scroll: f32,
    /// What the address could be meant to be. The first one is what Enter does.
    pub suggestions: Vec<Suggestion>,
    pub chosen: usize,
    /// What they are for, without what was completed.
    pub words: Vec<String>,
    /// Where the completed address leads.
    completed: Option<Url>,
}

impl Typing {
    pub fn new(field: Field, edit: Edit) -> Self {
        Self {
            field,
            edit,
            scroll: 0.0,
            suggestions: Vec::new(),
            chosen: 0,
            words: Vec::new(),
            completed: None,
        }
    }

    /// A part of the text, as it is shown.
    fn part(&self, range: std::ops::Range<usize>) -> Cow<'_, str> {
        let text = &self.edit.text()[range];
        if self.field == Field::Password { "•".repeat(text.chars().count()).into() } else { text.into() }
    }

    /// The text up to a place, as it is shown.
    fn shown(&self, at: usize) -> Cow<'_, str> {
        self.part(0..at)
    }

    /// Measure the displayed text, but take caret positions from the original,
    /// even when several password bullets stand for one grapheme.
    fn offset_at(&self, x: f32, measure: impl Fn(&str) -> f32) -> usize {
        let text = self.edit.text();
        let places: Vec<_> = text.grapheme_indices(true).map(|(at, _)| at).chain([text.len()]).collect();
        let width = |at| measure(&self.shown(at));
        let after = places.partition_point(|at| width(*at) < x).min(places.len() - 1);
        let before = after.saturating_sub(1);
        if x - width(places[before]) < width(places[after]) - x { places[before] } else { places[after] }
    }
}

impl Browser {
    pub fn edit_address(&mut self) {
        let text = self.tabs.active().url().map(ToString::to_string).unwrap_or_default();
        self.start_typing(Field::Address, &text);
    }

    pub(super) fn start_typing(&mut self, field: Field, text: &str) {
        self.typing = Some(Typing::new(field, Edit::selected(text)));
        self.keep_caret_in_view();
    }

    /// What is in a field while nobody types in it.
    fn value_of(&self, field: Field) -> String {
        match field {
            Field::Address => String::new(),
            Field::Find => self.find.as_ref().map(|find| find.query.clone()).unwrap_or_default(),
            Field::History => self.library.history_query.clone(),
            Field::Bookmarks => self.library.bookmarks_query.clone(),
            Field::Home => self.shared.settings.borrow().home.clone().unwrap_or_default(),
            Field::Sites => self.library.sites_query.clone(),
            Field::Answer => self.answer.clone(),
            Field::UserName => self.login.0.clone(),
            Field::Password => self.login.1.clone(),
            Field::SpaceName => self.naming.as_ref().map(|n| n.name.clone()).unwrap_or_default(),
            Field::BookmarkName => {
                let bookmarks = self.space.bookmarks.borrow();
                self.editing.and_then(|id| bookmarks.get(id)).map(|one| one.title.clone()).unwrap_or_default()
            }
        }
    }

    /// Where the text of a field starts in the window, and its room.
    fn text_area(&mut self, field: Field) -> Option<(f32, f32)> {
        match field {
            Field::Address => {
                let (start, room) = header::text_area(self.pane_width());
                Some((self.pane()[0] + super::BORDER + start, room))
            }
            _ => {
                let panels = self.overlays.iter_mut().rev().map(|(_, panel)| panel);
                let [x, _, width, _] =
                    panels.chain([&mut self.screen]).find_map(|panel| panel.rect_of(field.id()))?;
                let end = if field == Field::Find { find::COUNT } else { 0.0 };
                Some((x + FIELD_PADDING, width - 2.0 * FIELD_PADDING - end))
            }
        }
    }

    /// Where the caret of the field is in the window.
    pub(super) fn caret_area(&mut self) -> Option<[f32; 4]> {
        let field = self.typing.as_ref()?.field;
        let (start, _) = self.text_area(field)?;
        let (top, height) = if field == Field::Address {
            (self.pane()[1] + super::BORDER, header::HEIGHT)
        } else {
            let panels = self.overlays.iter_mut().rev().map(|(_, panel)| panel);
            let [_, y, _, height] =
                panels.chain([&mut self.screen]).find_map(|panel| panel.rect_of(field.id()))?;
            (y, height)
        };
        let typing = self.typing.as_ref()?;
        let caret = self.shared.text_width(&typing.shown(typing.edit.caret()));
        Some([start + caret - typing.scroll, top, 1.0, height])
    }

    pub(super) fn keep_caret_in_view(&mut self) {
        self.is_stale = true;
        let Some(field) = self.typing.as_ref().map(|typing| typing.field) else { return };
        let Some((_, room)) = self.text_area(field) else { return };
        let Some(typing) = &mut self.typing else { return };
        let caret = self.shared.text_width(&typing.shown(typing.edit.caret()));
        let whole = self.shared.text_width(&typing.shown(typing.edit.text().len()));
        let scroll = typing.scroll.min(caret - 2.0).max(caret + 2.0 - room);
        typing.scroll = scroll.min((whole + 2.0 - room).max(0.0)).max(0.0);
    }

    /// The text as the interface shows it.
    pub(super) fn typed(&self) -> Option<(Field, Typed)> {
        let typing = self.typing.as_ref()?;
        let (start, end) = typing.edit.selection();
        let typed = Typed {
            before: typing.part(0..start).into_owned(),
            selected: typing.part(start..end).into_owned(),
            after: typing.part(end..typing.edit.text().len()).into_owned(),
            caret: self.shared.text_width(&typing.shown(typing.edit.caret())),
            scroll: typing.scroll,
            composing: typing.edit.composing().map(|(start, end)| {
                let [start, end] = [start, end].map(|at| self.shared.text_width(&typing.shown(at)));
                (start, end - start)
            }),
        };
        Some((typing.field, typed))
    }

    /// Puts text in place of all that is in the field.
    pub(super) fn replace_typed(&mut self, text: &str) {
        let Some(typing) = &mut self.typing else { return };
        typing.edit.select_all();
        if text.is_empty() {
            typing.edit.delete(Step::Left);
        } else {
            typing.edit.insert(text);
        }
        self.text_changed(false);
    }

    /// Takes in that the text changed. `completes` is for what was added at the
    /// end, as opposed to deleted.
    pub(super) fn text_changed(&mut self, completes: bool) {
        let text = self.typing.as_ref().map(|typing| typing.edit.text().to_owned()).unwrap_or_default();
        match self.typing.as_ref().map(|typing| typing.field) {
            Some(Field::Address) => self.suggest(completes),
            Some(Field::Find) => self.change_find(text),
            Some(Field::History) => self.library.history_query = text,
            Some(Field::Bookmarks) => self.library.bookmarks_query = text,
            Some(Field::Home) => {
                self.choose(|settings| settings.home = Some(text).filter(|t| !t.trim().is_empty()))
            }
            Some(Field::Sites) => self.library.sites_query = text,
            Some(Field::Answer) => self.answer = text,
            Some(Field::UserName) => self.login.0 = text,
            Some(Field::Password) => self.login.1 = text,
            Some(Field::SpaceName) => {
                if let Some(naming) = &mut self.naming {
                    naming.name = text;
                }
            }
            Some(Field::BookmarkName) => {
                if let Some(id) = self.editing {
                    self.space.bookmarks.borrow_mut().change(id, Some(&text), None);
                }
            }
            None => {}
        }
        self.keep_caret_in_view();
    }

    fn suggest(&mut self, completes: bool) {
        let Some(typing) = &mut self.typing else { return };
        let settings = self.shared.settings.borrow();
        let history = self.space.history.borrow();
        let text = typing.edit.text().to_owned();
        let words = history::words(&text);
        (typing.chosen, typing.completed) = (0, None);
        let mut list: Vec<Suggestion> = Vec::new();
        if completes
            && typing.edit.caret() == text.len()
            && !typing.edit.has_selection()
            && let Some((name, url)) = history.complete(&text)
            && let Some(rest) = name.get(text.len()..)
            && typing.edit.complete(rest)
        {
            list.push(Suggestion {
                kind: Kind::Address,
                title: String::new(),
                detail: name,
                url: Some(url.clone()),
                command: Command::Go(url.clone()),
            });
            typing.completed = Some(url);
        }
        if let Some(url) = search::address(&text).filter(|_| list.is_empty()) {
            list.push(Suggestion {
                kind: Kind::Address,
                title: String::new(),
                detail: text.trim().to_owned(),
                url: Some(url.clone()),
                command: Command::Go(url),
            });
        }
        let query = text.trim().trim_start_matches('?').trim();
        if !query.is_empty() {
            list.push(Suggestion {
                kind: Kind::Search,
                title: query.to_owned(),
                detail: format!("Search with {}", settings.engine.name()),
                url: None,
                command: Command::Go(settings.engine.search(query)),
            });
        }
        if !query.is_empty() && !text.trim_start().starts_with('?') {
            let active = self.tabs.active().id;
            let is_known = |list: &[Suggestion], url: &Url| list.iter().any(|s| s.url.as_ref() == Some(url));
            let matching = self.tabs.iter().filter(|tab| {
                let text = |url: &Url| format!("{} {}", history::short(url), tab.title()).to_lowercase();
                tab.id != active
                    && tab.url().is_some_and(|url| {
                        let text = text(url);
                        words.iter().all(|word| text.contains(word))
                    })
            });
            for tab in matching.take(MOST_TABS) {
                list.push(Suggestion {
                    kind: Kind::Tab,
                    title: tab.title().to_owned(),
                    detail: tab.url().map(history::short).unwrap_or_default().to_owned(),
                    url: tab.url().cloned(),
                    command: Command::SelectTab(tab.id),
                });
            }
            for one in self.space.bookmarks.borrow().suggest(&words, MOST_BOOKMARKS) {
                if let Some(url) = one.url().filter(|url| !is_known(&list, url)) {
                    list.push(Suggestion {
                        kind: Kind::Bookmark,
                        title: one.name().to_owned(),
                        detail: history::short(url).to_owned(),
                        url: Some(url.clone()),
                        command: Command::Go(url.clone()),
                    });
                }
            }
            for seen in history.suggest(&words, MOST) {
                if list.len() < MOST && !is_known(&list, &seen.url) {
                    list.push(Suggestion {
                        kind: Kind::Seen,
                        title: seen.title.clone(),
                        detail: history::short(&seen.url).to_owned(),
                        url: Some(seen.url.clone()),
                        command: Command::Go(seen.url.clone()),
                    });
                }
            }
        }
        (typing.suggestions, typing.words) = (list, words);
    }

    /// Does what Enter does in a field. `beside` opens an address in a new tab.
    fn submit(&mut self, beside: bool) {
        let Some(typing) = &self.typing else { return };
        match typing.field {
            Field::Address => {
                let suggested = typing.suggestions.get(typing.chosen).map(|s| (s.kind, s.command.clone()));
                let engine = self.shared.settings.borrow().engine;
                let known = || {
                    search::target(typing.edit.text(), engine).map(|url| (Kind::Address, Command::Go(url)))
                };
                let Some((kind, command)) = suggested.or_else(known) else { return };
                match command {
                    Command::Go(url) if beside => self.run(Command::Open(url, true)),
                    command => self.run(command),
                }
                self.tabs.active_mut().is_typed = kind == Kind::Address;
            }
            Field::Find => self.run(Command::FindNext),
            Field::SpaceName => self.run(Command::KeepSpace),
            Field::BookmarkName | Field::Home => self.run(Command::Done),
            Field::History
            | Field::Bookmarks
            | Field::Sites
            | Field::Answer
            | Field::UserName
            | Field::Password => {}
        }
    }

    /// The place in the text that is closest to the mouse.
    pub(super) fn offset_at(&mut self, x: f32) -> usize {
        let Some(field) = self.typing.as_ref().map(|typing| typing.field) else { return 0 };
        let start = self.text_area(field).map_or(0.0, |(start, _)| start);
        let Some(typing) = &self.typing else { return 0 };
        typing.offset_at(x - start + typing.scroll, |text| self.shared.text_width(text))
    }

    /// Starts typing in another field of a form.
    pub(super) fn focus_field(&mut self, field: Field) {
        let text = self.value_of(field);
        self.start_typing(field, &text);
    }

    pub(super) fn press_field(&mut self, field: Field, x: f32, count: u32, extends: bool) {
        if self.typing.as_ref().is_none_or(|typing| typing.field != field) {
            match field {
                // The first click selects all, as most want to type a new one.
                Field::Address => return self.edit_address(),
                _ => {
                    let text = self.value_of(field);
                    self.typing = Some(Typing::new(field, text.as_str().into()));
                }
            }
        }
        let at = self.offset_at(x);
        if let Some(Typing { edit, .. }) = &mut self.typing {
            match count {
                1 => edit.put_caret(at, extends),
                2 => edit.select_word(at),
                _ => edit.select_all(),
            }
        }
        self.held = Some(Held::Text);
        self.keep_caret_in_view();
    }

    /// Does something with the text of a field, if there is one.
    pub(super) fn edit_field(&mut self, command: &Command) {
        let Some(Typing { edit, field, .. }) = &mut self.typing else { return };
        match command {
            Command::Undo => edit.undo(),
            Command::Redo => edit.redo(),
            Command::SelectAll => {
                edit.select_all();
                return self.keep_caret_in_view();
            }
            Command::Paste => return self.effects.push(super::Effect::Paste),
            _ if !edit.has_selection() || *field == Field::Password => return,
            command => {
                self.effects.push(super::Effect::Copy(edit.selected_text().to_owned().into()));
                if *command != Command::Cut {
                    return;
                }
                edit.delete(Step::Left);
            }
        }
        self.text_changed(false);
    }

    pub(super) fn key_typed(&mut self, key: &Key, text: Option<&str>, command: Option<Command>) {
        let Some(Typing { field, edit, suggestions, chosen, .. }) = &mut self.typing else { return };
        let is_on_screen = matches!(field, Field::History | Field::Bookmarks | Field::Sites);
        let Modifiers { shift, control, alt, meta } = key.modifiers;
        let is_mac = cfg!(target_os = "macos");
        // On macOS, Alt goes by words and Cmd to the ends. Elsewhere, Ctrl goes
        // by words.
        let (by_word, to_end) = if is_mac { (alt, meta) } else { (control, false) };
        let step = |left: bool| match (left, by_word, to_end) {
            (true, _, true) => Step::Start,
            (false, _, true) => Step::End,
            (true, true, _) => Step::WordLeft,
            (false, true, _) => Step::WordRight,
            (true, ..) => Step::Left,
            (false, ..) => Step::Right,
        };
        let before = edit.text().len();
        match key.key.as_str() {
            "ArrowDown" if !suggestions.is_empty() => *chosen = (*chosen + 1) % suggestions.len(),
            "ArrowUp" if !suggestions.is_empty() => {
                *chosen = chosen.checked_sub(1).unwrap_or(suggestions.len() - 1);
            }
            "ArrowDown" | "ArrowUp" | "PageDown" | "PageUp" if is_on_screen => {
                return self.scroll_screen(key);
            }
            "ArrowLeft" => edit.go(step(true), shift),
            "ArrowRight" => edit.go(step(false), shift),
            "Home" | "ArrowUp" => edit.go(Step::Start, shift),
            "End" | "ArrowDown" => edit.go(Step::End, shift),
            "Backspace" => {
                edit.delete(step(true));
                return self.text_changed(false);
            }
            "Delete" => {
                edit.delete(step(false));
                return self.text_changed(false);
            }
            "Enter" if *field == Field::Find && shift => return self.run(Command::FindPrevious),
            "Enter" => return self.submit(alt),
            "Escape" if *field == Field::Find => return self.run(Command::CloseFind),
            "Escape" => return self.run(Command::Done),
            // The keys that Emacs had, which macOS has everywhere.
            "a" if is_mac && control => edit.go(Step::Start, shift),
            "e" if is_mac && control => edit.go(Step::End, shift),
            _ => {
                if let Some(command) = command {
                    return self.run(command);
                }
                match text.filter(|text| !meta && (!control || alt) && !text.chars().all(char::is_control)) {
                    Some(text) => {
                        edit.insert(text);
                        return self.text_changed(true);
                    }
                    None => return,
                }
            }
        }
        debug_assert_eq!(before, edit.text().len(), "the text only changes above");
        self.keep_caret_in_view();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn graphemes_are_the_only_mouse_stops_in_every_field() {
        let emoji = "👩🏽\u{200d}💻";
        let text = format!("a{emoji}b");
        for field in Field::ALL {
            let mut typing = Typing::new(field, Edit::from(text.as_str()));
            // Give every scalar a width, including the joiner, to expose interior stops.
            let width = |shown: &str| {
                if field == Field::Password {
                    assert!(shown.chars().all(|c| c == '•'));
                }
                shown.chars().count() as f32
            };
            let left = typing.offset_at(2.0, width);
            let right = typing.offset_at(4.0, width);
            assert_eq!((left, right), (1, 1 + emoji.len()), "{field:?}");
            typing.edit.put_caret(left, false);
            typing.edit.put_caret(right, true);
            assert_eq!(typing.edit.selected_text(), emoji);
        }
    }
}
