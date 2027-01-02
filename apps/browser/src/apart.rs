//! Pages in processes of their own, for those who asked for that.
//!
//! This does for the window what the thread in [`crate::pages`] does otherwise: it
//! takes each [`Order`] to the process that has the tab, and tells what comes from
//! there. Cookies, stored data and connections stay in this process. See
//! [`crate::process`] for how both sides talk.

use crate::pages::{Area, Asking, News, Order, PaneId, SpaceId, TabId, Waker, Whose, next_id};
use crate::powers::Said;
use crate::process::{self, Event, Group, Process, tab_of};
use crate::spaces::FIRST;
use spook_engine::media::Mixer;
use spook_engine::{Needs, Permit, Services, Url, Visit, is_file, is_web};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

/// How long what serves pages may take to notice that they are gone.
const LETTING_GO: Duration = Duration::from_secs(2);
/// How long the first process may take to be there.
const BEGINNING: Duration = Duration::from_secs(20);
/// A page that takes forever must not keep the browser from quitting.
const SAVING: Duration = Duration::from_secs(8);

/// Whom an order is for.
enum For {
    Tab(TabId),
    Pane(PaneId),
    All,
}

fn target(order: &Order) -> For {
    match order {
        Order::Inspect(tab, ..)
        | Order::Open { tab, .. }
        | Order::Close(tab)
        | Order::Navigate(tab, ..)
        | Order::Reload(tab)
        | Order::Stop(tab)
        | Order::Go(tab, _)
        | Order::Find(tab, _)
        | Order::FindNext(tab, _)
        | Order::Files(tab, _)
        | Order::Pick(tab, _)
        | Order::Give(tab, ..)
        | Order::Arrive(tab, _)
        | Order::Download(tab, _)
        | Order::Print(tab, ..)
        | Order::SignIn(tab, ..)
        | Order::AskToClose(tab)
        | Order::ExitFullscreen(tab, _)
        | Order::PointerLock(tab, _)
        | Order::Gamepad(tab, ..)
        | Order::RelativeMotion(tab, ..)
        | Order::Drop(tab, ..)
        | Order::Broke(tab)
        | Order::Noticed(tab, ..)
        | Order::Media(tab, _)
        | Order::Assist(tab, ..)
        | Order::Wake(tab) => For::Tab(*tab),
        Order::Show(pane, _)
        | Order::Area(pane, _)
        | Order::Moved(pane, ..)
        | Order::Left(pane)
        | Order::Pressed(pane, ..)
        | Order::Released(pane, ..)
        | Order::Wheel(pane, ..)
        | Order::KeyPressed(pane, _)
        | Order::KeyReleased(pane, _)
        | Order::ClipboardKey(pane, ..)
        | Order::CancelKey(pane)
        | Order::ReplayEdit { pane, .. }
        | Order::Hovering(pane, _)
        | Order::Dropping(pane, _)
        | Order::Focused(pane, _)
        | Order::Missed(pane)
        | Order::Paste(pane, _)
        | Order::Compose { pane, .. }
        | Order::FinishComposing(pane)
        | Order::Copy { pane, .. }
        | Order::SelectAll(pane)
        | Order::SiteData(pane, _)
        | Order::Taken(pane) => For::Pane(*pane),
        Order::Zooms(..)
        | Order::Permits(..)
        | Order::Grant(..)
        | Order::DevicesChanged
        | Order::PrefersDark(_)
        | Order::Needs(_)
        | Order::Caret(_)
        | Order::Listen(_)
        | Order::ForgetSite(..)
        | Order::PaneClosed(_)
        | Order::Space(..)
        | Order::CloseSpace(_)
        | Order::Save(_)
        | Order::Quit => For::All,
    }
}

/// What the browser knows of a tab, to take it to another process.
struct Held {
    group: Group,
    /// Where it was opened from, if it is private.
    space: SpaceId,
    visits: Vec<Visit>,
    current: usize,
}

/// All processes, and what is where.
pub struct Apart {
    /// Those of the spaces that were opened, and those of private tabs for as long
    /// as there are any.
    services: RefCell<HashMap<Whose, Services>>,
    /// Those that broke are not here, until there is a new tab.
    processes: RefCell<HashMap<Group, Process>>,
    tabs: RefCell<HashMap<TabId, Held>>,
    /// Which tab a pane shows.
    panes: RefCell<HashMap<PaneId, TabId>>,
    /// The space that was shown last. It keeps a process without any tabs, so that
    /// the next one opens at once.
    front: Cell<SpaceId>,
    /// How many processes there were.
    count: Cell<u64>,
    events: Receiver<Event>,
    outbox: Sender<Event>,
    /// What came while waiting for something else.
    early: RefCell<VecDeque<News>>,
    settings: RefCell<Settings>,
    speakers: Option<Arc<Mixer>>,
    /// Whether anything will be there after a restart.
    pub keeps_data: bool,
    /// Tells the window that something happened, from any thread.
    wake: Waker,
    /// What a script waits for, and in which tab.
    asking: Asking,
    /// What still has to be written, by the number of the last [`Process::save`].
    saving: RefCell<(u64, Vec<u64>)>,
}

/// What a new process has to know.
#[derive(Default)]
struct Settings {
    areas: HashMap<PaneId, Area>,
    /// Whether the window of each has the focus.
    focus: HashMap<PaneId, bool>,
    zooms: HashMap<Whose, BTreeMap<String, f32>>,
    permits: HashMap<Whose, Said>,
    prefers_dark: Option<bool>,
    needs: Option<Needs>,
    has_caret: Option<bool>,
    is_heard: Option<bool>,
}

impl Settings {
    fn note(&mut self, order: &Order) {
        match order {
            Order::Area(pane, area) => _ = self.areas.insert(*pane, *area),
            Order::Focused(pane, has_focus) => _ = self.focus.insert(*pane, *has_focus),
            Order::PaneClosed(pane) => {
                self.areas.remove(pane);
                self.focus.remove(pane);
            }
            Order::Zooms(whose, zooms) => _ = self.zooms.insert(*whose, zooms.clone()),
            Order::Permits(whose, said) => _ = self.permits.insert(*whose, said.clone()),
            Order::PrefersDark(dark) => self.prefers_dark = Some(*dark),
            Order::Needs(needs) => self.needs = Some(*needs),
            Order::Caret(has_caret) => self.has_caret = Some(*has_caret),
            Order::Listen(is_heard) => self.is_heard = Some(*is_heard),
            _ => {}
        }
    }

    fn permits(&self, whose: Whose) -> Order {
        Order::Permits(whose, self.permits.get(&whose).cloned().unwrap_or_default())
    }

    fn orders(&self, group: Group) -> Vec<Order> {
        // Panes have an area once they show something.
        let zooms = self.zooms.get(&group.whose).cloned().map(|zooms| Order::Zooms(group.whose, zooms));
        let mut orders = vec![self.permits(group.whose)];
        orders.extend(zooms);
        orders.extend(self.prefers_dark.map(Order::PrefersDark));
        orders.extend(self.needs.map(Order::Needs));
        orders.extend(self.has_caret.map(Order::Caret));
        orders.extend(self.is_heard.map(Order::Listen));
        orders
    }
}

/// Cookies, stored data and the network. They are kept in `profile`, or forgotten
/// without one.
pub fn services(profile: Option<&Path>) -> Services {
    match profile.map(Services::with_profile) {
        Some(Ok(services)) => services,
        Some(Err(error)) => {
            eprintln!("cannot open the profile: {error}");
            Services::default()
        }
        None => Services::default(),
    }
}

/// Writes cookies to disk a moment after they change.
fn save_cookies(services: &Services) -> std::io::Result<()> {
    let (sender, changes) = channel();
    services.cookies.watch(Box::new(move || sender.send(()).is_ok()));
    let browser = Arc::downgrade(&services.browser);
    let run = move || {
        while changes.recv().is_ok() {
            std::thread::sleep(Duration::from_secs(1));
            changes.try_iter().for_each(drop);
            let Some(browser) = browser.upgrade() else { return };
            browser.save(true);
        }
    };
    std::thread::Builder::new().name("cookies".into()).spawn(run).map(|_| ())
}

/// Waits until nobody else has these, as whoever serves a process notices a bit
/// later that it is gone.
fn have_alone(services: &Services) {
    let end = Instant::now() + LETTING_GO;
    while Arc::strong_count(&services.browser) > 1 && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(2));
    }
}

impl Drop for Apart {
    /// Another browser can have the files after this.
    fn drop(&mut self) {
        self.processes.get_mut().clear();
        let services = self.services.get_mut();
        services.values().for_each(have_alone);
        // It waits for the first space, and expects all of them to be free then.
        services.retain(|whose, _| *whose == Whose::Space(FIRST));
    }
}

impl Apart {
    /// Fails if pages cannot be kept away from files and the system, as then none
    /// may be shown.
    pub fn start(
        wake: Waker,
        profile: Option<&Path>,
        speakers: Option<Arc<Mixer>>,
        asking: Asking,
    ) -> io::Result<Self> {
        let services = services(profile);
        let (outbox, events) = channel();
        let keeps_data = services.browser.keeps_data();
        if keeps_data {
            save_cookies(&services)?;
        }
        let pages = Self {
            services: RefCell::new([(Whose::Space(FIRST), services)].into()),
            front: Cell::new(FIRST),
            processes: RefCell::default(),
            tabs: RefCell::default(),
            panes: RefCell::default(),
            count: Cell::default(),
            events,
            outbox,
            early: RefCell::default(),
            settings: RefCell::default(),
            speakers,
            keeps_data,
            wake,
            asking,
            saving: RefCell::default(),
        };
        // Most start with a page of the web.
        let usual = Group { whose: Whose::Space(FIRST), is_files: false };
        pages.start_process(usual).map_err(|error| io::Error::other(error.to_string()))?;
        if !process::has_sandbox() {
            eprintln!("Pages run without a sandbox, which is only for developers.");
        } else if !pages.processes.borrow().get(&usual).is_some_and(|first| first.has_begun(BEGINNING)) {
            return Err(io::Error::other(
                "pages cannot be kept apart from the system here, so none will be loaded",
            ));
        }
        Ok(pages)
    }

    fn start_process(&self, group: Group) -> Result<(), spook_ipc::Error> {
        if self.processes.borrow().contains_key(&group) {
            return Ok(());
        }
        self.count.set(self.count.get() + 1);
        // A space that was not opened must not get the data of another one.
        let services = self.services.borrow_mut().entry(group.whose).or_default().clone();
        let (outbox, wake) = (self.outbox.clone(), self.wake.clone());
        let process = Process::start(self.count.get(), group, services, self.speakers.clone(), outbox, wake)?;
        let orders = self.settings.borrow().orders(group);
        orders.into_iter().for_each(|order| process.send(order));
        self.processes.borrow_mut().insert(group, process);
        Ok(())
    }

    /// Lets go of processes that nobody needs, without waiting for them.
    fn end_processes(&self) {
        let tabs = self.tabs.borrow();
        let usual = Group { whose: Whose::Space(self.front.get()), is_files: false };
        let is_used = |group: &Group| *group == usual || tabs.values().any(|held| held.group == *group);
        let unused: Vec<Process> =
            self.processes.borrow_mut().extract_if(|group, _| !is_used(group)).map(|(_, old)| old).collect();
        if !tabs.values().any(|held| held.group.whose == Whose::Private) {
            self.services.borrow_mut().remove(&Whose::Private);
        }
        if !unused.is_empty()
            && let Err(error) = std::thread::Builder::new().name("ends".into()).spawn(move || drop(unused))
        {
            // They were dropped here then.
            eprintln!("a process had to be waited for: {error}");
        }
    }

    pub fn send(&self, order: Order) {
        match order {
            Order::Space(space, directory) => return self.open_space(space, directory.as_deref()),
            Order::CloseSpace(space) => return self.close_space(space),
            // The process has it wait until it knows what was agreed on.
            Order::Grant(tell) => return tell(Permit::Granted),
            _ => {}
        }
        self.settings.borrow_mut().note(&order);
        match &order {
            // Tabs that broke only come back if the user wants that, so pages that
            // break each time do not go on forever.
            Order::Open { tab, space, is_private, history } => {
                let (visits, current) = history.clone().unwrap_or_default();
                let is_files = visits.get(current).is_some_and(|visit| is_file(&visit.url));
                let whose = if *is_private { Whose::Private } else { Whose::Space(*space) };
                let group = Group { whose, is_files };
                self.tabs.borrow_mut().insert(*tab, Held { group, space: *space, visits, current });
                if !self.has_process(*tab, group) {
                    return;
                }
            }
            Order::Navigate(tab, url, _) => self.bring(*tab, url),
            Order::Go(tab, by) => {
                let tabs = self.tabs.borrow();
                let target = tabs.get(tab).and_then(|held| {
                    held.visits.get(held.current.checked_add_signed(*by)?).map(|visit| visit.url.clone())
                });
                drop(tabs);
                if let Some(url) = target {
                    self.bring(*tab, &url);
                }
            }
            Order::Show(pane, tab) => return self.show(*pane, *tab),
            Order::PaneClosed(pane) => _ = self.panes.borrow_mut().remove(pane),
            Order::ForgetSite(whose, site) => self.forget_site(*whose, site.as_deref()),
            _ => {}
        }
        let gone = if let Order::Close(tab) = &order { Some(*tab) } else { None };
        self.pass_on(order);
        if let Some(tab) = gone {
            self.tabs.borrow_mut().remove(&tab);
            self.end_processes();
        }
    }

    fn pass_on(&self, order: Order) {
        let processes = self.processes.borrow();
        let group_of = |tab: &TabId| self.tabs.borrow().get(tab).map(|held| held.group);
        let group = match (target(&order), &order) {
            // The pane shows something of the browser then.
            (_, Order::SiteData(_, whose)) => Some(Group { whose: *whose, is_files: false }),
            (For::Tab(tab), _) => group_of(&tab),
            (For::Pane(pane), _) => self.panes.borrow().get(&pane).and_then(group_of),
            (For::All, order) => {
                for (group, process) in &*processes {
                    match order {
                        Order::Zooms(whose, zooms) if *whose == group.whose => {
                            process.send(Order::Zooms(*whose, zooms.clone()));
                        }
                        Order::Permits(whose, said) if *whose == group.whose => {
                            process.send(Order::Permits(*whose, said.clone()));
                        }
                        Order::ForgetSite(whose, site) if *whose == group.whose => {
                            process.send(Order::ForgetSite(*whose, site.clone()));
                        }
                        Order::DevicesChanged => process.send(Order::DevicesChanged),
                        Order::Listen(is_heard) => process.send(Order::Listen(*is_heard)),
                        Order::PrefersDark(dark) => process.send(Order::PrefersDark(*dark)),
                        Order::Needs(needs) => process.send(Order::Needs(*needs)),
                        Order::Caret(has_caret) => process.send(Order::Caret(*has_caret)),
                        Order::PaneClosed(pane) => process.send(Order::PaneClosed(*pane)),
                        _ => {}
                    }
                }
                return;
            }
        };
        if let Some(process) = group.and_then(|group| processes.get(&group)) {
            process.send(order);
        }
    }

    /// Starts the process for a tab if there is none, or says that the tab broke.
    fn has_process(&self, tab: TabId, group: Group) -> bool {
        if let Err(error) = self.start_process(group) {
            eprintln!("pages do not work: {error}");
            self.tabs.borrow_mut().remove(&tab);
            self.early.borrow_mut().push_back(News::Broken(tab));
            (self.wake)();
            return false;
        }
        true
    }

    /// Takes a tab to the process that shows an address. It does not go there
    /// yet, but has its history.
    fn bring(&self, tab: TabId, url: &Url) {
        // Others are shown wherever the tab is.
        let is_files = is_file(url);
        if !is_files && !is_web(url) {
            return;
        }
        let new = match self.tabs.borrow().get(&tab) {
            Some(held) if held.group.is_files != is_files => Group { is_files, ..held.group },
            _ => return,
        };
        let shown = |(pane, shown): (&PaneId, &TabId)| (*shown == tab).then_some(*pane);
        let panes: Vec<PaneId> = self.panes.borrow().iter().filter_map(shown).collect();
        panes.iter().for_each(|pane| self.pass_on(Order::Show(*pane, None)));
        self.pass_on(Order::Close(tab));
        let (history, space) = {
            let mut tabs = self.tabs.borrow_mut();
            let Some(held) = tabs.get_mut(&tab) else { return };
            held.group = new;
            ((!held.visits.is_empty()).then(|| (held.visits.clone(), held.current)), held.space)
        };
        self.asking.borrow_mut().take_if(|(asking, _)| *asking == tab);
        // The new process does not know that anything played, and the devices closed.
        self.early.borrow_mut().extend([News::Plays(tab, None), News::Records(tab, [false; 2])]);
        if self.has_process(tab, new) {
            self.pass_on(Order::Open { tab, space, is_private: new.whose == Whose::Private, history });
            panes.iter().for_each(|pane| self.show(*pane, Some(tab)));
        }
        self.end_processes();
    }

    fn show(&self, pane: PaneId, tab: Option<TabId>) {
        let group_of = |tab: TabId| self.tabs.borrow().get(&tab).map(|held| held.group);
        let old = self.panes.borrow().get(&pane).copied();
        if tab.is_none() || old.and_then(group_of) != tab.and_then(group_of) {
            self.pass_on(Order::Show(pane, None));
        }
        let mut panes = self.panes.borrow_mut();
        match tab {
            Some(tab) => panes.insert(pane, tab),
            None => panes.remove(&pane),
        };
        drop(panes);
        if let Some(tab) = tab {
            let area = self.settings.borrow().areas.get(&pane).copied();
            if let Some(area) = area {
                self.pass_on(Order::Area(pane, area));
            }
            let has_focus = self.settings.borrow().focus.get(&pane).copied();
            if let Some(has_focus) = has_focus {
                self.pass_on(Order::Focused(pane, has_focus));
            }
            self.pass_on(Order::Show(pane, Some(tab)));
            if let Some(Whose::Space(space)) = group_of(tab).map(|group| group.whose)
                && self.front.replace(space) != space
            {
                self.end_processes();
            }
        }
    }

    /// Pages only forget what they have themselves.
    fn forget_site(&self, whose: Whose, site: Option<&str>) {
        if let Some(services) = self.services.borrow().get(&whose) {
            let sites = site.map_or_else(|| services.sites(), |site| [site.to_owned()].into());
            sites.iter().for_each(|site| services.browser.forget_site(site));
        }
    }

    /// Has a space keep its data in a directory, or forget it without one. This
    /// comes before anything else about it. The first one is there from the start.
    pub fn open_space(&self, space: SpaceId, directory: Option<&Path>) {
        let whose = Whose::Space(space);
        // Opening a directory again would only let this read it.
        if space == FIRST || self.services.borrow().contains_key(&whose) {
            return;
        }
        let opened = directory.map(Services::with_profile).transpose().and_then(|services| {
            let services = services.unwrap_or_default();
            if services.browser.keeps_data() {
                save_cookies(&services)?;
            }
            Ok(services)
        });
        let why = match &opened {
            Ok(services) if directory.is_none() || services.browser.keeps_data() => None,
            Ok(_) => Some("another browser uses it".to_owned()),
            Err(error) => Some(error.to_string()),
        };
        self.services.borrow_mut().insert(whose, opened.unwrap_or_default());
        if let Some(why) = why {
            self.early.borrow_mut().push_back(News::SpaceForgets(space, why));
            (self.wake)();
        }
    }

    /// Closes all pages of a space, see [`News::SpaceClosed`].
    pub fn close_space(&self, space: SpaceId) {
        let whose = Whose::Space(space);
        self.tabs.borrow_mut().retain(|_, held| held.group.whose != whose);
        self.panes.borrow_mut().retain(|_, tab| self.tabs.borrow().contains_key(tab));
        let processes: Vec<Process> = self
            .processes
            .borrow_mut()
            .extract_if(|group, _| group.whose == whose)
            .map(|(_, old)| old)
            .collect();
        let services = self.services.borrow_mut().remove(&whose);
        self.settings.borrow_mut().zooms.remove(&whose);
        self.settings.borrow_mut().permits.remove(&whose);
        let (outbox, wake) = (self.outbox.clone(), self.wake.clone());
        // Its files are open until all of this is gone, which can take a while.
        let close = move || {
            drop(processes);
            if let Some(services) = services {
                have_alone(&services);
                services.browser.save(true);
                services.browser.finish();
            }
            // This only fails once the window is gone.
            let _ = outbox.send(Event::SpaceClosed(space));
            wake();
        };
        if let Err(error) = std::thread::Builder::new().name("closes".into()).spawn(close) {
            // The next start removes the files then.
            eprintln!("a space could not be closed: {error}");
        }
    }

    /// The process that a tab is in.
    #[cfg(test)]
    pub fn process_of(&self, tab: TabId) -> Option<u64> {
        let group = self.tabs.borrow().get(&tab)?.group;
        self.processes.borrow().get(&group).map(|process| process.number)
    }

    #[cfg(test)]
    pub fn count(&self) -> usize {
        self.processes.borrow().len()
    }

    #[cfg(test)]
    pub fn kill(&self) {
        self.processes.borrow().values().for_each(Process::kill);
    }

    /// Lets another frame be drawn where this one was.
    pub fn give_back(&self, pane: PaneId, pixels: Vec<u8>) {
        let tab = self.panes.borrow().get(&pane).copied();
        let group = tab.and_then(|tab| self.tabs.borrow().get(&tab).map(|held| held.group));
        // Another one starts with new memory.
        let processes = self.processes.borrow();
        if let Some(process) = group.and_then(|group| processes.get(&group)) {
            process.give_back(pane, pixels);
        }
    }

    pub fn next(&self) -> Option<News> {
        loop {
            if let Some(news) = self.early.borrow_mut().pop_front() {
                return Some(news);
            }
            let event = self.events.try_recv().ok()?;
            self.take(event);
        }
    }

    /// Waits for news, for a while.
    pub fn wait(&self, limit: Duration) -> Option<News> {
        let end = Instant::now() + limit;
        loop {
            if let Some(news) = self.early.borrow_mut().pop_front() {
                return Some(news);
            }
            let event = self.events.recv_timeout(end.saturating_duration_since(Instant::now())).ok()?;
            self.take(event);
        }
    }

    fn take(&self, event: Event) {
        match event {
            Event::News(number, news) => self.take_news(number, news),
            Event::SpaceClosed(space) => self.early.borrow_mut().push_back(News::SpaceClosed(space)),
            Event::Saved(number, id) => {
                let (current, left) = &mut *self.saving.borrow_mut();
                left.retain(|own| (*current, *own) != (id, number));
            }
            Event::Gone(number) => {
                self.saving.borrow_mut().1.retain(|own| *own != number);
                let mut processes = self.processes.borrow_mut();
                let gone = processes.iter().find(|(_, process)| process.number == number);
                let Some(group) = gone.map(|(group, _)| *group) else { return };
                processes.remove(&group);
                drop(processes);
                let mut early = self.early.borrow_mut();
                self.tabs.borrow_mut().retain(|tab, held| {
                    if held.group == group {
                        self.asking.borrow_mut().take_if(|(asking, _)| asking == tab);
                        early.push_back(News::Broken(*tab));
                    }
                    held.group != group
                });
            }
        }
    }

    fn take_news(&self, number: u64, mut news: News) {
        // A tab may be somewhere else by now.
        let is_there = |tab: &TabId| {
            let group = self.tabs.borrow().get(tab).map(|held| held.group);
            group.filter(|group| self.processes.borrow().get(group).is_some_and(|own| own.number == number))
        };
        let group = tab_of(&news).map(|tab| is_there(&tab));
        if group == Some(None) {
            return;
        }
        match &mut news {
            News::State(tab, state) => {
                if let Some(held) = self.tabs.borrow_mut().get_mut(tab) {
                    held.visits.clone_from(&state.visits);
                    held.current = state.current;
                }
            }
            News::Opened { opener, tab, .. } => {
                let mut tabs = self.tabs.borrow_mut();
                let from = tabs.get(opener).map(|held| (held.group, held.space));
                let Some((group, space)) = from.filter(|_| !tabs.contains_key(tab)) else { return };
                tabs.insert(*tab, Held { group, space, visits: Vec::new(), current: 0 });
            }
            News::Broken(tab) => {
                self.tabs.borrow_mut().remove(tab);
            }
            _ => {}
        }
        match news {
            News::Leaves(tab, departure) => {
                self.bring(tab, departure.url());
                self.pass_on(Order::Arrive(tab, departure));
            }
            news => self.early.borrow_mut().push_back(news),
        }
    }

    /// Has everything written to disk. The states of all tabs are news then.
    pub fn save(&self) {
        let id = next_id();
        let all = self.processes.borrow().values().map(|process| process.number).collect();
        self.saving.replace((id, all));
        self.processes.borrow().values().for_each(|process| process.save(id));
        let end = Instant::now() + SAVING;
        while !self.saving.borrow().1.is_empty() {
            let left = end.saturating_duration_since(Instant::now());
            let Ok(event) = self.events.recv_timeout(left) else { break };
            self.take(event);
        }
        for services in self.services.borrow().values() {
            services.browser.save(true);
            services.browser.finish();
        }
    }
}
