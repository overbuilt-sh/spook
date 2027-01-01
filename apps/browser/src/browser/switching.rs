//! The spaces of a window. It shows the tabs of one at a time. Those of the
//! others stay as they are, and nothing of them is loaded again.

use super::{Browser, Effect, Field, Library, MAX_CLOSED, Typing, note};
use crate::commands::Command;
use crate::edit::Edit;
use crate::pages::{News, Order, SpaceId, TabId, Whose};
use crate::powers::Reply;
use crate::session::SavedWindow;
use crate::spaces::{self, Color, Look, Space};
use crate::tabs::{Tab, Tabs};
use crate::ui::menu::{Item, Mark, Menu};
use crate::ui::{Html, sheet, spaces as ui};
use spook_engine::NoticeOrder;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct Swipe {
    last: Option<Instant>,
    ended: bool,
    phased: bool,
    distance: Option<[f32; 2]>,
    switched: bool,
}

/// Tabs of a space that the window does not show now.
pub struct Away {
    pub space: Rc<Space>,
    pub tabs: Tabs,
}

/// A space that the user is naming.
#[derive(Clone, Debug, PartialEq)]
pub struct Naming {
    /// Nothing for one that is not there yet.
    pub id: Option<SpaceId>,
    pub name: String,
    pub color: Color,
}

impl Browser {
    /// A precise scroll belongs to the control under the pointer when it starts.
    /// Consume the rest of a successful swipe, even if the new name is shorter.
    pub fn swipe_space(&mut self, [dx, dy]: [f32; 2], start: bool, end: bool) -> bool {
        let now = Instant::now();
        let elapsed = self.swipe.last.map_or(Duration::MAX, |last| now.duration_since(last));
        // macOS reports the start of momentum as another start immediately
        // after finger lift. Other trackpads may only send deltas.
        let momentum = self.swipe.ended && elapsed < Duration::from_millis(50);
        if (start && !momentum) || (!self.swipe.phased && elapsed > Duration::from_millis(220)) {
            let (x, y) = self.mouse;
            let over = !self.is_private
                && self.strip.contains(x, y)
                && self.strip.id_at(x, y).as_deref() == Some("spaces");
            self.swipe = Swipe { phased: start, distance: over.then_some([0.0; 2]), ..Swipe::default() };
        }
        self.swipe.last = Some(now);
        self.swipe.ended = end;
        if self.swipe.distance.is_none() && !self.swipe.switched {
            return false;
        }
        if self.menu.is_some() || self.held.is_some() || self.pressed != 0 || self.sheet().is_some() {
            self.swipe.distance = None;
            return false;
        }
        if self.swipe.switched {
            return true;
        }
        let Some([x, y]) = &mut self.swipe.distance else { return false };
        *x += dx;
        *y += dy;
        if y.abs() >= 8.0 && y.abs() >= x.abs() {
            self.swipe.distance = None;
            return false;
        }
        let horizontal = x.abs() > y.abs() * 1.5;
        if horizontal && x.abs() >= 48.0 {
            let command = if *x > 0.0 { Command::NextSpace } else { Command::PreviousSpace };
            self.swipe.switched = true;
            self.run(command);
        }
        if end {
            self.swipe.distance = None;
        }
        horizontal
    }

    /// Shows the tabs of another space, as they were.
    pub fn switch_to(&mut self, id: SpaceId) {
        if self.is_private || self.space.id == id {
            return;
        }
        self.close_find();
        let space = self.shared.space(id);
        let tabs = std::mem::take(&mut self.tabs);
        self.away.push(Away { space: std::mem::replace(&mut self.space, space), tabs });
        // Nothing that is about one space may be seen in another.
        (self.library, self.scroll, self.closing) = (Library::default(), 0.0, None);
        (self.naming, self.held, self.last_find) = (None, None, String::new());
        if let Some(at) = self.away.iter().position(|away| away.space.id == self.space.id) {
            self.tabs = self.away.swap_remove(at).tabs;
        }
        let first = self.adopt();
        match first.or_else(|| (self.tabs.len() > 0).then(|| self.tabs.active().id)) {
            Some(tab) => self.select(tab),
            None => self.new_tab(),
        }
    }

    /// Takes in tabs of the space that are in no window. Returns the one to look
    /// at if there were no others.
    pub fn adopt(&mut self) -> Option<TabId> {
        if self.is_private {
            return None;
        }
        let was_empty = self.tabs.len() == 0;
        let SavedWindow { tabs, active, .. } = self.space.take_resting()?;
        let ids: Vec<TabId> = tabs.into_iter().map(|tab| self.restore(tab, None)).collect();
        ids.get(active).or(ids.first()).copied().filter(|_| was_empty)
    }

    /// The tabs of this window that belong to a space, but are not shown.
    pub fn away_in(&self, space: SpaceId) -> Option<SavedWindow> {
        let away = self.away.iter().find(|away| away.space.id == space && away.tabs.len() > 0)?;
        let active = away.tabs.position(away.tabs.active().id).unwrap_or(0);
        let tabs = away.tabs.iter().map(Tab::saved).collect();
        Some(SavedWindow { tabs, active, place: None, is_resting: true })
    }

    /// Lets go of the tabs that are not shown. They come back along with their
    /// spaces.
    pub(super) fn rest_away(&mut self) {
        for away in std::mem::take(&mut self.away) {
            let active = away.tabs.position(away.tabs.active().id).unwrap_or(0);
            let tabs = away.tabs.into_list();
            let saved = tabs.iter().map(Tab::saved).collect();
            tabs.iter().for_each(|tab| self.close_page(tab));
            let window = SavedWindow { tabs: saved, active, place: None, is_resting: true };
            away.space.resting.borrow_mut().push(window);
        }
    }

    /// Goes to a tab, wherever it is.
    pub(super) fn reveal(&mut self, id: TabId) {
        if let Some(space) = self.away_of(id).map(|away| away.space.id) {
            self.switch_to(space);
        }
        if self.tabs.get(id).is_some() {
            self.select(id);
        }
    }

    fn away_of(&self, id: TabId) -> Option<&Away> {
        self.away.iter().find(|away| away.tabs.get(id).is_some())
    }

    /// A tab, whether it is shown or not.
    pub(super) fn any_tab(&self, id: TabId) -> Option<&Tab> {
        self.tabs.get(id).or_else(|| self.away_of(id)?.tabs.get(id))
    }

    pub(super) fn any_tab_mut(&mut self, id: TabId) -> Option<&mut Tab> {
        match self.tabs.get_mut(id) {
            Some(tab) => Some(tab),
            None => self.away.iter_mut().find_map(|away| away.tabs.get_mut(id)),
        }
    }

    /// Every tab of the window, those that are shown first.
    pub(super) fn all_tabs(&self) -> impl Iterator<Item = &Tab> {
        self.tabs.iter().chain(self.away.iter().flat_map(|away| away.tabs.iter()))
    }

    /// Takes in what a page told whose space is not shown. It goes on, but does
    /// not get to ask or to show anything here. Gives back what is not about one.
    pub(super) fn receive_away(&mut self, news: News) -> Option<News> {
        let id = match &news {
            News::State(id, _)
            | News::Broken(id)
            | News::Opened { opener: id, .. }
            | News::Blocked(id, _)
            | News::Closes(id)
            | News::Asks(id, _)
            | News::WantsFiles(id, _)
            | News::Copies(id, _)
            | News::CopiesItem(id, _)
            | News::Wants(id, ..)
            | News::WantsChoice(id, _)
            | News::WantsValue(id, _)
            | News::Problem(id, _)
            | News::Download(id, _)
            | News::Found(id, _)
            | News::Focuses(id)
            | News::Prints(id)
            | News::Printed(id, ..) => *id,
            // The others are the same wherever the tab is.
            _ => return Some(news),
        };
        let Some(at) = self.away.iter().position(|away| away.tabs.get(id).is_some()) else {
            return Some(news);
        };
        let Away { space, tabs } = &mut self.away[at];
        let Some(tab) = tabs.get_mut(id) else { return Some(news) };
        match news {
            News::State(_, mut state) => {
                if std::mem::take(&mut state.pointer_lock) {
                    self.shared.pages.send(Order::PointerLock(id, false));
                }
                if std::mem::take(&mut state.fullscreen) {
                    self.shared.pages.send(tab.leave_fullscreen());
                }
                self.shared.take_state(tab, *state);
                note(tab, &mut space.history.borrow_mut());
                self.is_stale = true;
            }
            News::Broken(_) => {
                tab.broke();
                self.take_playing(id, None);
            }
            News::Opened { opener, tab, .. } => {
                tabs.add(Tab { opener: Some(opener), ..Tab::new(tab, None) });
                self.is_stale = true;
            }
            News::Blocked(_, url) => tab.block(url),
            News::Closes(_) => self.close_away(at, id),
            News::Wants(_, power, site, reply) => {
                let known = power.of(&space.sites.borrow().permissions, &site);
                match reply {
                    Reply::Permit(tell) if known == Some(true) => self.send(Order::Grant(tell)),
                    // Nobody would know who asks, or who reads the clipboard.
                    reply => reply.refuse(power, known == Some(false)),
                }
            }
            News::Download(_, download) => {
                let (whose, is_empty) = (Whose::Space(space.id), tab.is_for_file());
                if is_empty {
                    self.close_away(at, id);
                }
                self.keep_file(download, whose);
            }
            News::Printed(..) => return Some(news),
            // What asks is told no by letting go of the question.
            _ => {}
        }
        None
    }

    fn close_away(&mut self, at: usize, id: TabId) {
        let Away { space, tabs } = &mut self.away[at];
        let (space, place) = (space.clone(), tabs.position(id).unwrap_or(0));
        let Some(tab) = tabs.remove(id) else { return };
        if tabs.len() == 0 {
            self.away.swap_remove(at);
        }
        self.close_page(&tab);
        remember_closed(&space, &tab, place);
        self.is_stale = true;
    }

    // The menu.

    /// How many tabs a space has in this window.
    pub fn tabs_in(&self, space: SpaceId) -> usize {
        let is_shown = !self.is_private && self.space.id == space;
        let away = self.away.iter().filter(|away| away.space.id == space).map(|away| away.tabs.len());
        away.sum::<usize>() + if is_shown { self.tabs.len() } else { 0 }
    }

    /// `counts` are the tabs of each space in all windows.
    pub fn open_spaces_menu(&mut self, counts: &HashMap<SpaceId, usize>) {
        if self.is_private {
            return;
        }
        let item = |space: Rc<Space>| {
            let count = counts.get(&space.id).copied().unwrap_or(0) + space.resting_tabs();
            let look = space.look.borrow();
            let mark = Mark {
                color: look.color,
                initial: ui::initial(&look.name),
                is_chosen: space.id == self.space.id,
                detail: ui::count(count),
            };
            Item::new(&look.name, Command::SelectSpace(space.id)).marked(mark)
        };
        let mut items: Vec<Item> = self.shared.spaces().into_iter().map(item).collect();
        items.extend([
            Item::Line,
            Item::new("New Space…", Command::NewSpace),
            Item::new("Edit This Space…", Command::EditSpace),
        ]);
        let mut menu = Menu::new(self.below_space(), items);
        (menu.button, menu.name) = (Some("spaces"), "Spaces");
        self.show_menu(menu);
    }

    pub(super) fn run_spaces(&mut self, command: Command) {
        match command {
            Command::SpacesMenu if !self.is_private => self.effects.push(Effect::SpacesMenu),
            Command::SelectSpace(id) => self.switch_to(id),
            Command::NextSpace | Command::PreviousSpace => {
                let all = self.shared.spaces();
                let at = all.iter().position(|space| space.id == self.space.id).unwrap_or(0);
                let by = if command == Command::NextSpace { 1 } else { all.len() - 1 };
                self.switch_to(all[(at + by) % all.len()].id);
            }
            Command::NewSpace if !self.is_private => {
                let used: Vec<Color> =
                    self.shared.spaces().iter().map(|space| space.look.borrow().color).collect();
                let color = Color::ALL.into_iter().find(|color| !used.contains(color)).unwrap_or_default();
                self.start_naming(Naming { id: None, name: String::new(), color });
            }
            Command::EditSpace if !self.is_private => {
                let Look { name, color, .. } = self.space.look.borrow().clone();
                self.start_naming(Naming { id: Some(self.space.id), name, color });
            }
            Command::SpaceColor(color) => {
                if let Some(naming) = &mut self.naming {
                    naming.color = color;
                }
            }
            Command::KeepSpace => self.finish_naming(),
            Command::AskToDeleteSpace => {
                let naming = self.naming.take();
                if naming.is_some_and(|naming| naming.id == Some(self.space.id)) {
                    self.typing = None;
                    self.condemned = Some((self.space.id, std::time::Instant::now()));
                }
            }
            _ => {}
        }
    }

    fn start_naming(&mut self, naming: Naming) {
        (self.editing, self.shows_downloads, self.condemned) = (None, false, None);
        self.typing = Some(Typing::new(Field::SpaceName, Edit::selected(&naming.name)));
        self.naming = Some(naming);
    }

    fn finish_naming(&mut self) {
        let Some(Naming { id, name, color }) = self.naming.take() else { return };
        self.typing = None;
        let named = spaces::named(&name);
        match id.map(|id| self.shared.space(id)) {
            Some(space) => {
                let mut look = space.look.borrow_mut();
                look.color = color;
                look.name = named.unwrap_or_else(|| look.name.clone());
                drop(look);
                self.effects.push(Effect::SettingsChanged);
            }
            None => {
                let name = named.unwrap_or_else(|| format!("Space {}", self.shared.spaces().len() + 1));
                match self.shared.new_space(Look::new(&name, color)) {
                    Ok(space) => {
                        self.switch_to(space.id);
                        // Others show which space they are in from now on.
                        self.effects.push(Effect::SettingsChanged);
                    }
                    Err(error) => self.say(format!("The space could not be made: {error}")),
                }
            }
        }
    }

    pub(super) fn naming_html(&self, out: &mut Html, naming: &Naming) {
        let can_delete = naming.id.is_some() && self.shared.spaces().len() > 1;
        ui::naming(out, self.theme, naming, can_delete);
    }

    /// The question before a space is deleted.
    pub(super) fn deletion_html(&self, out: &mut Html) {
        let name = &self.space.look.borrow().name;
        let running =
            self.shared.downloads.borrow().seen(self.whose()).filter(|item| item.is_running()).count();
        let mut text = "Its tabs, logins, history, bookmarks and permissions are deleted, along with \
            everything that sites have stored in it. Files that you downloaded stay."
            .to_owned();
        match running {
            0 => {}
            1 => text += "\nA download is not finished. It will be lost.",
            _ => text += &format!("\n{running} downloads are not finished. They will be lost."),
        }
        let look = sheet::Look {
            title: format!("Delete “{name}”?"),
            text: &text,
            warning: "This cannot be undone.",
            no: Some("Cancel"),
            yes: "Delete",
            is_final: true,
            ..Default::default()
        };
        sheet::html(out, self.theme, &look);
    }

    /// Leaves a space for good, with all of its tabs.
    pub fn leave(&mut self, id: SpaceId, next: SpaceId) {
        if self.is_private {
            if self.space.id == id {
                self.space = self.shared.space(next);
            }
            return;
        }
        if self.space.id == id {
            self.switch_to(next);
        }
        for away in self.away.extract_if(.., |away| away.space.id == id).collect::<Vec<_>>() {
            away.tabs.iter().for_each(|tab| self.close_page(tab));
        }
    }

    /// Has a page go away, and what it still shows elsewhere.
    pub(super) fn close_page(&mut self, tab: &Tab) {
        self.send(Order::Close(tab.id));
        // Nobody would hear of a click.
        for notice in &tab.notices {
            self.effects.push(Effect::Notice(tab.id, String::new(), NoticeOrder::Close(*notice)));
        }
        if tab.plays {
            self.effects.push(Effect::Plays(tab.id, None));
        }
        if let Some(name) = &tab.icon_name {
            self.shared.interface.set_picture(name, None);
        }
    }
}

/// Notes a tab that was closed, so that it can be opened again.
pub(super) fn remember_closed(space: &Space, tab: &Tab, place: usize) {
    let saved = tab.saved();
    if saved.visits.is_empty() {
        return;
    }
    let mut closed = space.closed.borrow_mut();
    if closed.len() == MAX_CLOSED {
        closed.remove(0);
    }
    closed.push((saved, place));
}
