//! The tabs of a window: their order, and which one is shown.

use crate::pages::{Order, State, TabId, next_id};
use crate::powers::{Power, Want};
use crate::ui::Screen;
use spook_engine::{Tell, TellItem, Url, Visit};
use std::collections::VecDeque;
use std::time::Instant;

/// How many addresses are kept that a page wanted to open.
const MAX_BLOCKED: usize = 10;

pub struct Tab {
    pub id: TabId,
    pub is_pinned: bool,
    /// What the page said about itself last.
    pub state: State,
    /// Where it was sent, and the number of that order, until the page is there.
    /// Pages can be too busy to say so themselves.
    pub sent: Option<(Url, u64)>,
    /// The number of the last order to leave fullscreen. What the page said
    /// before it knew of that does not count.
    pub left: u64,
    /// One of the browser's own screens, instead of the page.
    pub screen: Option<Screen>,
    /// Whether the page is there. Restored tabs load once someone looks.
    pub is_loaded: bool,
    /// The page broke the engine.
    pub is_broken: bool,
    /// It may have been what stopped the browser, so it does not load by itself.
    pub is_suspect: bool,
    /// The tab that this was opened from.
    pub opener: Option<TabId>,
    /// What it wanted to open without being asked.
    pub blocked: Vec<Url>,
    pub loading_since: Option<Instant>,
    /// The last page that the history knows of, and whether the user typed the
    /// address of the next one.
    pub noted: Option<Url>,
    pub is_typed: bool,
    pub icon_name: Option<String>,
    /// What its page wants to be allowed. The user sees the first question,
    /// since this time.
    pub wants: VecDeque<Want>,
    pub asked: Option<Instant>,
    /// What the user did not want to decide, which is not asked again here.
    pub declined: Vec<(Power, String)>,
    /// What its pages have shown outside of the browser, by number.
    pub notices: Vec<u64>,
    /// Whether it has something that the media keys could be for.
    pub plays: bool,
    /// Who gets what is in the clipboard.
    pub pastes: Vec<Tell>,
    pub item_pastes: Vec<TellItem>,
    /// The user does not want to tell the server who they are.
    pub refuses_sign_in: bool,
}

impl Tab {
    pub fn new(id: TabId, screen: Option<Screen>) -> Self {
        Self {
            id,
            is_pinned: false,
            state: State::default(),
            sent: None,
            left: 0,
            screen,
            is_loaded: true,
            is_broken: false,
            is_suspect: false,
            opener: None,
            blocked: Vec::new(),
            loading_since: None,
            noted: None,
            is_typed: false,
            icon_name: None,
            wants: VecDeque::new(),
            asked: None,
            declined: Vec::new(),
            notices: Vec::new(),
            plays: false,
            pastes: Vec::new(),
            item_pastes: Vec::new(),
            refuses_sign_in: false,
        }
    }

    /// Takes in that the page broke the engine. It can still be tried again.
    pub fn broke(&mut self) {
        (self.is_broken, self.loading_since, self.state.is_loading) = (true, None, false);
        let saved = self.saved();
        (self.state.visits, self.state.current) = (saved.visits, saved.current);
        (self.state.target, self.sent) = (None, None);
        // The page that takes its place knows of no orders.
        (self.state.fullscreen, self.left) = (false, 0);
        self.state.records = [false; 2];
    }

    /// Takes in that the page is not there until somebody looks at it again.
    pub fn rested(&mut self) {
        let saved = self.saved();
        let (visits, current, icon) = (saved.visits, saved.current, self.state.icon.take());
        let left = self.state.left;
        self.state = State { visits, current, icon, left, ..State::default() };
        (self.is_loaded, self.loading_since, self.sent) = (false, None, None);
    }

    /// Takes in what the page wanted to open without being asked.
    pub fn block(&mut self, url: Url) {
        if self.blocked.len() < MAX_BLOCKED && !self.blocked.contains(&url) {
            self.blocked.push(url);
        }
    }

    /// Whether it was only opened for a file, so that it has nothing else to show.
    pub fn is_for_file(&self) -> bool {
        self.opener.is_some() && self.state.visits.is_empty()
    }

    /// Whether its page does not know yet where it was sent.
    fn is_sent(&self) -> bool {
        self.sent.as_ref().is_some_and(|(_, order)| self.state.followed < *order)
    }

    /// Where it is going, if anywhere.
    fn target(&self) -> Option<&Url> {
        let sent = self.sent.as_ref().filter(|_| self.is_sent());
        sent.map(|(url, _)| url).or(self.state.target.as_ref())
    }

    /// Takes the page out of fullscreen, whether it answers or not.
    pub fn leave_fullscreen(&mut self) -> Order {
        (self.state.fullscreen, self.left) = (false, next_id());
        Order::ExitFullscreen(self.id, self.left)
    }

    /// Takes in what the page says about itself.
    pub fn update(&mut self, state: State) {
        self.state = state;
        self.state.fullscreen &= self.state.left >= self.left;
        if self.state.target.is_none() {
            self.sent.take_if(|(_, order)| *order <= self.state.followed);
        }
    }

    /// Where the page is or, if the user sent it elsewhere or before anything
    /// loaded, where it will be.
    ///
    /// Where a page goes by itself only counts once it is there. Otherwise it
    /// could show what it wants under the address of a server that never answers.
    pub fn url(&self) -> Option<&Url> {
        if self.screen.is_some() {
            return None;
        }
        let is_going = |url: &&Url| self.is_sent() || self.state.target.as_ref() == Some(*url);
        let sent = self.sent.as_ref().map(|(url, _)| url).filter(is_going);
        let known = || self.state.visits.get(self.state.current).map(|visit| &visit.url);
        // In a process that it just came to, a tab has a history but no page yet.
        sent.or(self.state.url.as_ref()).or_else(known).or(self.state.target.as_ref())
    }

    /// Whether what the tab shows is from its address, and not from before.
    pub fn is_there(&self) -> bool {
        self.state.url.is_some() && self.state.url.as_ref() == self.url()
    }

    pub fn title(&self) -> &str {
        if let Some(screen) = &self.screen {
            return screen.title();
        }
        let before = || self.state.visits.get(self.state.current).map_or("", |visit| visit.title.as_str());
        // The title of an error is not that of the page.
        if let Some(failure) = &self.state.failure {
            return name_of(&failure.url);
        }
        let title = if self.state.url.is_some() { self.state.title.as_str() } else { before() };
        if title.is_empty() { self.url().map_or("Untitled", name_of) } else { title }
    }

    /// The name that pages of the interface know the icon by.
    pub fn icon(&self) -> Option<&str> {
        self.icon_name.as_deref().filter(|_| self.screen.is_none())
    }

    pub fn is_loading(&self) -> bool {
        (self.state.is_loading || self.is_sent()) && self.screen.is_none()
    }

    /// What is needed to open it again, also if it is still on its way.
    pub fn saved(&self) -> Saved {
        let (mut visits, mut current) = (self.state.visits.clone(), self.state.current);
        // Where a page itself goes may be a download, and it can go there again.
        let target = self.target().filter(|_| self.sent.is_some() || visits.is_empty());
        if let Some(url) = target.filter(|url| visits.get(current).is_none_or(|visit| visit.url != **url)) {
            visits.truncate(current + 1);
            visits.push(Visit { url: url.clone(), title: String::new(), scroll: 0.0 });
            current = visits.len() - 1;
        }
        Saved {
            visits,
            current,
            is_pinned: self.is_pinned,
            screen: self.screen.as_ref().map(|screen| screen.name().to_owned()),
        }
    }
}

/// A tab that is closed, or on disk.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Saved {
    pub visits: Vec<Visit>,
    pub current: usize,
    pub is_pinned: bool,
    /// The browser's own screen that it showed.
    pub screen: Option<String>,
}

/// The host of an address without `www.`, or its last part if it has none.
pub fn name_of(url: &Url) -> &str {
    match url.host_str().map(|host| host.strip_prefix("www.").unwrap_or(host)) {
        Some(host) if !host.is_empty() => host,
        _ => url
            .path_segments()
            .and_then(|mut s| s.next_back())
            .filter(|s| !s.is_empty())
            .unwrap_or(url.as_str()),
    }
}

/// There always is at least one, except while the window closes.
#[derive(Default)]
pub struct Tabs {
    list: Vec<Tab>,
    active: usize,
}

impl Tabs {
    pub fn iter(&self) -> std::slice::Iter<'_, Tab> {
        self.list.iter()
    }

    pub fn len(&self) -> usize {
        self.list.len()
    }

    pub fn active(&self) -> &Tab {
        &self.list[self.active]
    }

    pub fn active_mut(&mut self) -> &mut Tab {
        &mut self.list[self.active]
    }

    pub fn get_mut(&mut self, id: TabId) -> Option<&mut Tab> {
        self.list.iter_mut().find(|tab| tab.id == id)
    }

    pub fn get(&self, id: TabId) -> Option<&Tab> {
        self.list.iter().find(|tab| tab.id == id)
    }

    pub fn position(&self, id: TabId) -> Option<usize> {
        self.list.iter().position(|tab| tab.id == id)
    }

    pub fn into_list(self) -> Vec<Tab> {
        self.list
    }

    /// How many are pinned. They come first.
    pub fn pinned(&self) -> usize {
        self.list.iter().take_while(|tab| tab.is_pinned).count()
    }

    /// Adds a tab at the end or, if it has an opener, after that and what it
    /// opened before.
    pub fn add(&mut self, tab: Tab) {
        let mut at = if tab.is_pinned { self.pinned() } else { self.list.len() };
        if let Some(opener) = tab.opener.and_then(|opener| self.position(opener)) {
            let siblings =
                self.list[opener + 1..].iter().take_while(|next| next.opener == tab.opener).count();
            at = (opener + 1 + siblings).max(self.pinned());
        }
        self.list.insert(at, tab);
        if at <= self.active && self.list.len() > 1 {
            self.active += 1;
        }
    }

    pub fn select(&mut self, id: TabId) {
        if let Some(at) = self.position(id) {
            self.active = at;
        }
    }

    /// The one that many places further, starting over at the ends.
    pub fn neighbor(&self, by: isize) -> TabId {
        let at = (self.active as isize + by).rem_euclid(self.list.len() as isize);
        self.list[at as usize].id
    }

    /// Takes a tab out. If it was the active one, the next one to look at is
    /// what it was opened from, the one after it, or the one before.
    pub fn remove(&mut self, id: TabId) -> Option<Tab> {
        let at = self.position(id)?;
        let tab = self.list.remove(at);
        // What it opened now belongs to where it came from.
        self.list.iter_mut().filter(|t| t.opener == Some(id)).for_each(|t| t.opener = tab.opener);
        if at < self.active {
            self.active -= 1;
        } else if at == self.active {
            let is_family = |next: &Tab| next.opener.is_some() && next.opener == tab.opener;
            let next = self.list.get(at).is_some_and(is_family).then_some(at);
            let opener = || tab.opener.and_then(|opener| self.position(opener));
            self.active = next.or_else(opener).unwrap_or(at).min(self.list.len().saturating_sub(1));
        }
        Some(tab)
    }

    /// Moves a tab, but not past those that are pinned or not like itself.
    pub fn move_to(&mut self, id: TabId, to: usize) {
        let Some(from) = self.position(id) else { return };
        let active = self.active().id;
        let pinned = self.pinned();
        let range = if self.list[from].is_pinned { 0..pinned } else { pinned..self.list.len() };
        let tab = self.list.remove(from);
        self.list.insert(to.clamp(range.start, range.end - 1), tab);
        self.select(active);
    }

    pub fn set_pinned(&mut self, id: TabId, is_pinned: bool) {
        let Some(from) = self.position(id).filter(|at| self.list[*at].is_pinned != is_pinned) else { return };
        let active = self.active().id;
        let mut tab = self.list.remove(from);
        (tab.is_pinned, tab.opener) = (is_pinned, None);
        self.list.insert(self.pinned(), tab);
        self.select(active);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tabs(count: u64) -> Tabs {
        let mut tabs = Tabs::default();
        (1..=count).for_each(|id| tabs.add(Tab::new(id, None)));
        tabs
    }

    fn order(tabs: &Tabs) -> Vec<TabId> {
        tabs.iter().map(|tab| tab.id).collect()
    }

    fn opened(tabs: &mut Tabs, id: TabId, opener: TabId) {
        tabs.add(Tab { opener: Some(opener), ..Tab::new(id, None) });
    }

    #[test]
    fn new_tabs_go_next_to_what_opened_them() {
        let mut tabs = tabs(3);
        tabs.select(1);
        opened(&mut tabs, 10, 1);
        opened(&mut tabs, 11, 1);
        assert_eq!(order(&tabs), [1, 10, 11, 2, 3]);
        assert_eq!(tabs.active().id, 1);
    }

    #[test]
    fn closing_goes_back_to_the_opener() {
        let mut tabs = tabs(3);
        opened(&mut tabs, 10, 1);
        opened(&mut tabs, 11, 1);
        tabs.select(10);
        tabs.remove(10);
        assert_eq!(tabs.active().id, 11);
        tabs.remove(11);
        assert_eq!(tabs.active().id, 1);
        tabs.select(3);
        tabs.remove(3);
        assert_eq!(tabs.active().id, 2);
        tabs.remove(1);
        assert_eq!((tabs.active().id, tabs.len()), (2, 1));
    }

    #[test]
    fn pinned_tabs_stay_first() {
        let mut tabs = tabs(4);
        tabs.select(3);
        tabs.set_pinned(3, true);
        tabs.set_pinned(4, true);
        assert_eq!(order(&tabs), [3, 4, 1, 2]);
        assert_eq!(tabs.active().id, 3);
        tabs.move_to(3, 3);
        assert_eq!(order(&tabs), [4, 3, 1, 2]);
        tabs.move_to(2, 0);
        assert_eq!(order(&tabs), [4, 3, 2, 1]);
        tabs.set_pinned(4, false);
        assert_eq!(order(&tabs), [3, 4, 2, 1]);
        opened(&mut tabs, 10, 3);
        assert_eq!(order(&tabs), [3, 10, 4, 2, 1]);
        assert_eq!(tabs.active().id, 3);
    }

    #[test]
    fn neighbors_start_over() {
        let mut tabs = tabs(3);
        tabs.select(3);
        assert_eq!((tabs.neighbor(1), tabs.neighbor(-1)), (1, 2));
    }
}
