//! Pages in processes of their own, for those who asked for that.
//!
//! This does for the window what the thread in [`crate::pages`] does otherwise: it
//! takes each [`Order`] to the process that has the tab, and tells what comes from
//! there. Cookies, stored data and connections stay in this process. See
//! [`crate::process`] for how both sides talk.
//!
//! Each site has a process of its own, so a tab is in another one whenever it goes to
//! another site. Until there is something to see, the last page stays. After that, it
//! sleeps where it is, so that the way back is short.

use crate::pages::{Area, Asking, News, Order, PaneId, SpaceId, State, TabId, Waker, Whose, next_id};
use crate::platform::memory::{self, Pressure};
use crate::powers::Said;
use crate::process::{self, Event, Group, Outside, Process, Spare, tab_of};
use crate::spaces::FIRST;
use spook_engine::media::Mixer;
use spook_engine::{
    Departure, Modifiers, Needs, Parcel, Permit, Services, SiteData, Url, Visit, about, elsewhere, is_web,
    number_elsewhere,
};
use spook_remote::{Handover, Home};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// How long what serves pages may take to notice that they are gone.
const LETTING_GO: Duration = Duration::from_secs(2);
/// How long the first process may take to be there.
const BEGINNING: Duration = Duration::from_secs(20);
/// A page that takes forever must not keep the browser from quitting.
const SAVING: Duration = Duration::from_secs(8);

/// When a process for the next site starts. What needed the last one goes first.
const AHEAD: Duration = Duration::from_millis(300);
/// How many processes keep pages of a tab for going back.
const MAX_ASLEEP: usize = 3;
/// How many processes there are for each GB that the computer has, before those that nobody
/// needs now go. There can be more if all are needed.
const FOR_EACH_GB: u64 = 4;
const FEWEST: u64 = 12;
/// How long nobody looked at a tab whose page may go.
const UNSEEN: Duration = Duration::from_secs(30 * 60);
/// When to ask a page again that had to stay, and how long one may take to answer.
const AGAIN: Duration = Duration::from_secs(5 * 60);
const ANSWERING: Duration = Duration::from_secs(20);
/// How often to look whether memory is short.
const LOOKING: Duration = Duration::from_secs(5);
/// How many ports can go from one process to another.
const MAX_WIRES: usize = 10_000;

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
        | Order::Arrive(tab, ..)
        | Order::Sleep(tab)
        | Order::Rouse(tab, ..)
        | Order::Related(tab, ..)
        | Order::Mail(tab, _)
        | Order::Remember(tab, _)
        | Order::Cut(tab)
        | Order::Rest(tab)
        | Order::Keep(tab, _)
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
        | Order::Port(..)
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

/// What the browser knows of a tab.
struct Held {
    whose: Whose,
    /// Where it was opened from, if it is private.
    space: SpaceId,
    /// Where its page is. Nowhere as long as nobody wanted to see one.
    shown: Option<Group>,
    /// Where it goes, as long as there is nothing to see.
    coming: Option<Group>,
    /// Where pages for going back are, with the numbers of what was in the history then.
    /// The last one was left last.
    asleep: Vec<(Group, Vec<u64>)>,
    /// The window that opened it, by its tab and the frames there, as long as the two
    /// know each other. That is in the process that the tab began in, so it stays there.
    opener: Option<(TabId, Vec<u64>)>,
    opened_in: Option<Group>,
    /// The `sessionStorage` of each site that is not there any more.
    session: HashMap<Home, Vec<(String, String)>>,
    /// Whether a script opened it, and so may close it.
    is_from_script: bool,
    /// The history, with a number for each entry. Processes only know the addresses
    /// that they can show, and these numbers for all others.
    visits: Vec<(Visit, u64)>,
    current: usize,
    /// What its page told last.
    state: State,
    /// The number of the last order to go somewhere, and that of the last one which the
    /// page that is shown will never hear of.
    sent: u64,
    skipped: u64,
    /// Whether the user sent it where it goes, past the page.
    is_led: bool,
    /// When somebody last saw it, and when its page said that it has to stay.
    seen_at: Instant,
    stayed: Option<Instant>,
    /// Whether it stays in any case, as the user wants that.
    is_kept: bool,
    plays: bool,
}

impl Held {
    fn new(whose: Whose, space: SpaceId) -> Self {
        Self {
            whose,
            space,
            shown: None,
            coming: None,
            asleep: Vec::new(),
            opener: None,
            opened_in: None,
            session: HashMap::new(),
            is_from_script: false,
            visits: Vec::new(),
            current: 0,
            state: State::default(),
            sent: 0,
            skipped: 0,
            is_led: false,
            seen_at: Instant::now(),
            stayed: None,
            is_kept: false,
            plays: false,
        }
    }

    /// Everywhere that it is.
    fn groups(&self) -> impl Iterator<Item = &Group> {
        let asleep = self.asleep.iter().map(|(group, _)| group);
        self.shown.iter().chain(&self.coming).chain(asleep)
    }

    /// Where it can be seen, or will be.
    fn seen(&self) -> impl Iterator<Item = &Group> {
        self.shown.iter().chain(&self.coming)
    }

    /// Whose process shows an address in this tab. Some are shown wherever it is.
    fn group_for(&self, tab: TabId, url: &Url) -> Group {
        match Home::of(&about(url)) {
            None if let Some(shown) = &self.shown => shown.clone(),
            None | Some(Home::Nobody) => Group { whose: self.whose, home: Home::Nobody, alone: Some(tab) },
            Some(home) => Group { whose: self.whose, home, alone: None },
        }
    }

    fn numbers(&self) -> Vec<u64> {
        self.visits.iter().map(|(_, number)| *number).collect()
    }

    /// The history as far as a process may know it.
    fn history_for(&self, group: &Group) -> Vec<Visit> {
        let tell = |(visit, number): &(Visit, u64)| {
            if group.home.has(&about(&visit.url)) {
                return visit.clone();
            }
            Visit { url: elsewhere(*number), title: String::new(), scroll: 0.0 }
        };
        self.visits.iter().map(tell).collect()
    }

    /// Takes in what the page told, and fills in what it does not know.
    fn note(&mut self, state: &mut State) {
        let find = |(at, visit): (usize, &Visit)| {
            if let Some(number) = number_elsewhere(&visit.url) {
                return self.visits.iter().find(|(_, own)| *own == number).cloned();
            }
            let same = self.visits.get(at).filter(|(own, _)| own.url == visit.url);
            Some((visit.clone(), same.map_or_else(next_id, |(_, number)| *number)))
        };
        // Otherwise the page made something up.
        if let Some(visits) = state.visits.iter().enumerate().map(find).collect() {
            self.visits = visits;
            self.current = state.current.min(self.visits.len().saturating_sub(1));
        }
        state.visits = self.visits.iter().map(|(visit, _)| visit.clone()).collect();
        state.current = self.current;
        state.followed = state.followed.max(self.skipped);
        self.state.clone_from(state);
    }
}

/// How many processes a computer with this much memory has before some go.
fn most_for(bytes: Option<u64>) -> usize {
    (bytes.unwrap_or_default().div_ceil(1 << 30) * FOR_EACH_GB).max(FEWEST) as usize
}

/// Says so for as long as memory is short, and once when it is not any more.
fn look_at_memory(looks: &Arc<()>, outbox: Sender<Event>, wake: Waker) {
    let looks = Arc::downgrade(looks);
    let look = move || {
        let mut last = Pressure::None;
        while looks.strong_count() > 0 {
            std::thread::sleep(LOOKING);
            let now = memory::pressure();
            if now.max(last) > Pressure::None {
                if outbox.send(Event::Short(now)).is_err() {
                    return;
                }
                wake();
            }
            last = now;
        }
    };
    if let Err(error) = std::thread::Builder::new().name("memory".into()).spawn(look) {
        eprintln!("nobody looks at the memory: {error}");
    }
}

/// All processes, and what is where.
pub struct Apart {
    /// Those of the spaces that were opened, and those of private tabs for as long
    /// as there are any.
    services: RefCell<HashMap<Whose, Services>>,
    /// Those that broke are not here, until there is a new tab.
    processes: RefCell<HashMap<Group, Process>>,
    /// Those that still write what their pages stored. The next one of the site has to
    /// wait for that, as it would not find it, and two would write at once.
    ending: RefCell<HashMap<Group, JoinHandle<()>>>,
    tabs: RefCell<HashMap<TabId, Held>>,
    /// Which tab a pane shows.
    panes: RefCell<HashMap<PaneId, TabId>>,
    /// Which one it showed last, as its window may only be hidden.
    last: RefCell<HashMap<PaneId, TabId>>,
    /// The page that was asked whether it can go, its process, and when that was.
    resting: RefCell<Option<(TabId, Group, Instant)>>,
    /// How many processes there may be, and how long nobody looked at what goes.
    most: Cell<usize>,
    unseen: Cell<Duration>,
    pressure: Cell<Pressure>,
    /// Who looks at the memory stops once this is gone.
    _looks: Arc<()>,
    /// A process that started ahead, so that the next site does not wait for one.
    spare: RefCell<Option<Spare>>,
    /// The answers that are for other processes than those that asked.
    handover: Handover,
    /// How many processes there were.
    count: Cell<u64>,
    events: Receiver<Event>,
    outbox: Sender<Event>,
    /// What came while waiting for something else.
    early: RefCell<VecDeque<News>>,
    /// What the window wants to know of stored data.
    listing: RefCell<Option<Listing>>,
    /// The processes at both ends of each port that goes from one to another.
    wires: RefCell<HashMap<u64, [u64; 2]>>,
    /// How many times each process was asked for that without an answer.
    asked: RefCell<HashMap<u64, usize>>,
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

/// What sites stored, as far as it is known.
struct Listing {
    pane: PaneId,
    whose: Whose,
    /// The processes that did not answer yet.
    waiting: HashSet<u64>,
    /// Whose data those say themselves.
    homes: Vec<Home>,
    found: Vec<SiteData>,
}

/// What a new process has to know.
#[derive(Default)]
struct Settings {
    areas: HashMap<PaneId, Area>,
    /// Whether the window of each has the focus.
    focus: HashMap<PaneId, bool>,
    /// Where the mouse is in each, as it may never move again.
    mice: HashMap<PaneId, (f32, f32, Modifiers)>,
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
            Order::Moved(pane, x, y, modifiers, _) => {
                self.mice.insert(*pane, (*x, *y, *modifiers));
            }
            Order::Left(pane) => _ = self.mice.remove(pane),
            Order::PaneClosed(pane) => {
                self.mice.remove(pane);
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

    fn orders(&self, group: &Group) -> Vec<Order> {
        // Panes have an area once they show something.
        let permits = self.permits.get(&group.whose).cloned().unwrap_or_default();
        let zooms = self.zooms.get(&group.whose).map(|zooms| zooms_for(group, zooms));
        let mut orders = vec![permits_for(group, &permits)];
        orders.extend(zooms);
        orders.extend(self.prefers_dark.map(Order::PrefersDark));
        orders.extend(self.needs.map(Order::Needs));
        orders.extend(self.has_caret.map(Order::Caret));
        orders.extend(self.is_heard.map(Order::Listen));
        orders
    }
}

/// What the user said to the sites of a process. It does not get to know of others.
fn permits_for(group: &Group, said: &Said) -> Order {
    let is_own = |site: &&String| Url::parse(site).is_ok_and(|site| group.home.has(&site));
    let own = said.keys().filter(is_own).map(|site| (site.clone(), said[site].clone()));
    Order::Permits(group.whose, own.collect())
}

fn zooms_for(group: &Group, zooms: &BTreeMap<String, f32>) -> Order {
    let own = zooms.iter().filter(|(host, _)| group.home.has_host(host));
    Order::Zooms(group.whose, own.map(|(host, zoom)| (host.clone(), *zoom)).collect())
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
        let looks = Arc::new(());
        look_at_memory(&looks, outbox.clone(), wake.clone());
        let pages = Self {
            services: RefCell::new([(Whose::Space(FIRST), services)].into()),
            spare: RefCell::default(),
            handover: Handover::default(),
            processes: RefCell::default(),
            ending: RefCell::default(),
            tabs: RefCell::default(),
            panes: RefCell::default(),
            last: RefCell::default(),
            resting: RefCell::default(),
            most: Cell::new(most_for(memory::total())),
            unseen: Cell::new(UNSEEN),
            pressure: Cell::default(),
            _looks: looks,
            count: Cell::default(),
            events,
            outbox,
            early: RefCell::default(),
            listing: RefCell::default(),
            wires: RefCell::default(),
            asked: RefCell::default(),
            settings: RefCell::default(),
            speakers,
            keeps_data,
            wake,
            asking,
            saving: RefCell::default(),
        };
        let failed = |error: spook_ipc::Error| io::Error::other(error.to_string());
        let mut first = Spare::start().map_err(failed)?;
        if !process::has_sandbox() {
            eprintln!("Pages run without a sandbox, which is only for developers.");
        } else if !first.has_begun(BEGINNING) {
            return Err(io::Error::other(
                "pages cannot be kept apart from the system here, so none will be loaded",
            ));
        }
        pages.spare.replace(Some(first));
        Ok(pages)
    }

    fn start_process(&self, group: &Group) -> Result<(), spook_ipc::Error> {
        if self.processes.borrow().contains_key(group) {
            return Ok(());
        }
        if let Some(last) = self.ending.borrow_mut().remove(group) {
            // Whatever went wrong there is over as well.
            let _ = last.join();
        }
        let mut ahead = self.spare.take();
        let ahead = ahead.take_if(Spare::is_alive);
        let spare = ahead.map_or_else(Spare::start, Ok)?;
        self.start_ahead();
        self.count.set(self.count.get() + 1);
        // A space that was not opened must not get the data of another one.
        let services = self.services.borrow_mut().entry(group.whose).or_default().clone();
        let outside = Outside {
            services,
            speakers: self.speakers.clone(),
            handover: self.handover.clone(),
            events: self.outbox.clone(),
            wake: self.wake.clone(),
        };
        let process = Process::start(spare, self.count.get(), group.clone(), outside)?;
        let orders = self.settings.borrow().orders(group);
        orders.into_iter().for_each(|order| process.send(order));
        self.processes.borrow_mut().insert(group.clone(), process);
        // Whatever starts here is not noted in its tab yet.
        if self.processes.borrow().len() > self.most.get() {
            let _ = self.outbox.send(Event::Short(self.pressure.get()));
            (self.wake)();
        }
        Ok(())
    }

    /// Has a process for the next site.
    fn start_ahead(&self) {
        let outbox = self.outbox.clone();
        let start = move || {
            std::thread::sleep(AHEAD);
            // Whoever needs one tries again, and says what is wrong. Without a window,
            // it ends at once.
            if let Ok(spare) = Spare::start() {
                let _ = outbox.send(Event::Spare(spare));
            }
        };
        if let Err(error) = std::thread::Builder::new().name("ahead".into()).spawn(start) {
            eprintln!("no process could be started ahead: {error}");
        }
    }

    /// Lets go of processes that nobody needs, without waiting for them.
    fn end_processes(&self) {
        let tabs = self.tabs.borrow();
        let is_used = |group: &Group| tabs.values().any(|held| held.groups().any(|own| own == group));
        let mut ending = self.ending.borrow_mut();
        ending.retain(|_, last| !last.is_finished());
        let mut processes = self.processes.borrow_mut();
        for (group, old) in processes.extract_if(|group, old| !is_used(group) && !old.is_saving()) {
            match std::thread::Builder::new().name("ends".into()).spawn(move || drop(old)) {
                Ok(end) => _ = ending.insert(group, end),
                // It was dropped here then.
                Err(error) => eprintln!("a process had to be waited for: {error}"),
            }
        }
        if !tabs.values().any(|held| held.whose == Whose::Private) {
            self.services.borrow_mut().remove(&Whose::Private);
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
        match order {
            // Tabs that broke only come back if the user wants that, so pages that
            // break each time do not go on forever.
            Order::Open { tab, space, is_private, history } => {
                let whose = if is_private { Whose::Private } else { Whose::Space(space) };
                let (visits, current) = history.unwrap_or_default();
                let visits = visits.into_iter().map(|visit| (visit, next_id())).collect();
                let held = Held { visits, current, ..Held::new(whose, space) };
                self.tabs.borrow_mut().insert(tab, held);
            }
            Order::Close(tab) => {
                let Some(held) = self.tabs.borrow_mut().remove(&tab) else { return };
                held.groups().for_each(|group| self.tell(group, Order::Close(tab)));
                self.cut(tab, held.opener.is_some(), held.whose);
                self.end_processes();
            }
            Order::Navigate(tab, url, number) => self.navigate(tab, url, number),
            Order::Reload(tab) => {
                self.stop_coming(tab);
                // There is nothing to load if it never was anywhere.
                if self.tabs.borrow().get(&tab).is_some_and(|held| !held.visits.is_empty()) {
                    self.settle(tab);
                }
                self.pass_on(Order::Reload(tab));
            }
            Order::Go(tab, by) => {
                self.stop_coming(tab);
                self.settle(tab);
                self.pass_on(Order::Go(tab, by));
            }
            Order::Stop(tab) => {
                self.stop_coming(tab);
                self.pass_on(Order::Stop(tab));
            }
            Order::Inspect(tab, ..) | Order::Download(tab, _) | Order::Print(tab, ..) => {
                self.settle(tab);
                self.pass_on(order);
            }
            Order::AskToClose(tab)
                if self.tabs.borrow().get(&tab).is_some_and(|held| held.shown.is_none()) =>
            {
                self.say(News::Objects(tab, false));
            }
            Order::Show(pane, tab) => self.show(pane, tab),
            Order::Keep(tab, is_kept) => {
                if let Some(held) = self.tabs.borrow_mut().get_mut(&tab) {
                    held.is_kept = is_kept;
                }
            }
            Order::PaneClosed(pane) => {
                self.last.borrow_mut().remove(&pane);
                self.panes.borrow_mut().remove(&pane);
                self.pass_on(Order::PaneClosed(pane));
            }
            Order::ForgetSite(whose, site) => self.forget_site(whose, site),
            Order::SiteData(pane, whose) => {
                let mut listing =
                    Listing { pane, whose, waiting: HashSet::new(), homes: Vec::new(), found: Vec::new() };
                let mut asked = self.asked.borrow_mut();
                for (group, process) in &*self.processes.borrow() {
                    if group.whose == whose {
                        process.send(Order::SiteData(pane, whose));
                        *asked.entry(process.number).or_default() += 1;
                        listing.waiting.insert(process.number);
                        listing.homes.push(group.home.clone());
                    }
                }
                drop(asked);
                self.listing.replace(Some(listing));
                self.list();
            }
            order => self.pass_on(order),
        }
    }

    /// Takes in what a process says that its site stored.
    fn take_list(&self, number: u64, all: Vec<SiteData>) {
        // Only the last answer is from after the last question.
        let is_last = self.asked.borrow_mut().get_mut(&number).is_some_and(|count| {
            *count = count.saturating_sub(1);
            *count == 0
        });
        if is_last
            && let Some(listing) = &mut *self.listing.borrow_mut()
            && listing.waiting.remove(&number)
        {
            listing.found.extend(all);
        }
        self.list();
    }

    /// Tells what sites stored, once everybody who knows something of it said so.
    fn list(&self) {
        let is_whole = |listing: &mut Listing| listing.waiting.is_empty();
        let Some(listing) = self.listing.borrow_mut().take_if(is_whole) else { return };
        let Listing { pane, whose, homes, found, .. } = listing;
        let has_owner = |key: &str| homes.iter().any(|home| home.has_key(key));
        let services = self.services.borrow();
        let own = services.get(&whose).map(|services| services.site_data(has_owner)).unwrap_or_default();
        let mut sites: BTreeMap<String, SiteData> = BTreeMap::new();
        for data in own.into_iter().chain(found) {
            let none = SiteData { site: data.site.clone(), cookies: 0, bytes: 0 };
            let site = sites.entry(data.site).or_insert(none);
            site.cookies += data.cookies;
            site.bytes = site.bytes.saturating_add(data.bytes);
        }
        let is_something = |data: &SiteData| data.cookies > 0 || data.bytes > 0;
        self.say(News::SiteData(pane, sites.into_values().filter(is_something).collect()));
    }

    /// Tells the window something that it does not wait for.
    fn say(&self, news: News) {
        self.early.borrow_mut().push_back(news);
        (self.wake)();
    }

    fn tell(&self, group: &Group, order: Order) {
        if let Some(process) = self.processes.borrow().get(group) {
            process.send(order);
        }
    }

    fn pass_on(&self, order: Order) {
        let shown = |tab: &TabId| self.tabs.borrow().get(tab).and_then(|held| held.shown.clone());
        let group = match target(&order) {
            For::Tab(tab) => shown(&tab),
            For::Pane(pane) => {
                let tab = self.panes.borrow().get(&pane).copied();
                // The next page has to know how large it will be.
                let coming = || self.tabs.borrow().get(&tab?)?.coming.clone();
                match (&order, coming()) {
                    (Order::Area(_, area), Some(coming)) => self.tell(&coming, Order::Area(pane, *area)),
                    (Order::Focused(_, has), Some(coming)) => self.tell(&coming, Order::Focused(pane, *has)),
                    _ => {}
                }
                tab.as_ref().and_then(shown)
            }
            For::All => {
                for (group, process) in &*self.processes.borrow() {
                    let order = match &order {
                        Order::Zooms(whose, zooms) if *whose == group.whose => zooms_for(group, zooms),
                        Order::Permits(whose, said) if *whose == group.whose => permits_for(group, said),
                        Order::ForgetSite(whose, site) if *whose == group.whose => {
                            Order::ForgetSite(*whose, site.clone())
                        }
                        Order::DevicesChanged => Order::DevicesChanged,
                        Order::Listen(is_heard) => Order::Listen(*is_heard),
                        Order::PrefersDark(dark) => Order::PrefersDark(*dark),
                        Order::Needs(needs) => Order::Needs(*needs),
                        Order::Caret(has_caret) => Order::Caret(*has_caret),
                        Order::PaneClosed(pane) => Order::PaneClosed(*pane),
                        _ => continue,
                    };
                    process.send(order);
                }
                return;
            }
        };
        if let Some(group) = group {
            self.tell(&group, order);
        }
    }

    /// The user wants a tab to go somewhere.
    fn navigate(&self, tab: TabId, url: Url, number: u64) {
        let (shown, group) = {
            let mut tabs = self.tabs.borrow_mut();
            let Some(held) = tabs.get_mut(&tab) else { return };
            held.sent = number;
            (held.shown.clone(), held.group_for(tab, &url))
        };
        match shown {
            None => {
                if self.place(tab, group) {
                    self.pass_on(Order::Navigate(tab, url, number));
                }
            }
            // The page may object, and says itself where it goes then.
            Some(shown) if shown == group || is_web(&url) => {
                self.stop_coming(tab);
                self.pass_on(Order::Navigate(tab, url, number));
            }
            // Nobody else can send a tab there, so it does not hear of it.
            Some(_) => {
                self.stop_coming(tab);
                self.pass_on(Order::Stop(tab));
                if let Some(held) = self.tabs.borrow_mut().get_mut(&tab) {
                    (held.skipped, held.is_led) = (number, true);
                    (held.state.followed, held.state.is_loading) = (number, true);
                    held.state.target = Some(url.clone());
                    self.say(News::State(tab, held.state.clone().into()));
                }
                self.come(tab, group, Departure::to(url));
            }
        }
    }

    /// Gives a tab that was not looked at yet a process.
    fn settle(&self, tab: TabId) {
        let group = {
            let tabs = self.tabs.borrow();
            let Some(held) = tabs.get(&tab).filter(|held| held.shown.is_none()) else { return };
            match held.visits.get(held.current) {
                Some((visit, _)) => held.group_for(tab, &visit.url),
                None => Group { whose: held.whose, home: Home::Nobody, alone: Some(tab) },
            }
        };
        self.place(tab, group);
    }

    /// Has a tab without a page begin in a process. Returns whether that is there.
    fn place(&self, tab: TabId, group: Group) -> bool {
        if let Err(error) = self.start_process(&group) {
            eprintln!("pages do not work: {error}");
            self.lose(tab);
            return false;
        }
        if let Some(held) = self.tabs.borrow_mut().get_mut(&tab) {
            held.shown = Some(group.clone());
        }
        self.enter(tab, &group);
        self.show_in(tab, &group);
        true
    }

    /// A tab broke, so nothing of it stays.
    fn lose(&self, tab: TabId) {
        let Some(held) = self.tabs.borrow_mut().remove(&tab) else { return };
        held.groups().for_each(|group| self.tell(group, Order::Close(tab)));
        self.cut(tab, held.opener.is_some(), held.whose);
        self.asking.borrow_mut().take_if(|(asking, _)| *asking == tab);
        self.say(News::Broken(tab));
        self.end_processes();
    }

    /// Tells a process that it has a tab, and its history.
    fn enter(&self, tab: TabId, group: &Group) {
        let (order, relation, session) = {
            let tabs = self.tabs.borrow();
            let Some(held) = tabs.get(&tab) else { return };
            let relation = Order::Related(tab, held.opener.clone(), held.is_from_script);
            let visits = held.history_for(group);
            let mut session = held.session.get(&group.home).cloned();
            let order = match held.asleep.iter().find(|(own, _)| own == group) {
                Some((_, numbers)) => {
                    // It still has that, and maybe more.
                    session = None;
                    let pairs = numbers.iter().zip(&held.visits);
                    let same = pairs.take_while(|(number, (_, now))| *number == now).count();
                    Order::Rouse(tab, visits, held.current, same)
                }
                None => {
                    let history = (!visits.is_empty()).then_some((visits, held.current));
                    let is_private = held.whose == Whose::Private;
                    Order::Open { tab, space: held.space, is_private, history }
                }
            };
            (order, relation, session)
        };
        self.tell(group, order);
        self.tell(group, relation);
        if let Some(session) = session {
            self.tell(group, Order::Remember(tab, session));
        }
    }

    /// The panes that show a tab.
    fn panes_of(&self, tab: TabId) -> Vec<PaneId> {
        let panes = self.panes.borrow();
        panes.iter().filter(|(_, shown)| **shown == tab).map(|(pane, _)| *pane).collect()
    }

    /// Has a process show a tab wherever that is shown.
    fn show_in(&self, tab: TabId, group: &Group) {
        for pane in self.panes_of(tab) {
            let (area, has_focus, mouse) = {
                let settings = self.settings.borrow();
                let mouse = settings.mice.get(&pane).copied();
                (settings.areas.get(&pane).copied(), settings.focus.get(&pane).copied(), mouse)
            };
            if let Some(area) = area {
                self.tell(group, Order::Area(pane, area));
            }
            if let Some(has_focus) = has_focus {
                self.tell(group, Order::Focused(pane, has_focus));
            }
            self.tell(group, Order::Show(pane, Some(tab)));
            if let Some((x, y, modifiers)) = mouse {
                self.tell(group, Order::Moved(pane, x, y, modifiers, Instant::now()));
            }
        }
    }

    /// Goes on in another process with what a page or the user began. What is shown
    /// stays until there is something to see.
    fn come(&self, tab: TabId, group: Group, departure: Departure) {
        self.leave_coming(tab);
        if let Err(error) = self.start_process(&group) {
            eprintln!("pages do not work: {error}");
            return self.stay(tab);
        }
        self.enter(tab, &group);
        let sent = {
            let mut tabs = self.tabs.borrow_mut();
            let Some(held) = tabs.get_mut(&tab) else { return };
            held.coming = Some(group.clone());
            held.sent
        };
        // It draws nothing until it has something, once it knows of this.
        self.tell(&group, Order::Arrive(tab, departure, sent));
        self.show_in(tab, &group);
        self.end_processes();
    }

    /// Nobody waits for the process that a tab goes to any more.
    fn leave_coming(&self, tab: TabId) {
        let (group, was_there) = {
            let mut tabs = self.tabs.borrow_mut();
            let Some(held) = tabs.get_mut(&tab) else { return };
            let Some(group) = held.coming.take() else { return };
            held.is_led = false;
            let numbers = held.numbers();
            let old = held.asleep.iter_mut().find(|(own, _)| *own == group);
            let was_there = old.map(|(_, own)| *own = numbers).is_some();
            (group, was_there)
        };
        let order = if was_there { Order::Sleep(tab) } else { Order::Close(tab) };
        self.hide_in(tab, &group);
        self.tell(&group, order);
    }

    fn stop_coming(&self, tab: TabId) {
        self.leave_coming(tab);
        self.end_processes();
    }

    /// A process shows nothing of a tab any more.
    fn hide_in(&self, tab: TabId, group: &Group) {
        self.panes_of(tab).into_iter().for_each(|pane| self.tell(group, Order::Show(pane, None)));
    }

    fn is_led(&self, tab: TabId) -> bool {
        self.tabs.borrow().get(&tab).is_some_and(|held| held.is_led)
    }

    /// The tab goes nowhere after all.
    fn stay(&self, tab: TabId) {
        let was_led = self.is_led(tab);
        self.stop_coming(tab);
        self.pass_on(Order::Stop(tab));
        let mut tabs = self.tabs.borrow_mut();
        // The page says the rest, but does not know of what the user wanted.
        if let Some(held) = tabs.get_mut(&tab).filter(|_| was_led) {
            held.is_led = false;
            (held.state.is_loading, held.state.target) = (false, None);
            self.say(News::State(tab, held.state.clone().into()));
        }
    }

    /// There is something to see where a tab went, so that is what it shows now.
    fn arrive(&self, tab: TabId) {
        let (old, is_kept, over) = {
            let mut tabs = self.tabs.borrow_mut();
            let Some(held) = tabs.get_mut(&tab) else { return };
            let Some(group) = held.coming.take() else { return };
            held.is_led = false;
            held.asleep.retain(|(own, _)| *own != group);
            let Some(old) = held.shown.replace(group) else { return };
            // Nothing leads back to a page that never was there.
            let is_kept = held.state.url.is_some() || held.opened_in.as_ref() == Some(&old);
            if is_kept {
                let numbers = held.numbers();
                held.asleep.push((old.clone(), numbers));
            }
            let opened_in = held.opened_in.clone();
            let can_go = |(own, _): &(Group, Vec<u64>)| Some(own) != opened_in.as_ref();
            let first = held.asleep.iter().position(can_go).filter(|_| held.asleep.len() > MAX_ASLEEP);
            (old, is_kept, first.map(|first| held.asleep.remove(first).0))
        };
        self.hide_in(tab, &old);
        self.tell(&old, if is_kept { Order::Sleep(tab) } else { Order::Close(tab) });
        if let Some(over) = over {
            self.tell(&over, Order::Close(tab));
        }
        self.asking.borrow_mut().take_if(|(asking, _)| *asking == tab);
        // The new process does not know that anything played, and the devices closed.
        self.early.borrow_mut().extend([News::Plays(tab, None), News::Records(tab, [false; 2])]);
        self.end_processes();
    }

    fn show(&self, pane: PaneId, tab: Option<TabId>) {
        let seen = |tab: Option<TabId>| -> Vec<Group> {
            let tabs = self.tabs.borrow();
            tab.and_then(|tab| tabs.get(&tab)).map_or_else(Vec::new, |held| held.seen().cloned().collect())
        };
        let old = seen(self.panes.borrow().get(&pane).copied());
        let new = seen(tab);
        let left = old.iter().filter(|group| !new.contains(group));
        left.for_each(|group| self.tell(group, Order::Show(pane, None)));
        let before = match tab {
            Some(tab) => {
                self.last.borrow_mut().insert(pane, tab);
                self.panes.borrow_mut().insert(pane, tab)
            }
            None => self.panes.borrow_mut().remove(&pane),
        };
        if let Some(before) = before
            && let Some(held) = self.tabs.borrow_mut().get_mut(&before)
        {
            held.seen_at = Instant::now();
        }
        if let Some(tab) = tab {
            new.iter().for_each(|group| self.show_in(tab, group));
        }
    }

    /// Pages forget what they have open themselves.
    fn forget_site(&self, whose: Whose, site: Option<String>) {
        let services = self.services.borrow().get(&whose).cloned();
        if let Some(services) = services {
            let processes = self.processes.borrow();
            let has_owner =
                |key: &str| processes.keys().any(|group| group.whose == whose && group.home.has_key(key));
            let sites = site.as_ref().map_or_else(|| services.sites(), |site| [site.clone()].into());
            sites.iter().for_each(|site| services.forget_site(site, has_owner));
        }
        let is_kept = |key: &str| {
            site.as_ref().is_some_and(|site| {
                let is_it = |origin| Url::parse(origin).ok().and_then(|url| Home::of(&url));
                !key.split(' ').filter_map(is_it).any(|home| home.has_host(site))
            })
        };
        for held in self.tabs.borrow_mut().values_mut().filter(|held| held.whose == whose) {
            held.session.values_mut().for_each(|session| session.retain(|(key, _)| is_kept(key)));
        }
        self.pass_on(Order::ForgetSite(whose, site));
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
        self.tabs.borrow_mut().retain(|_, held| held.whose != whose);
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
        let group = self.tabs.borrow().get(&tab)?.shown.clone()?;
        self.processes.borrow().get(&group).map(|process| process.number)
    }

    /// Has there be fewer processes, and tabs go sooner.
    #[cfg(test)]
    pub fn set_limits(&self, most: usize, unseen: Duration) {
        self.most.set(most);
        self.unseen.set(unseen);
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
        let group = tab.and_then(|tab| self.tabs.borrow().get(&tab)?.shown.clone());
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
            Event::Rests => self.end_processes(),
            Event::Short(pressure) => {
                self.pressure.set(pressure);
                self.relieve(pressure > Pressure::None);
            }
            Event::Spare(spare) => {
                // One is enough.
                let old = self.spare.replace(Some(spare));
                drop(old);
            }
            Event::Gone(number) => {
                self.saving.borrow_mut().1.retain(|own| *own != number);
                self.forget_lister(number);
                if let Some(group) = self.group_of(number) {
                    self.resting.borrow_mut().take_if(|(_, own, _)| *own == group);
                }
                let gone = |(port, ends): (&u64, &[u64; 2])| ends.contains(&number).then_some(*port);
                let ports: Vec<u64> = self.wires.borrow().iter().filter_map(gone).collect();
                ports.into_iter().for_each(|port| self.carry_to_port(number, port, None));
                let Some(group) = self.group_of(number) else { return };
                self.processes.borrow_mut().remove(&group);
                let (mut broken, mut stays) = (Vec::new(), Vec::new());
                for (tab, held) in self.tabs.borrow_mut().iter_mut() {
                    held.asleep.retain(|(own, _)| *own != group);
                    if held.shown.as_ref() == Some(&group) {
                        broken.push(*tab);
                    } else if held.coming.as_ref() == Some(&group) {
                        stays.push(*tab);
                    }
                }
                broken.into_iter().for_each(|tab| self.lose(tab));
                stays.into_iter().for_each(|tab| self.stay(tab));
            }
        }
    }

    /// A process that ended says nothing more.
    fn forget_lister(&self, number: u64) {
        self.asked.borrow_mut().remove(&number);
        if let Some(listing) = &mut *self.listing.borrow_mut() {
            listing.waiting.remove(&number);
        }
        self.list();
    }

    fn group_of(&self, number: u64) -> Option<Group> {
        let processes = self.processes.borrow();
        processes.iter().find(|(_, process)| process.number == number).map(|(group, _)| group.clone())
    }

    fn take_news(&self, number: u64, news: News) {
        let news = match news {
            News::SiteData(_, all) => return self.take_list(number, all),
            News::Sends(port, Parcel::Port { data, ports }) => {
                return self.carry_to_port(number, port, Some((data, ports)));
            }
            News::Sends(port, Parcel::PortClosed) => return self.carry_to_port(number, port, None),
            News::Sends(tab, parcel) => return self.carry(number, tab, parcel),
            News::Rested(tab, session) => return self.rested(number, tab, session),
            News::Keeps(tab, session) => {
                let Some(group) = self.group_of(number) else { return };
                if let Some(held) = self.tabs.borrow_mut().get_mut(&tab)
                    && held.groups().any(|own| *own == group)
                {
                    held.session.insert(group.home, session);
                }
                return;
            }
            News::Related(tab, opener, is_from_script) => {
                let Some(group) = self.group_of(number) else { return };
                if let Some(held) = self.tabs.borrow_mut().get_mut(&tab)
                    && held.shown.as_ref() == Some(&group)
                    && held.visits.is_empty()
                {
                    held.opened_in = opener.is_some().then_some(group);
                    (held.opener, held.is_from_script) = (opener, is_from_script);
                }
                return;
            }
            news => news,
        };
        let Some(tab) = tab_of(&news) else {
            return self.early.borrow_mut().push_back(news);
        };
        // A tab may be somewhere else by now.
        let Some(group) = self.group_of(number) else { return };
        let (is_shown, is_coming) = {
            let tabs = self.tabs.borrow();
            let Some(held) = tabs.get(&tab) else { return };
            (held.shown.as_ref() == Some(&group), held.coming.as_ref() == Some(&group))
        };
        if is_coming {
            match &news {
                News::Leaves(..) | News::Stays(_) | News::Download(..) | News::Broken(_) => {}
                News::State(_, state) if state.url.is_none() && state.failure.is_none() => return,
                // Scripts can be faster than what is said of their page.
                News::State(..)
                | News::Frame(..)
                | News::Asks(..)
                | News::Wants(..)
                | News::Cuts(_)
                | News::Opened { .. } => {
                    self.arrive(tab);
                }
                _ => return,
            }
        } else if !is_shown {
            return;
        }
        match news {
            News::State(tab, mut state) => {
                if let Some(held) = self.tabs.borrow_mut().get_mut(&tab) {
                    held.note(&mut state);
                }
                self.early.borrow_mut().push_back(News::State(tab, state));
            }
            News::Opened { opener, tab, is_in_front } => {
                let mut tabs = self.tabs.borrow_mut();
                let from = tabs.get(&opener).map(|held| (held.whose, held.space));
                let Some((whose, space)) = from.filter(|_| !tabs.contains_key(&tab)) else { return };
                tabs.insert(tab, Held { shown: Some(group), ..Held::new(whose, space) });
                self.early.borrow_mut().push_back(News::Opened { opener, tab, is_in_front });
            }
            News::Cuts(tab) => {
                let (had_opener, whose) = {
                    let mut tabs = self.tabs.borrow_mut();
                    let Some(held) = tabs.get_mut(&tab) else { return };
                    held.opened_in = None;
                    (held.opener.take().is_some(), held.whose)
                };
                self.cut(tab, had_opener, whose);
            }
            News::Plays(tab, now) => {
                if let Some(held) = self.tabs.borrow_mut().get_mut(&tab) {
                    held.plays = now.is_some();
                }
                self.early.borrow_mut().push_back(News::Plays(tab, now));
            }
            News::Broken(tab) if is_coming => self.stay(tab),
            News::Broken(tab) => self.lose(tab),
            // What the user wanted goes on.
            News::Leaves(tab, _) | News::Stays(tab) if is_shown && self.is_led(tab) => {}
            News::Leaves(tab, departure) => self.leave(tab, &group, departure),
            News::Stays(tab) if is_coming => self.stay(tab),
            // The page has something else to do.
            News::Stays(tab) => self.stop_coming(tab),
            news => self.early.borrow_mut().push_back(news),
        }
    }

    /// Ends what nobody needs now if there are too many processes, or if memory `is_short`.
    /// Pages for going back go first, then those of tabs that nobody looked at for long. If
    /// that is not enough, there are more.
    fn relieve(&self, is_short: bool) {
        while is_short || self.processes.borrow().len() > self.most.get() {
            if !self.end_sleeping(is_short) {
                break;
            }
        }
        let is_over = self.processes.borrow().len() > self.most.get();
        if !is_short && !is_over {
            return;
        }
        let is_waiting = |(_, _, since): &(TabId, Group, Instant)| since.elapsed() < ANSWERING;
        if self.resting.borrow().as_ref().is_some_and(is_waiting) {
            return;
        }
        let Some((tab, group)) = self.first_to_rest(is_short) else { return };
        self.tell(&group, Order::Rest(tab));
        self.resting.replace(Some((tab, group, Instant::now())));
    }

    /// Ends the pages for going back that were left first. Unless memory is short, that is
    /// only worth it if their process ends. Returns whether there were any.
    fn end_sleeping(&self, is_short: bool) -> bool {
        let found = {
            let mut tabs = self.tabs.borrow_mut();
            let is_seen = |group: &Group| tabs.values().any(|held| held.seen().any(|own| own == group));
            let can_go = |held: &Held, group: &Group| {
                // Who opened it needs the tab there.
                held.opened_in.as_ref() != Some(group) && (is_short || !is_seen(group))
            };
            let all = tabs.iter().filter_map(|(tab, held)| {
                let group = held.asleep.iter().map(|(group, _)| group).find(|group| can_go(held, group))?;
                Some((held.seen_at, *tab, group.clone()))
            });
            let first = all.min_by_key(|(seen_at, ..)| *seen_at);
            if let Some((_, tab, group)) = &first
                && let Some(held) = tabs.get_mut(tab)
            {
                held.asleep.retain(|(own, _)| own != group);
            }
            first
        };
        let Some((_, tab, group)) = found else { return false };
        self.tell(&group, Order::Close(tab));
        self.end_processes();
        true
    }

    /// The tab that nobody looked at for longest, if its page may go as far as is known
    /// here. Unless memory is short, all pages of its process have to be like that.
    fn first_to_rest(&self, is_short: bool) -> Option<(TabId, Group)> {
        let (tabs, processes) = (self.tabs.borrow(), self.processes.borrow());
        let (panes, last) = (self.panes.borrow(), self.last.borrow());
        let can_go = |tab: &TabId, held: &Held| {
            let is_related = held.opener.is_some()
                || tabs.values().any(|other| other.opener.as_ref().is_some_and(|(opener, _)| opener == tab));
            let is_busy = held.state.is_loading
                || held.state.records.contains(&true)
                || held.plays
                || held.coming.is_some()
                || held.state.sign_in.is_some();
            let is_seen = panes.values().chain(last.values()).any(|shown| shown == tab)
                || held.seen_at.elapsed() < self.unseen.get();
            let has_stayed = held.stayed.is_some_and(|since| since.elapsed() < AGAIN);
            let is_saving = || {
                let process = held.shown.as_ref().and_then(|group| processes.get(group));
                process.is_none_or(Process::is_saving)
            };
            !(held.is_kept || is_related || is_busy || is_seen || has_stayed) && !is_saving()
        };
        let ends = |group: &Group| {
            let inside = tabs.iter().filter(|(_, held)| held.groups().any(|own| own == group));
            inside.into_iter().all(|(tab, held)| held.shown.as_ref() == Some(group) && can_go(tab, held))
        };
        let all = tabs
            .iter()
            .filter(|(tab, held)| can_go(tab, held) && (is_short || held.shown.as_ref().is_some_and(ends)));
        let (tab, held) = all.min_by_key(|(_, held)| held.seen_at)?;
        Some((*tab, held.shown.clone()?))
    }

    /// A page said whether it is gone now.
    fn rested(&self, number: u64, tab: TabId, session: Option<Vec<(String, String)>>) {
        let Some(group) = self.group_of(number) else { return };
        self.resting.borrow_mut().take_if(|(own, from, _)| *own == tab && *from == group);
        let Some(session) = session else {
            if let Some(held) = self.tabs.borrow_mut().get_mut(&tab) {
                held.stayed = Some(Instant::now());
            }
            return self.relieve(self.pressure.get() > Pressure::None);
        };
        // This counts however late it comes, as the page is gone then.
        let is_coming = {
            let mut tabs = self.tabs.borrow_mut();
            let Some(held) = tabs.get_mut(&tab).filter(|held| held.shown.as_ref() == Some(&group)) else {
                return;
            };
            held.shown = None;
            held.session.insert(group.home.clone(), session);
            held.coming.is_some()
        };
        // Its process has nothing left of it, but what is checked there has to know.
        self.tell(&group, Order::Close(tab));
        if !is_coming {
            self.say(News::Rested(tab, None));
        }
        self.end_processes();
        // While memory is short, one at a time goes until that shows.
        self.relieve(false);
    }

    /// Others do not know the page of a tab any more, which may be gone.
    fn cut(&self, tab: TabId, had_opener: bool, whose: Whose) {
        let (mut has_opened, mut shown) = (false, None);
        for (own, held) in self.tabs.borrow_mut().iter_mut() {
            if *own == tab {
                shown = held.shown.clone();
            }
            if held.opener.take_if(|(opener, _)| *opener == tab).is_some() {
                (held.opened_in, has_opened) = (None, true);
            }
        }
        if !had_opener && !has_opened {
            return;
        }
        for (group, process) in &*self.processes.borrow() {
            // Its own process knows.
            if group.whose == whose && Some(group) != shown.as_ref() {
                process.send(Order::Cut(tab));
            }
        }
    }

    /// Notes ports that go from one process to another. Returns false if the first one made
    /// something up.
    fn wire(&self, from: u64, to: u64, ports: &[u64]) -> bool {
        let mut wires = self.wires.borrow_mut();
        let is_new = |port: &u64| process::is_of(*port, from) && !wires.contains_key(port);
        if !ports.iter().all(is_new) || wires.len() + ports.len() > MAX_WIRES {
            return false;
        }
        wires.extend(ports.iter().map(|port| (*port, [from, to])));
        true
    }

    /// Takes something to the other end of a port, or says that this one closed.
    fn carry_to_port(&self, from: u64, port: u64, mail: Option<(Vec<u8>, Vec<u64>)>) {
        let ends = self.wires.borrow().get(&port).copied();
        let Some(ends) = ends.filter(|ends| ends.contains(&from)) else { return };
        let to = if ends[0] == from { ends[1] } else { ends[0] };
        if mail.is_none() {
            self.wires.borrow_mut().remove(&port);
        }
        if mail.as_ref().is_some_and(|(_, ports)| !self.wire(from, to, ports)) {
            return;
        }
        if let Some(process) = self.processes.borrow().values().find(|process| process.number == to) {
            process.send(Order::Port(port, mail));
        }
    }

    /// Does what a page wants of a tab in another process, if they know each other.
    fn carry(&self, number: u64, to: TabId, parcel: Parcel) {
        let Some(from) = self.group_of(number) else { return };
        let (group, is_child) = {
            let tabs = self.tabs.borrow();
            let Some(held) = tabs.get(&to) else { return };
            let opener = held.opener.as_ref().map(|(opener, _)| *opener);
            // Only who is shown there can want something.
            let can_want = |(tab, other): &(&TabId, &Held)| {
                let has_opened = other.opener.as_ref().is_some_and(|(opener, _)| *opener == to);
                let is_source = match &parcel {
                    Parcel::Message(mail) => mail.source == **tab,
                    _ => true,
                };
                other.shown.as_ref() == Some(&from) && is_source && (has_opened || opener == Some(**tab))
            };
            let Some((sender, _)) = tabs.iter().find(can_want) else { return };
            (held.shown.clone(), held.is_from_script && opener == Some(*sender))
        };
        match parcel {
            Parcel::Message(mail) => {
                let processes = self.processes.borrow();
                let process = group.and_then(|group| processes.get(&group));
                match process.filter(|process| process.may_read(mail.target.as_deref())) {
                    Some(process) if self.wire(number, process.number, &mail.ports) => {
                        process.send(Order::Mail(to, mail));
                    }
                    // Nobody will ever have the other end.
                    _ => {
                        let own = processes.get(&from);
                        let close = |port: &u64| own.map(|own| own.send(Order::Port(*port, None)));
                        mail.ports.iter().for_each(|port| _ = close(port));
                    }
                }
            }
            Parcel::Navigate { request, replace, directives } => {
                if let Some(group) = group
                    && !self.is_led(to)
                {
                    self.leave(to, &group, Departure::sent(request, replace, directives));
                }
            }
            Parcel::Close if is_child => self.say(News::Closes(to)),
            // Nobody closes who opened them, and ports were taken before.
            Parcel::Close | Parcel::Port { .. } | Parcel::PortClosed => {}
            Parcel::Focus => self.say(News::Focuses(to)),
        }
    }

    /// Takes a tab to the process of the site that its page goes to.
    fn leave(&self, tab: TabId, from: &Group, mut departure: Departure) {
        let group = {
            let tabs = self.tabs.borrow();
            let Some(held) = tabs.get(&tab) else { return };
            if let Some(number) = number_elsewhere(departure.url()) {
                let found = held.visits.iter().position(|(_, own)| *own == number);
                // The history can have changed meanwhile.
                let Some(index) = found else {
                    drop(tabs);
                    return self.stay(tab);
                };
                departure.return_to(held.visits[index].0.url.clone(), index);
            }
            held.group_for(tab, departure.url())
        };
        if group == *from {
            self.tell(from, Order::Arrive(tab, departure, 0));
        } else {
            self.come(tab, group, departure);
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
