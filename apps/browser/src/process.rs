//! The process that the pages are in, and what it and the browser say.
//!
//! The browser starts it, has all windows, cookies and connections, and opens all
//! files. The pages only get what they ask for, see [`spook_remote`]. A page may
//! have taken over that process, so what comes from there is only believed as far
//! as it makes sense for the tabs that are there. Who breaks the rules is ended.

use crate::pages::{
    self, Answer, Answering, Area, Frame, Group, News, Order, PaneId, Question, SpaceId, TabId, Told, Waker,
    Whose, system_region,
};
use crate::painter::{Canvas, Job};
use crate::platform;
use crate::powers::{Agreed, Power, Reply};
use crate::sound::{self, Remote};
use crate::trace::{self, Asked};
use serde::{Deserialize, Serialize};
use spook_engine::media::{Mixer, Moment, Sound};
use spook_engine::{
    Borders, Dialog, Download, NoPlace, NoticeOrder, Noticed, Permission, Permit, Place, Region, Seeker,
    Services, SignIn, SiteData, Tell, TellPermit, Url, is_file, is_web, wire,
};
use spook_ipc::{Channel, Error, Handle, Memory, Receiver, Sender, VERSION};
use spook_remote::flow::{Flow, Inlet, Piece, Taken, arriving};
use spook_remote::{Challenges, Rules, connect, serve};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io;
use std::os::fd::AsFd;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// What makes this program the process of the pages.
#[cfg(not(test))]
pub const ARGUMENTS: &[&str] = &["--pages"];
#[cfg(test)]
pub const ARGUMENTS: &[&str] = &["process::tests::be_pages", "--exact", "--ignored", "--nocapture"];

/// For developers only, such as those who look at a process with other tools.
const NO_SANDBOX: &str = "--no-sandbox";

/// Keeps the allocator from starting a thread before the sandbox is there, as
/// threads from before would be outside of it.
const NO_THREADS: (&str, &str) = ("_RJEM_MALLOC_CONF", "background_thread:false");

/// Whether pages are kept away from files and the system.
pub fn has_sandbox() -> bool {
    std::env::args().skip(1).all(|argument| argument != NO_SANDBOX)
}

/// Files that the user gave to a page come in one message.
const MAX_TO_PAGES: usize = u32::MAX as usize;
/// Pages on paper can be long.
const MAX_FROM_PAGES: usize = 512 << 20;
/// Tabs that pages open have the number of the process in front of theirs.
const NUMBERS: u32 = 40;
/// How many downloads can go on.
const MAX_FILES: usize = 200;
/// How many scripts can wait for the place of the user.
const MAX_SEEKERS: usize = 1000;
/// How much text the system is asked to show at once, in bytes.
const MAX_NOTICE: usize = 2000;
/// How often to look whether they still do.
const PAUSE: Duration = Duration::from_secs(1);
/// How long the process has to end on its own.
const PATIENCE: Duration = Duration::from_secs(2);
/// How long after the user did something a page can have the screen or the mouse.
const RECENT: Duration = Duration::from_secs(10);

#[derive(Serialize, Deserialize)]
enum ToPages {
    /// The first message, along with the channel for [`spook_engine::Services`].
    Start {
        clock: i64,
        region: Region,
        first_tab: TabId,
        /// Whether it shows files of the user, or the web.
        is_files: bool,
        /// What sites can ask for on this system.
        can: Vec<Permission>,
        /// Whether anybody can hear pages.
        has_sound: bool,
    },
    Order(Order),
    /// When the user did what the next order is about, if someone wants to know.
    Asked(Asked),
    /// Comes with the memory for frames of this size.
    Canvas(PaneId, (u32, u32), Vec<u64>),
    /// A frame is not needed any more.
    Return(PaneId, u64),
    Answer(u64, Answer),
    /// What is in the clipboard, for who asked.
    Paste(u64, Option<String>),
    /// What the user said.
    Permit(u64, Permit),
    /// Where the user is.
    Place(u64, Result<Place, NoPlace>),
    /// Asks for this many moments of sound, the first of which will be heard then.
    Mix(usize, #[serde(with = "wire::moment")] Instant),
    TookFile(u64, usize),
    StopFile(u64),
}

#[derive(Serialize, Deserialize)]
enum FromPages {
    /// The first message.
    Hello(u32),
    News(News),
    Frame {
        pane: PaneId,
        tab: TabId,
        area: Area,
        id: u64,
        changed: Option<Vec<[u32; 4]>>,
        asked: Option<Asked>,
    },
    Asks {
        tab: TabId,
        id: u64,
        dialog: Dialog,
        url: Option<Url>,
        can_block: bool,
    },
    Wants {
        tab: TabId,
        power: Power,
        url: Url,
        id: u64,
    },
    Seeks {
        tab: TabId,
        url: Url,
        id: u64,
        is_exact: bool,
        after: f64,
    },
    /// Nobody waits for that any more.
    StopsSeeking(u64),
    /// There is something to hear.
    Plays,
    /// The next moments of it, and whether nothing comes after them.
    Sound(Vec<Moment>, bool),
    Download {
        tab: TabId,
        id: u64,
        file: Result<(Url, String, Option<u64>), String>,
    },
    File(u64, #[serde(with = "wire::vec")] Vec<u8>),
    EndFile(u64, Result<(), String>),
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

// The side of the pages.

/// Who waits for something from the browser, by the number that it has there.
#[derive(Default)]
struct Waiting {
    answers: HashMap<u64, mpsc::Sender<Answer>>,
    pastes: HashMap<u64, Tell>,
    permits: HashMap<u64, TellPermit>,
    seekers: HashMap<u64, Seeker>,
    files: HashMap<u64, Arc<Flow>>,
    /// The tabs in panes, and those that were in one before. Nobody sees what
    /// these ask, so the browser does not have to be asked either.
    shown: HashMap<PaneId, TabId>,
    hidden: HashSet<TabId>,
}

impl Waiting {
    fn show(&mut self, pane: PaneId, tab: Option<TabId>) {
        self.hidden.extend(self.shown.remove(&pane));
        if let Some(tab) = tab {
            self.hidden.remove(&tab);
            self.shown.insert(pane, tab);
        }
    }

    /// Those who sought the user, and do not any more.
    fn stopped(&mut self) -> Vec<(u64, Seeker)> {
        self.seekers.extract_if(|_, seeker| !seeker.is_wanted()).collect()
    }
}

/// What the program does as the process of the pages. The channel is where others
/// have their input.
pub fn main() -> Result<(), Box<dyn std::error::Error>> {
    if has_sandbox() {
        // Elsewhere, whoever starts this process says what it can read.
        let paths = if cfg!(target_os = "macos") { Vec::new() } else { spook_engine::font_paths() };
        // Tests have a thread that waits for them.
        if !cfg!(test) && !spook_sandbox::is_alone() {
            return Err("there are threads outside of the sandbox".into());
        }
        spook_sandbox::enter(&paths)?;
    }
    // Memory is given back from now on, see [`NO_THREADS`].
    #[cfg(target_os = "linux")]
    tikv_jemalloc_ctl::background_thread::write(true).map_err(|error| error.to_string())?;
    let handle = io::stdin().as_fd().try_clone_to_owned()?;
    match host(Channel::from_handle(handle)?) {
        // The browser is gone, or wants this to end, and the pages take too long.
        Err(Error::Closed) | Ok(()) => std::process::exit(0),
        Err(error) => Err(error.into()),
    }
}

/// Ends the process along with the thread that has the pages.
struct EndsProcess;

impl Drop for EndsProcess {
    fn drop(&mut self) {
        std::process::exit(i32::from(std::thread::panicking()));
    }
}

fn host(channel: Channel) -> Result<(), Error> {
    let Channel { mut sender, mut receiver } = channel;
    receiver.allow(MAX_TO_PAGES);
    sender.send(&FromPages::Hello(VERSION), &[])?;
    let (ToPages::Start { clock, region, first_tab, is_files, can, has_sound }, handles) =
        receiver.receive()?
    else {
        return Err(Error::Broken("the first message is something else"));
    };
    wire::set_clock(clock);
    let services = services(handles)?;
    let (orders, inbox) = mpsc::channel();
    let (outbox, told) = mpsc::channel();
    let waiting = Arc::<Mutex<Waiting>>::default();
    let (own, again) = (waiting.clone(), outbox.clone());
    std::thread::Builder::new()
        .name("to browser".into())
        .spawn(move || tell_all(&mut sender, &told, &own, &again))?;
    let plays = outbox.clone();
    // This only fails once this process ends.
    let mixer = Arc::new(Mixer::new(move || _ = plays.send(Told::Plays)));
    let (sounds, speakers) = (outbox.clone(), has_sound.then(|| mixer.clone()));
    let (ready, jobs) = mpsc::channel();
    let own = orders.clone();
    let is_awaited = Arc::<AtomicBool>::default();
    let awaited = is_awaited.clone();
    let borders = if is_files { Borders::Files } else { Borders::Web };
    let run = move || {
        let _end = EndsProcess;
        let result = pages::host(
            services, region, first_tab, can, borders, speakers, awaited, own, outbox, &ready, &inbox,
        );
        if let Err(error) = result {
            eprintln!("pages do not work: {error}");
            std::process::exit(1);
        }
    };
    std::thread::Builder::new().name("pages".into()).stack_size(pages::STACK).spawn(run)?;
    let jobs: mpsc::Sender<Job> = jobs.recv().map_err(|_| Error::Closed)?;
    loop {
        let (message, handles) = match receiver.receive() {
            Err(Error::Closed) => {
                // They end the process once everything is written.
                let _ = orders.send(Order::Quit);
                std::thread::sleep(PATIENCE);
                return Ok(());
            }
            received => received?,
        };
        // Sending only fails once the pages are gone, and with them this process.
        match message {
            ToPages::Start { .. } => return Err(Error::Broken("it started already")),
            ToPages::Order(order) => {
                match &order {
                    Order::Wheel(pane, turn, _) => {
                        // Whoever draws has to know both at once.
                        is_awaited.store(true, Ordering::Relaxed);
                        let _ = jobs.send(Job::Wheel(*pane, *turn));
                    }
                    Order::Show(pane, tab) => lock(&waiting).show(*pane, *tab),
                    Order::Close(tab) => _ = lock(&waiting).hidden.remove(tab),
                    _ => {}
                }
                let is_input = order.is_input();
                let _ = orders.send(order);
                if is_input {
                    is_awaited.store(true, Ordering::Relaxed);
                }
            }
            ToPages::Asked(asked) => trace::sent(asked),
            ToPages::Canvas(pane, size, ids) => {
                let memory = |handle| Memory::from_handle(handle, bytes(size));
                let memories = handles.into_iter().map(memory).collect::<Result<Vec<_>, _>>()?;
                let _ = jobs.send(Job::Canvas(pane, Canvas::new(size, ids.into_iter().zip(memories))));
            }
            ToPages::Return(pane, id) => _ = jobs.send(Job::Return(pane, id)),
            ToPages::Answer(id, answer) => {
                if let Some(asker) = lock(&waiting).answers.remove(&id) {
                    let _ = asker.send(answer);
                }
            }
            ToPages::Paste(id, text) => {
                let tell = lock(&waiting).pastes.remove(&id);
                if let Some(tell) = tell {
                    tell(text);
                }
            }
            ToPages::Permit(id, permit) => {
                if let Some(tell) = lock(&waiting).permits.remove(&id) {
                    // The pages have to know it by then, so it may not overtake that.
                    let _ = orders.send(Order::Grant(tell, permit));
                }
            }
            ToPages::Place(id, place) => {
                let seeker = lock(&waiting).seekers.remove(&id);
                if let Some(seeker) = seeker {
                    seeker.tell(place);
                }
            }
            ToPages::Mix(count, heard) => {
                let mut moments = vec![[0.0; 2]; count.min(sound::AHEAD)];
                mixer.mix_into(&mut moments, heard);
                let is_over = mixer.is_silent();
                let _ = sounds.send(Told::Sound(moments, is_over));
                // Something may have begun before that was said.
                if is_over && !mixer.is_silent() {
                    let _ = sounds.send(Told::Plays);
                }
            }
            ToPages::TookFile(id, bytes) => {
                if let Some(file) = lock(&waiting).files.get(&id) {
                    file.hear(Taken::Bytes(bytes));
                }
            }
            ToPages::StopFile(id) => {
                if let Some(file) = lock(&waiting).files.get(&id) {
                    file.hear(Taken::Stop);
                }
            }
        }
    }
}

fn services(handles: Vec<Handle>) -> Result<Services, Error> {
    let handle = handles.into_iter().next().ok_or(Error::Broken("a channel is missing"))?;
    connect(Channel::from_handle(handle)?, |_| ())
}

/// How large a frame is.
fn bytes((width, height): (u32, u32)) -> usize {
    width as usize * height as usize * 4
}

fn tell_all(
    sender: &mut Sender,
    told: &mpsc::Receiver<Told>,
    waiting: &Arc<Mutex<Waiting>>,
    outbox: &mpsc::Sender<Told>,
) -> Result<(), Error> {
    loop {
        let is_seeking = !lock(waiting).seekers.is_empty();
        let next = if is_seeking {
            told.recv_timeout(PAUSE)
        } else {
            told.recv().map_err(|_| RecvTimeoutError::Disconnected)
        };
        match next {
            Ok(told) => tell(sender, told, waiting, outbox)?,
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
        }
        if is_seeking {
            let stopped = lock(waiting).stopped();
            for (id, seeker) in stopped {
                seeker.tell(Err(NoPlace::Unavailable));
                sender.send(&FromPages::StopsSeeking(id), &[])?;
            }
        }
    }
}

/// Passes on what the pages say.
fn tell(
    sender: &mut Sender,
    told: Told,
    waiting: &Arc<Mutex<Waiting>>,
    outbox: &mpsc::Sender<Told>,
) -> Result<(), Error> {
    let message = match told {
        Told::News(news) => FromPages::News(news),
        Told::Frame { pane, tab, area, id, changed, asked } => {
            FromPages::Frame { pane, tab, area, id, changed, asked }
        }
        Told::Asks { tab, dialog, url, can_block, answer } => {
            let id = pages::next_id();
            let mut waiting = lock(waiting);
            if waiting.hidden.contains(&tab) {
                // This only fails if nobody waits any more.
                let _ = answer.send(Answer::No);
                return Ok(());
            }
            waiting.answers.insert(id, answer);
            FromPages::Asks { tab, id, dialog, url, can_block }
        }
        Told::Wants(tab, power, url, reply) => {
            let id = pages::next_id();
            match reply {
                Reply::Paste(tell) => _ = lock(waiting).pastes.insert(id, tell),
                Reply::Permit(tell) => _ = lock(waiting).permits.insert(id, tell),
            }
            FromPages::Wants { tab, power, url, id }
        }
        Told::Seeks(tab, url, seeker) => {
            let (id, is_exact, after) = (pages::next_id(), seeker.is_exact, seeker.after);
            lock(waiting).seekers.insert(id, seeker);
            FromPages::Seeks { tab, url, id, is_exact, after }
        }
        Told::Download(tab, file) => {
            let id = pages::next_id();
            let file = file.and_then(|Download { url, name, size, body }| {
                let flow = Arc::<Flow>::default();
                lock(waiting).files.insert(id, flow.clone());
                let (outbox, waiting) = (outbox.clone(), waiting.clone());
                let send = move || {
                    flow.send(body, |piece| outbox.send(Told::File(id, piece)).is_ok());
                    lock(&waiting).files.remove(&id);
                };
                let thread = std::thread::Builder::new().name("download".into()).spawn(send);
                thread.map(|_| (url, name, size)).map_err(|error| error.to_string())
            });
            FromPages::Download { tab, id, file }
        }
        Told::Plays => FromPages::Plays,
        Told::Sound(moments, is_over) => FromPages::Sound(moments, is_over),
        Told::File(id, Piece::Data(data)) => FromPages::File(id, data),
        Told::File(id, Piece::End(result)) => FromPages::EndFile(id, result),
    };
    sender.send(&message, &[])
}

// The side of the browser.

pub enum Event {
    /// Comes with the number of the process.
    News(u64, News),
    /// The process with this number ended.
    Gone(u64),
    /// Nothing uses the files of a space anymore.
    SpaceClosed(SpaceId),
}

/// Says something to the process, without ever waiting for it.
#[derive(Clone)]
struct Voice(Arc<Mutex<Option<Sayings>>>);

type Sayings = mpsc::Sender<(ToPages, Vec<Handle>)>;

impl Voice {
    fn say(&self, message: ToPages) {
        self.say_with(message, Vec::new());
    }

    /// This only fails if the process is gone, which is told to the window.
    fn say_with(&self, message: ToPages, handles: Vec<Handle>) {
        if let Some(sender) = &*lock(&self.0) {
            let _ = sender.send((message, handles));
        }
    }
}

/// Memory that frames of a pane come in.
struct Slots {
    size: (u32, u32),
    memories: Vec<(u64, Arc<Memory>)>,
}

/// What the browser knows of a tab in the process.
struct Tab {
    /// The files that were in its history when it came here.
    files: HashSet<Url>,
    whose: Whose,
}

/// What the browser knows of the pages in the process.
#[derive(Default)]
struct Known {
    /// Those that are there.
    tabs: HashMap<TabId, Tab>,
    /// The panes that show one of them.
    panes: HashMap<PaneId, TabId>,
    /// The address of each that the user sees.
    shown: HashMap<TabId, Url>,
    /// How many files each saved since the user did something with it.
    saved: HashMap<TabId, usize>,
    /// When the user last did something with each.
    acted: HashMap<TabId, Instant>,
    /// Which have the whole screen, and which the mouse.
    holds: HashMap<TabId, [bool; 2]>,
    slots: HashMap<PaneId, Slots>,
    /// Whether the user wants to copy something.
    copies: bool,
    /// Where the user asked what sites stored.
    lists: VecDeque<PaneId>,
    sign_ins: HashMap<TabId, SignIn>,
    agreed: Agreed,
    /// Pages that may know where the user is, although nobody can note that as
    /// their addresses are not those of a site.
    located: HashSet<(TabId, Url)>,
    /// Who waits for the place of the user, and whether that is still so.
    seekers: HashMap<u64, (TabId, Arc<AtomicBool>)>,
}

pub struct Process {
    pub number: u64,
    services: Services,
    voice: Voice,
    child: Arc<Mutex<Child>>,
    known: Arc<Mutex<Known>>,
    ear: Option<JoinHandle<()>>,
}

impl Process {
    pub fn start(
        number: u64,
        group: Group,
        services: Services,
        speakers: Option<Arc<Mixer>>,
        events: mpsc::Sender<Event>,
        wake: Waker,
    ) -> Result<Self, Error> {
        let (Channel { sender, receiver }, handle) = Channel::pair()?;
        let mut command = if has_sandbox() {
            let paths = if cfg!(target_os = "macos") { spook_engine::font_paths() } else { Vec::new() };
            spook_sandbox::command(&paths)?
        } else {
            let mut command = Command::new(std::env::current_exe()?);
            command.arg(NO_SANDBOX);
            command
        };
        command.args(ARGUMENTS).stdin(Stdio::from(handle));
        if cfg!(target_os = "linux") {
            command.env(NO_THREADS.0, NO_THREADS.1);
        }
        if cfg!(test) {
            command.stdout(Stdio::null());
        }
        let child = Arc::new(Mutex::new(command.spawn()?));
        let can = [Permission::Location, Permission::Notifications];
        let can: Vec<_> = can.into_iter().filter(|permission| platform::can(*permission)).collect();
        let agreed = Agreed::new(can.clone());
        let known = Arc::new(Mutex::new(Known { agreed, ..Known::default() }));
        let (say, sayings) = channel();
        let voice = Voice(Arc::new(Mutex::new(Some(say))));
        let (hello, has_begun) = channel();
        let challenges = Challenges::default();
        let rules = Rules { files: group.is_files, challenges: challenges.clone() };
        let own = open_services(services.clone(), rules, &child)?;
        let has_sound = speakers.is_some();
        let write = move || {
            if has_begun.recv().is_ok() {
                // Nobody has to know here if this fails.
                let _ = write(sender, (number, group, can, has_sound), own, &sayings);
            }
        };
        std::thread::Builder::new().name("to pages".into()).spawn(write)?;
        let ear = Ear {
            number,
            group,
            services: services.clone(),
            voice: voice.clone(),
            child: child.clone(),
            known: known.clone(),
            events,
            wake,
            sound: asks_for_sound(&voice),
            speakers,
            files: HashMap::new(),
            challenges,
        };
        let ear =
            std::thread::Builder::new().name("from pages".into()).spawn(move || ear.run(receiver, &hello))?;
        Ok(Self { number, services, voice, child, known, ear: Some(ear) })
    }

    #[cfg(test)]
    pub fn kill(&self) {
        lock(&self.child).kill().unwrap();
    }

    pub fn give_back(&self, pane: PaneId, id: u64) {
        self.voice.say(ToPages::Return(pane, id));
    }

    pub fn send(&self, order: Order) {
        let mut known = lock(&self.known);
        if let Order::Pressed(pane, ..) | Order::KeyPressed(pane, _) = &order
            && let Some(tab) = known.panes.get(pane).copied()
        {
            known.saved.remove(&tab);
        }
        if let Order::Pressed(pane, ..) | Order::Released(pane, ..) | Order::KeyPressed(pane, _) = &order
            && let Some(tab) = known.panes.get(pane).copied()
        {
            known.acted.insert(tab, Instant::now());
        }
        let order = match order {
            Order::ExitFullscreen(tab) => {
                known.let_go(tab, 0);
                Order::ExitFullscreen(tab)
            }
            Order::PointerLock(tab, false) => {
                known.let_go(tab, 1);
                Order::PointerLock(tab, false)
            }
            Order::Open { tab, space, is_private, history } => {
                let visits = history.iter().flat_map(|(visits, _)| visits);
                let files = visits.map(|visit| &visit.url).filter(|url| is_file(url)).cloned();
                let whose = if is_private { Whose::Private } else { Whose::Space(space) };
                known.tabs.insert(tab, Tab { files: files.collect(), whose });
                Order::Open { tab, space, is_private, history }
            }
            Order::Show(pane, Some(tab)) => {
                known.panes.insert(pane, tab);
                Order::Show(pane, Some(tab))
            }
            Order::Show(pane, None) => {
                known.panes.remove(&pane);
                if known.slots.remove(&pane).is_some() {
                    self.voice.say(ToPages::Canvas(pane, (0, 0), Vec::new()));
                }
                Order::Show(pane, None)
            }
            Order::Close(tab) => {
                known.forget(tab);
                Order::Close(tab)
            }
            Order::Area(pane, area) => {
                if let Some((message, handles)) = known.canvas(pane, area) {
                    self.voice.say_with(message, handles);
                }
                Order::Area(pane, area)
            }
            Order::Copy { pane, cut } => {
                known.copies = true;
                Order::Copy { pane, cut }
            }
            Order::Permits(whose, said) => {
                known.agreed.note(whose, said.clone());
                Order::Permits(whose, said)
            }
            Order::Download(tab, url) => {
                known.saved.remove(&tab);
                Order::Download(tab, url)
            }
            Order::SiteData(pane, whose) => {
                known.lists.push_back(pane);
                Order::SiteData(pane, whose)
            }
            Order::SignIn(tab, asked, name, password) => {
                // Another server may ask by now. No page gets to know the rest.
                if known.sign_ins.get(&tab) == Some(&asked) {
                    known.sign_ins.remove(&tab);
                    self.services.browser.sign_in(&asked.url, &name, &password);
                }
                Order::SignIn(tab, asked, String::new(), String::new())
            }
            order => order,
        };
        drop(known);
        if let Some(asked) = trace::asked(&order) {
            self.voice.say(ToPages::Asked(asked));
        }
        self.voice.say(ToPages::Order(order));
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        self.voice.say(ToPages::Order(Order::Quit));
        lock(&self.voice.0).take();
        let Some(ear) = self.ear.take() else { return };
        let end = Instant::now() + PATIENCE;
        while !ear.is_finished() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(2));
        }
        if !ear.is_finished() {
            let _ = lock(&self.child).kill();
        }
        // This ends now that the process does, and only fails if that broke.
        let _ = ear.join();
    }
}

impl Known {
    fn forget(&mut self, tab: TabId) {
        self.tabs.remove(&tab);
        self.sign_ins.remove(&tab);
        self.shown.remove(&tab);
        self.saved.remove(&tab);
        self.acted.remove(&tab);
        self.holds.remove(&tab);
        self.located.retain(|(of, _)| *of != tab);
        self.stop_seeking(|_, of| of == tab);
    }

    /// It only gets that back if the user does something there again.
    fn let_go(&mut self, tab: TabId, which: usize) {
        self.acted.remove(&tab);
        if let Some(holds) = self.holds.get_mut(&tab) {
            holds[which] = false;
        }
    }

    /// Which of the screen and the mouse a page can have of those that it wants.
    fn can_hold(&mut self, tab: TabId, wants: [bool; 2]) -> [bool; 2] {
        let is_recent = self.acted.get(&tab).is_some_and(|acted| acted.elapsed() < RECENT);
        let holds = self.holds.entry(tab).or_default();
        *holds = std::array::from_fn(|which| wants[which] && (holds[which] || is_recent));
        *holds
    }

    fn stop_seeking(&mut self, is_over: impl Fn(u64, TabId) -> bool) {
        for (_, (_, is_wanted)) in self.seekers.extract_if(|id, (tab, _)| is_over(*id, *tab)) {
            is_wanted.store(false, Ordering::Relaxed);
        }
    }

    /// Whether the user sees that a tab shows the site of an address.
    fn shows(&self, tab: TabId, url: &Url) -> bool {
        self.shown.get(&tab).is_some_and(|shown| match url.origin() {
            origin if origin.is_tuple() => shown.origin() == origin,
            _ => shown == url,
        })
    }

    fn may_locate(&self, tab: TabId, url: &Url) -> bool {
        let Some(Tab { whose, .. }) = self.tabs.get(&tab) else { return false };
        match self.agreed.permit(*whose, Permission::Location, url) {
            Permit::Granted => true,
            Permit::Ask => self.located.contains(&(tab, url.clone())),
            Permit::Denied => false,
        }
    }

    /// Memory for frames of a new size.
    fn canvas(&mut self, pane: PaneId, area: Area) -> Option<(ToPages, Vec<Handle>)> {
        /// How many frames of a window can be under way.
        const FRAMES: usize = 2;
        let size = area.pixels();
        if area.scale <= 0.0 || self.slots.get(&pane).is_some_and(|slots| slots.size == size) {
            return None;
        }
        let make = || {
            let memory = Memory::new(bytes(size))?;
            let handle = memory.handle().try_clone_to_owned()?;
            Ok::<_, Error>(((pages::next_id(), Arc::new(memory)), handle))
        };
        match (0..FRAMES).map(|_| make()).collect::<Result<Vec<_>, _>>() {
            Ok(made) => {
                let (memories, handles): (Vec<_>, Vec<_>) = made.into_iter().unzip();
                let ids = memories.iter().map(|(id, _)| *id).collect();
                self.slots.insert(pane, Slots { size, memories });
                Some((ToPages::Canvas(pane, size, ids), handles))
            }
            Err(error) => {
                eprintln!("there is no memory for a page: {error}");
                None
            }
        }
    }
}

/// What the process plays, as it is needed.
fn asks_for_sound(voice: &Voice) -> Arc<Remote> {
    let voice = voice.clone();
    Arc::new(Remote::new(move |count, heard| voice.say(ToPages::Mix(count, heard))))
}

/// Lets the process ask for things, and gives the other end of that.
fn open_services(services: Services, rules: Rules, child: &Arc<Mutex<Child>>) -> Result<Handle, Error> {
    let (own, other) = Channel::pair()?;
    let child = child.clone();
    std::thread::Builder::new().name("services".into()).spawn(move || match serve(own, services, rules) {
        Error::Closed => {}
        error => {
            eprintln!("pages were ended: {error}");
            let _ = lock(&child).kill();
        }
    })?;
    Ok(other)
}

fn write(
    mut sender: Sender,
    (number, group, can, has_sound): (u64, Group, Vec<Permission>, bool),
    services: Handle,
    sayings: &mpsc::Receiver<(ToPages, Vec<Handle>)>,
) -> Result<(), Error> {
    let start = ToPages::Start {
        clock: wire::clock(),
        region: system_region(),
        first_tab: (number << NUMBERS) + 1,
        is_files: group.is_files,
        can,
        has_sound,
    };
    sender.send(&start, &[services.as_fd()])?;
    for (message, handles) in sayings {
        let handles: Vec<_> = handles.iter().map(AsFd::as_fd).collect();
        sender.send(&message, &handles)?;
    }
    Ok(())
}

/// Says something in any case, which is a no at first.
struct Due(Voice, Option<ToPages>);

impl Due {
    fn say(mut self, message: ToPages) {
        self.1 = Some(message);
    }
}

impl Drop for Due {
    fn drop(&mut self) {
        if let Some(message) = self.1.take() {
            self.0.say(message);
        }
    }
}

/// Hears what the process says.
struct Ear {
    number: u64,
    group: Group,
    services: Services,
    voice: Voice,
    child: Arc<Mutex<Child>>,
    known: Arc<Mutex<Known>>,
    events: mpsc::Sender<Event>,
    wake: Waker,
    /// What the pages play, which is over once this is gone.
    sound: Arc<Remote>,
    speakers: Option<Arc<Mixer>>,
    /// Files that the pages want to save.
    files: HashMap<u64, Inlet>,
    challenges: Challenges,
}

impl Ear {
    fn run(mut self, mut receiver: Receiver, hello: &mpsc::Sender<()>) {
        let error = self.hear_all(&mut receiver, hello).unwrap_err();
        for file in std::mem::take(&mut self.files).into_values() {
            file.fail("the page is gone".to_owned());
        }
        lock(&self.voice.0).take();
        lock(&self.known).stop_seeking(|_, _| true);
        let mut child = lock(&self.child);
        // It may only have closed the channel.
        let _ = child.kill();
        let status = child.wait();
        if !matches!(error, Error::Closed) {
            eprintln!("pages were ended: {error}");
        } else if let Ok(status) = status
            && !status.success()
        {
            eprintln!("the process of the pages broke: {status}");
        }
        drop(child);
        self.tell(Event::Gone(self.number));
    }

    fn tell(&self, event: Event) {
        // This only fails once the window is gone.
        let _ = self.events.send(event);
        (self.wake)();
    }

    fn hear_all(
        &mut self,
        receiver: &mut Receiver,
        hello: &mpsc::Sender<()>,
    ) -> Result<std::convert::Infallible, Error> {
        receiver.allow(MAX_FROM_PAGES);
        match receiver.receive()?.0 {
            FromPages::Hello(VERSION) => _ = hello.send(()),
            // The program may have been replaced since the browser started.
            _ => return Err(Error::Broken("it is of another version")),
        }
        loop {
            let (message, handles) = receiver.receive()?;
            if !handles.is_empty() {
                return Err(Error::Broken("pages have no files to give away"));
            }
            self.hear(message)?;
        }
    }

    /// Whether a tab can have an address here.
    fn may_show(&self, known: &Known, tab: TabId, url: &Url) -> bool {
        self.group.is_files
            || !is_file(url)
            || known.tabs.get(&tab).is_some_and(|tab| tab.files.contains(url))
    }

    /// Whether the user can be asked about something for a page.
    fn can_ask(&self, known: &Known, tab: TabId, url: &Url) -> bool {
        known.tabs.contains_key(&tab) && self.may_show(known, tab, url) && known.shows(tab, url)
    }

    fn is_known(&self, tab: TabId) -> bool {
        lock(&self.known).tabs.contains_key(&tab)
    }

    fn hear(&mut self, message: FromPages) -> Result<(), Error> {
        let news = match message {
            FromPages::Hello(_) => return Err(Error::Broken("it started already")),
            FromPages::News(news) => match self.check(news)? {
                Some(news) => news,
                None => return Ok(()),
            },
            FromPages::Frame { pane, tab, area, id, changed, asked } => {
                let known = lock(&self.known);
                // The window may have another size by now.
                let Some(slots) = known.slots.get(&pane) else { return Ok(()) };
                let Some((_, memory)) = slots.memories.iter().find(|(known, _)| *known == id) else {
                    return Ok(());
                };
                if area.pixels() != slots.size {
                    return Err(Error::Broken("a frame has the wrong size"));
                }
                if !known.tabs.contains_key(&tab) {
                    self.voice.say(ToPages::Return(pane, id));
                    return Ok(());
                }
                // Damage is only a hint. Fall back to a full repaint if it doesn't fit.
                let changed = changed.filter(|parts| {
                    parts.len() <= crate::painter::MAX_PARTS
                        && parts.iter().all(|&[x, y, w, h]| {
                            x.checked_add(w).is_some_and(|end| end <= slots.size.0)
                                && y.checked_add(h).is_some_and(|end| end <= slots.size.1)
                        })
                });
                News::Frame(pane, Frame { tab, area, id, pixels: memory.clone(), changed, asked })
            }
            FromPages::Asks { tab, id, dialog, url, can_block } => {
                let voice = self.voice.clone();
                let reply = Answering::new(move |answer| voice.say(ToPages::Answer(id, answer)));
                // Dropping it is a no.
                if !self.is_known(tab) {
                    return Ok(());
                }
                News::Asks(tab, Question::new(dialog, url, can_block, reply))
            }
            FromPages::Wants { tab, power, url, id } => {
                let due = |no| Due(self.voice.clone(), Some(no));
                let reply = match power {
                    Power::Clipboard => {
                        let due = due(ToPages::Paste(id, None));
                        Reply::Paste(Box::new(move |text| due.say(ToPages::Paste(id, text))))
                    }
                    Power::Location | Power::Notifications => {
                        let due = due(ToPages::Permit(id, Permit::Denied));
                        let (known, own) = (self.known.clone(), url.clone());
                        Reply::Permit(Box::new(move |permit| {
                            let is_noted = own.origin().is_tuple();
                            if permit == Permit::Granted && power == Power::Location && !is_noted {
                                lock(&known).located.insert((tab, own));
                            }
                            due.say(ToPages::Permit(id, permit));
                        }))
                    }
                };
                // Dropping it is a no.
                if !self.can_ask(&lock(&self.known), tab, &url) {
                    return Ok(());
                }
                News::Wants(tab, power, url, reply)
            }
            FromPages::Seeks { tab, url, id, is_exact, after } => {
                let due = Due(self.voice.clone(), Some(ToPages::Place(id, Err(NoPlace::Unavailable))));
                let mut known = lock(&self.known);
                if !known.tabs.contains_key(&tab) || known.seekers.len() >= MAX_SEEKERS {
                    return Ok(());
                }
                // The page only says that it may.
                if !self.can_ask(&known, tab, &url) || !known.may_locate(tab, &url) {
                    due.say(ToPages::Place(id, Err(NoPlace::Denied)));
                    return Ok(());
                }
                let is_wanted = Arc::new(AtomicBool::new(true));
                if known.seekers.insert(id, (tab, is_wanted.clone())).is_some() {
                    return Err(Error::Broken("two scripts wait with the same number"));
                }
                drop(known);
                let known = self.known.clone();
                let answer = move |place| {
                    lock(&known).seekers.remove(&id);
                    due.say(ToPages::Place(id, place));
                };
                News::Seeks(tab, Seeker::new(is_exact, after, is_wanted, answer))
            }
            FromPages::StopsSeeking(id) => {
                lock(&self.known).stop_seeking(|of, _| of == id);
                return Ok(());
            }
            FromPages::Plays => {
                self.sound.begin();
                if let Some(speakers) = &self.speakers {
                    speakers.start(&Sound::new(self.sound.clone()));
                }
                return Ok(());
            }
            FromPages::Sound(moments, is_over) => {
                return if self.sound.take(moments, is_over) {
                    Ok(())
                } else {
                    Err(Error::Broken("nobody asked for so much sound"))
                };
            }
            FromPages::Download { tab, id, file } => {
                {
                    let mut known = lock(&self.known);
                    let is_there = known.tabs.contains_key(&tab);
                    let count = known.saved.get(&tab).copied().unwrap_or(0);
                    if !is_there || count >= pages::MAX_FILES {
                        self.voice.say(ToPages::StopFile(id));
                        return Ok(());
                    }
                    known.saved.insert(tab, count + 1);
                }
                let file = match file {
                    Err(error) => Err(error),
                    Ok((url, name, size)) => {
                        if self.files.contains_key(&id) || self.files.len() >= MAX_FILES {
                            return Err(Error::Broken("there are too many downloads"));
                        }
                        let voice = self.voice.clone();
                        let (inlet, body) = arriving(move |taken| {
                            voice.say(match taken {
                                Taken::Bytes(bytes) => ToPages::TookFile(id, bytes),
                                Taken::Stop => ToPages::StopFile(id),
                            });
                        });
                        self.files.insert(id, inlet);
                        Ok(Download::arriving(url, &name, size, body))
                    }
                };
                News::Download(tab, file)
            }
            FromPages::File(id, data) => {
                return match self.files.get(&id) {
                    Some(file) if !file.push(data) => Err(Error::Broken("a file comes too fast")),
                    _ => Ok(()),
                };
            }
            FromPages::EndFile(id, result) => {
                if let (Some(file), Err(error)) = (self.files.remove(&id), result) {
                    file.fail(error);
                }
                return Ok(());
            }
        };
        self.tell(Event::News(self.number, news));
        Ok(())
    }

    /// Only lets through what can be true.
    fn check(&self, mut news: News) -> Result<Option<News>, Error> {
        let mut known = lock(&self.known);
        match &mut news {
            News::Opened { opener, tab, .. } => {
                if *tab >> NUMBERS != self.number || known.tabs.contains_key(tab) {
                    return Err(Error::Broken("a tab has the number of another one"));
                }
                let Some(Tab { whose, .. }) = known.tabs.get(opener) else {
                    self.voice.say(ToPages::Order(Order::Close(*tab)));
                    return Ok(None);
                };
                let new = Tab { files: HashSet::new(), whose: *whose };
                known.tabs.insert(*tab, new);
            }
            News::State(tab, state) if known.tabs.contains_key(tab) => {
                let visits = state.visits.iter().map(|visit| &visit.url);
                let mut urls = visits.chain(&state.url).chain(&state.target);
                if !urls.all(|url| self.may_show(&known, *tab, url)) {
                    return Err(Error::Broken("a page of the web says that it shows a file"));
                }
                match &state.url {
                    Some(url) => known.shown.insert(*tab, url.clone()),
                    None => known.shown.remove(tab),
                };
                let wants = [state.fullscreen, state.pointer_lock];
                let holds = known.can_hold(*tab, wants);
                [state.fullscreen, state.pointer_lock] = holds;
                if wants[0] && !holds[0] {
                    self.voice.say(ToPages::Order(Order::ExitFullscreen(*tab)));
                }
                if wants[1] && !holds[1] {
                    self.voice.say(ToPages::Order(Order::PointerLock(*tab, false)));
                }
                let is_told = state.sign_in.is_some() && known.sign_ins.get(tab) == state.sign_in.as_ref();
                let has_asked = |ask: &SignIn| self.challenges.has(&ask.url, Some(&ask.realm));
                if !is_told && !state.sign_in.as_ref().is_some_and(has_asked) {
                    state.sign_in = None;
                }
                match &state.sign_in {
                    Some(sign_in) => known.sign_ins.insert(*tab, sign_in.clone()),
                    None => known.sign_ins.remove(tab),
                };
            }
            News::Leaves(tab, departure) if known.tabs.contains_key(tab) => {
                let url = departure.url();
                let is_fine = if self.group.is_files {
                    is_web(url)
                } else {
                    // Only back or forward, to what was there before.
                    departure.entry().is_some() && is_file(url) && self.may_show(&known, *tab, url)
                };
                if !is_fine {
                    return Err(Error::Broken("a page leaves for where it may not go"));
                }
            }
            News::Copied(pane, _) => {
                if !std::mem::take(&mut known.copies) || !known.panes.contains_key(pane) {
                    return Ok(None);
                }
            }
            News::SiteData(pane, all) => {
                if known.lists.pop_front() != Some(*pane) {
                    return Ok(None);
                }
                // Pages do not know of cookies.
                let mut sites: BTreeMap<String, SiteData> =
                    all.drain(..).map(|data| (data.site.clone(), SiteData { cookies: 0, ..data })).collect();
                for (site, cookies) in self.services.browser.count_cookies() {
                    let none = || SiteData { site: site.clone(), cookies: 0, bytes: 0 };
                    sites.entry(site.clone()).or_insert_with(none).cookies = cookies;
                }
                all.extend(sites.into_values());
            }
            _ => {
                if news.tab().is_some_and(|tab| !known.tabs.contains_key(&tab))
                    || news.pane().is_some_and(|pane| !known.panes.contains_key(&pane))
                {
                    return Ok(None);
                }
                // The user cannot be led to files by the web.
                let is_led = |url: &Url| !self.group.is_files && is_file(url);
                match &mut news {
                    News::Blocked(_, url) if is_led(url) => return Ok(None),
                    News::Notices(tab, url, NoticeOrder::Show(notice)) => {
                        let whose = known.tabs.get(tab).map(|tab| tab.whose);
                        let permit = |whose| known.agreed.permit(whose, Permission::Notifications, url);
                        if whose.map(permit) != Some(Permit::Granted) || !known.shows(*tab, url) {
                            let no = Order::Noticed(*tab, notice.id, Noticed::Failed);
                            self.voice.say(ToPages::Order(no));
                            return Ok(None);
                        }
                        for text in [&mut notice.title, &mut notice.body] {
                            let end = (0..=MAX_NOTICE).rev().find(|at| text.is_char_boundary(*at));
                            text.truncate(end.unwrap_or(0));
                        }
                    }
                    News::Menu(_, _, context) => {
                        context.link.take_if(|url| is_led(url));
                        context.picture.take_if(|url| is_led(url));
                    }
                    _ => {}
                }
                if let News::Broken(tab) = news {
                    known.forget(tab);
                }
            }
        }
        Ok(Some(news))
    }
}

#[cfg(test)]
mod tests;
