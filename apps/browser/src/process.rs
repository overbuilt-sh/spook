//! The process that the pages are in, and what it and the browser say.
//!
//! The browser starts it, has all windows, cookies and connections, and opens all
//! files. The pages only get what they ask for, see [`spook_remote`]. A page may
//! have taken over that process, so what comes from there is only believed as far
//! as it makes sense for the tabs that are there. Who breaks the rules is ended.
//!
//! Inside, pages are hosted as they are without it. What cannot be sent is taken
//! out of each [`Order`] and [`News`] at one end and put back at the other.

use crate::files::{self, Dropped};
use crate::pages::{
    self, Answer, Answering, Area, ClipboardKey, Frame, Host, News, Order, PaneId, PasteRequest, Question,
    SpaceId, TabId, Waker, Whose, system_region,
};
use crate::painter::{self, FRAMES, Job};
use crate::platform;
use crate::platform::memory::Pressure;
use crate::powers::{Agreed, Power, Reply};
use crate::sound::{self, Remote};
use crate::trace::{self, Asked};
use serde::{Deserialize, Serialize};
use spook_engine::media::{Device, DeviceKind, Live, LiveSource, Mixer, Mode, Moment, Opening, Sound};
use spook_engine::{
    Borders, ChosenFile, ClipItem, Dialog, Download, NoPlace, NoticeOrder, Noticed, Page, Parcel, Permission,
    Permit, Place, Region, Seeker, Services, SignIn, Tell, TellDevices, TellItem, TellPermit, Url, about,
    is_file, is_web, number_elsewhere, wire,
};
use spook_ipc::{Channel, Error, Handle, Memory, Receiver, Sender, VERSION};
use spook_remote::flow::{Flow, Inlet, Piece, Taken, arriving};
use spook_remote::{Addresses, Challenges, Handover, Home, Rules, connect, serve};
use spook_remote::{Lent, Ticket};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io;
use std::os::fd::AsFd;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// What makes this program the process of the pages.
#[cfg(not(test))]
pub const ARGUMENTS: &[&str] = &["--pages"];
#[cfg(test)]
pub const ARGUMENTS: &[&str] = &["process::tests::be_pages", "--exact", "--ignored", "--nocapture"];

/// What makes it the process that decodes films and sound for them.
#[cfg(not(test))]
const DECODERS: &[&str] = &["--decoders"];
#[cfg(test)]
const DECODERS: &[&str] = &["process::tests::be_decoders", "--exact", "--ignored", "--nocapture"];

/// What has the browser start such processes. Without it, all pages are in its own.
pub const SEPARATE: &str = "--separate-pages";

/// Whether the user wants pages in processes of their own.
pub fn is_wanted() -> bool {
    if cfg!(test) {
        // So that all tests can run both ways.
        return std::env::var_os("SPOOK_APART").is_some();
    }
    std::env::args().skip(1).any(|argument| argument == SEPARATE)
}

/// Runs what this process was started for, if that is not the browser.
pub fn run() -> Option<Result<(), Box<dyn std::error::Error>>> {
    let is_for = |arguments: &[&str]| std::env::args().any(|argument| arguments == [argument.as_str()]);
    if is_for(ARGUMENTS) {
        return Some(main());
    }
    is_for(DECODERS).then(decode)
}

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
/// How much the browser keeps of the `sessionStorage` of a tab for each site.
const MAX_SESSION: usize = 32 << 20;
/// Tabs that pages open have the number of the process in front of theirs.
const NUMBERS: u32 = 40;
/// Pages that share a process. Those with other cookies and stored data never do,
/// and neither do those of different sites.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Group {
    pub whose: Whose,
    pub home: Home,
    /// The tab of a page that belongs to nobody, which is there with what it opens.
    pub alone: Option<TabId>,
}

/// How often the process that decodes can start in some time.
const MAX_STARTS: usize = 10;
const STARTS: Duration = Duration::from_secs(60);

/// How many cameras and microphones can be open, and how often a process can ask which
/// there are before it has an answer.
const MAX_RECORDINGS: usize = 20;
const MAX_LISTS: usize = 20;

/// How many downloads can go on.
const MAX_FILES: usize = 200;
/// How many scripts can wait for the place of the user.
const MAX_SEEKERS: usize = 1000;
/// How much text the system is asked to show at once, in bytes.
const MAX_NOTICE: usize = 2000;
/// How many parts of a frame can be named as changed.
const MAX_PARTS: usize = 64;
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
        /// Whose pages it shows.
        home: Home,
        /// What sites can ask for on this system.
        can: Vec<Permission>,
        /// Whether anybody can hear pages.
        has_sound: bool,
    },
    Order(Order),
    /// The same with files, which stay with the browser unless they are in memory.
    Files(Order, Vec<Option<Ticket>>),
    /// When the user did what the next order is about, if someone wants to know.
    Asked(Asked),
    /// Comes with the memory for frames of this size.
    Canvas(PaneId, (u32, u32), Vec<u64>),
    /// A frame is not needed any more.
    Return(PaneId, u64),
    /// Nothing if the user did something else instead.
    Answer(u64, Option<Answer>),
    /// What is in the clipboard, for who asked.
    Paste(u64, Option<String>),
    PasteItem(u64, Option<ClipItem>),
    /// What the user said.
    Permit(u64, Permit),
    /// Where the user is.
    Place(u64, Result<Place, NoPlace>),
    /// Asks for this many moments of sound, the first of which will be heard then.
    Mix(usize, #[serde(with = "wire::moment")] Instant),
    TookFile(u64, usize),
    StopFile(u64),
    /// Comes with a channel to the process that decodes, unless there is none.
    Decoders,
    /// The cameras and microphones that there are.
    Devices(u64, Vec<Device>),
    /// What one is called, along with the channel for what it gives, or why it is not
    /// open.
    Opened(u64, Result<String, String>),
    /// Has everything written, which is answered with the same number.
    Save(u64),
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
        /// Whether it wants all that is in the clipboard, and not only text.
        is_item: bool,
    },
    /// The user pressed the key for that, and the page let it happen.
    Pastes {
        tab: TabId,
        id: u64,
    },
    Seeks {
        tab: TabId,
        id: u64,
        is_exact: bool,
        after: f64,
    },
    /// Nobody waits for that any more.
    StopsSeeking(u64),
    /// Films or sound need the decoders of the system, which pages cannot reach.
    WantsDecoders,
    /// Wants to know which cameras and microphones there are.
    ListsDevices {
        tab: TabId,
        id: u64,
    },
    /// Wants to use one of them, by the name that it has here.
    OpensDevice {
        tab: TabId,
        id: u64,
        device: String,
        mode: Option<Mode>,
        is_clean: bool,
    },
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
    /// It starts again, with this size if that is known.
    FileAgain(u64, Option<u64>),
    EndFile(u64, Result<(), String>),
    Saved(u64),
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

// The side of the pages.

/// Who waits for something from the browser, by the number that it has there.
#[derive(Default)]
struct Waiting {
    answers: HashMap<u64, Answering<Answer>>,
    pastes: HashMap<u64, Tell>,
    items: HashMap<u64, TellItem>,
    /// These wait for what the user pastes.
    keys: HashMap<u64, Answering<ClipItem>>,
    permits: HashMap<u64, TellPermit>,
    seekers: HashMap<u64, Seeker>,
    lists: HashMap<u64, TellDevices>,
    openings: HashMap<u64, Opening>,
    files: HashMap<u64, Arc<Flow>>,
}

impl Waiting {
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

/// What the program does as the process that decodes. It knows neither the browser nor
/// whose films these are, only the pages at the other end.
fn decode() -> Result<(), Box<dyn std::error::Error>> {
    if has_sandbox() {
        spook_sandbox::enter(&[])?;
    }
    let handle = io::stdin().as_fd().try_clone_to_owned()?;
    match spook_decode::serve(Channel::from_handle(handle)?, spook_decode::System) {
        Error::Closed => std::process::exit(0),
        error => Err(error.into()),
    }
}

/// Has films and sound decoded by another process, which the browser starts.
fn decode_elsewhere(mouth: Mouth) -> mpsc::Sender<Option<Channel>> {
    let (given, decoders) = mpsc::channel();
    let decoders = Mutex::new(decoders);
    let connect = move || {
        let decoders = lock(&decoders);
        // One that came too late.
        while decoders.try_recv().is_ok() {}
        mouth.say(&FromPages::WantsDecoders).then(|| decoders.recv_timeout(RECENT).ok().flatten()).flatten()
    };
    spook_media::decode_elsewhere(Box::new(spook_decode::Decoders::new(Box::new(connect))));
    given
}

/// Ends the process along with the thread that has the pages.
struct EndsProcess;

impl Drop for EndsProcess {
    fn drop(&mut self) {
        std::process::exit(i32::from(std::thread::panicking()));
    }
}

/// Says something to the browser, from any thread. If it is gone, so is this
/// process in a moment, and nobody has to know here.
#[derive(Clone)]
struct Mouth(Arc<Mutex<Sender>>);

impl Mouth {
    fn say(&self, message: &FromPages) -> bool {
        lock(&self.0).send(message, &[]).is_ok()
    }
}

/// Memory of the browser that frames of a pane go to.
struct Canvas {
    size: (u32, u32),
    memories: Vec<(u64, Memory)>,
}

/// Where frames go. The painter draws on memory of its own, which it gets back once
/// the browser is done with the copy.
#[derive(Default)]
struct Canvases {
    all: HashMap<PaneId, Canvas>,
    /// What was drawn, by the number of the copy.
    given: HashMap<u64, (PaneId, Vec<u8>)>,
}

impl Canvases {
    /// Copies a frame, and returns the number of the copy. Those of a size that the
    /// window no longer has come back.
    fn put(&mut self, pane: PaneId, frame: &mut Frame) -> Result<u64, Vec<u8>> {
        let pixels = std::mem::take(&mut frame.pixels);
        let canvas = self.all.get(&pane).filter(|canvas| canvas.size == frame.area.pixels());
        let free = canvas.and_then(|canvas| {
            let free = canvas.memories.iter().find(|(id, _)| !self.given.contains_key(id));
            free.filter(|(_, memory)| memory.write(0, &pixels).is_ok())
        });
        let Some((id, _)) = free else { return Err(pixels) };
        self.given.insert(*id, (pane, pixels));
        Ok(*id)
    }
}

fn host(own: Channel) -> Result<(), Error> {
    let Channel { mut sender, mut receiver } = own;
    receiver.allow(MAX_TO_PAGES);
    sender.send(&FromPages::Hello(VERSION), &[])?;
    let (ToPages::Start { clock, region, first_tab, home, can, has_sound }, handles) = receiver.receive()?
    else {
        return Err(Error::Broken("the first message is something else"));
    };
    wire::set_clock(clock);
    pages::count_from(first_tab);
    spook_engine::count_ports_from(first_tab);
    let services = services(handles)?;
    let network = services.network.clone();
    let mouth = Mouth(Arc::new(Mutex::new(sender)));
    let (orders, inbox) = mpsc::channel();
    let (outbox, news) = mpsc::channel();
    let waiting = Arc::<Mutex<Waiting>>::default();
    let canvases = Arc::<Mutex<Canvases>>::default();
    // Nobody else has decoders that we use.
    let decoders = cfg!(target_os = "macos").then(|| decode_elsewhere(mouth.clone()));
    let plays = mouth.clone();
    let mixer = Arc::new(Mixer::new(move || _ = plays.say(&FromPages::Plays)));
    let speakers = has_sound.then(|| mixer.clone());
    let (ready, jobs) = mpsc::channel();
    let own = orders.clone();
    let is_awaited = Arc::<AtomicBool>::default();
    let awaited = is_awaited.clone();
    let borders = match home {
        Home::Files => Borders::Files,
        Home::Site(site) => Borders::Site(site),
        Home::Nobody => Borders::Nobody,
    };
    let run = move || {
        let _end = EndsProcess;
        let mut first = Page::with_services(800.0, 600.0, services);
        first.set_region(region);
        first.set_borders(borders);
        first.set_mixer(speakers);
        first.set_awaited(awaited.clone());
        let is_urgent = Arc::<AtomicBool>::default();
        let drawn = painter::start(
            first.rasterizer().on_threads(painter::threads()).for_frames(),
            own.clone(),
            outbox.clone(),
            Arc::new(|| {}),
            awaited.clone(),
            is_urgent.clone(),
        );
        let jobs = match drawn {
            Ok(jobs) => jobs,
            Err(error) => {
                eprintln!("pages do not work: {error}");
                std::process::exit(1);
            }
        };
        // This only fails once nobody hears the browser.
        let _ = ready.send(jobs.clone());
        let mut host = Host::new(first, jobs, own, outbox, can, (awaited, is_urgent));
        host.is_apart = true;
        host.run(&inbox);
    };
    spook_engine::spawn_for_pages("pages", run)?;
    let jobs: mpsc::Sender<Job> = jobs.recv().map_err(|_| Error::Closed)?;
    let teller = Teller {
        mouth: mouth.clone(),
        waiting: waiting.clone(),
        canvases: canvases.clone(),
        jobs: jobs.clone(),
    };
    std::thread::Builder::new().name("to browser".into()).spawn(move || teller.tell_all(&news))?;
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
            ToPages::Files(mut order, tickets) => {
                for (file, ticket) in files_of(&mut order).iter_mut().zip(tickets) {
                    if let Some(ticket) = ticket {
                        file.bytes = network.borrow(ticket);
                    }
                }
                let _ = orders.send(order);
            }
            ToPages::Order(order) => {
                if let Order::Wheel(pane, turn, _) = &order {
                    // Whoever draws has to know both at once.
                    is_awaited.store(true, Ordering::Relaxed);
                    let _ = jobs.send(Job::Wheel(*pane, *turn));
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
                let mut canvases = lock(&canvases);
                // Nobody looks at the copies on the last one any more.
                for (_, (_, pixels)) in canvases.given.extract_if(|_, (of, _)| *of == pane) {
                    let _ = jobs.send(Job::Return(pane, pixels));
                }
                if memories.is_empty() {
                    canvases.all.remove(&pane);
                } else {
                    let memories = ids.into_iter().zip(memories).collect();
                    canvases.all.insert(pane, Canvas { size, memories });
                }
            }
            ToPages::Return(pane, id) => {
                if let Some((_, pixels)) = lock(&canvases).given.remove(&id) {
                    let _ = jobs.send(Job::Return(pane, pixels));
                }
            }
            ToPages::Answer(id, answer) => {
                let asker = lock(&waiting).answers.remove(&id);
                if let (Some(asker), Some(answer)) = (asker, answer) {
                    asker.send(answer);
                }
            }
            ToPages::Paste(id, text) => {
                let tell = lock(&waiting).pastes.remove(&id);
                if let Some(tell) = tell {
                    tell(text);
                }
            }
            ToPages::PasteItem(id, item) => {
                let (tell, key) = {
                    let mut waiting = lock(&waiting);
                    (waiting.items.remove(&id), waiting.keys.remove(&id))
                };
                match (tell, key, item) {
                    (Some(tell), _, item) => tell(item),
                    (None, Some(key), Some(item)) => key.send(item),
                    _ => {}
                }
            }
            ToPages::Permit(id, permit) => {
                let tell = lock(&waiting).permits.remove(&id);
                match tell {
                    // The pages have to know it by then, so it may not overtake that.
                    Some(tell) if permit == Permit::Granted => _ = orders.send(Order::Grant(tell)),
                    Some(tell) => tell(permit),
                    None => {}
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
                mouth.say(&FromPages::Sound(moments, is_over));
                // Something may have begun before that was said.
                if is_over && !mixer.is_silent() {
                    mouth.say(&FromPages::Plays);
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
            ToPages::Devices(id, devices) => {
                let tell = lock(&waiting).lists.remove(&id);
                if let Some(tell) = tell {
                    tell(devices);
                }
            }
            ToPages::Opened(id, result) => {
                let opening = lock(&waiting).openings.remove(&id);
                if let Some(Opening { source, answer, .. }) = opening {
                    if let Some(handle) = handles.into_iter().next() {
                        spook_decode::receive_live(handle, &source)?;
                    }
                    answer(result);
                }
            }
            ToPages::Decoders => {
                let channel = handles.into_iter().next().map(Channel::from_handle).transpose()?;
                if let Some(decoders) = &decoders {
                    let _ = decoders.send(channel);
                }
            }
            ToPages::Save(id) => {
                let (done, is_done) = channel();
                let _ = orders.send(Order::Save(done));
                let mouth = mouth.clone();
                std::thread::Builder::new().name("saves".into()).spawn(move || {
                    // It fails if the pages are gone, and then nothing is left to wait for.
                    let _ = is_done.recv();
                    mouth.say(&FromPages::Saved(id));
                })?;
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

/// Passes on what the pages say.
struct Teller {
    mouth: Mouth,
    waiting: Arc<Mutex<Waiting>>,
    canvases: Arc<Mutex<Canvases>>,
    jobs: mpsc::Sender<Job>,
}

impl Teller {
    fn tell_all(&self, news: &mpsc::Receiver<News>) {
        loop {
            let is_seeking = !lock(&self.waiting).seekers.is_empty();
            let next = if is_seeking {
                news.recv_timeout(PAUSE)
            } else {
                news.recv().map_err(|_| RecvTimeoutError::Disconnected)
            };
            match next {
                Ok(news) => self.tell(news),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            if is_seeking {
                let stopped = lock(&self.waiting).stopped();
                for (id, seeker) in stopped {
                    seeker.tell(Err(NoPlace::Unavailable));
                    self.mouth.say(&FromPages::StopsSeeking(id));
                }
            }
        }
    }

    fn tell(&self, news: News) {
        // Whoever waits has to be there before the answer can come.
        let message = match news {
            News::Frame(pane, mut frame) => match lock(&self.canvases).put(pane, &mut frame) {
                Ok(id) => {
                    let Frame { tab, area, changed, asked, .. } = frame;
                    FromPages::Frame { pane, tab, area, id, changed, asked }
                }
                Err(pixels) => {
                    // This only fails along with everything else.
                    let _ = self.jobs.send(Job::Return(pane, pixels));
                    return;
                }
            },
            News::Asks(tab, Question { id, dialog, url, can_block, answer }) => {
                lock(&self.waiting).answers.insert(id, answer);
                FromPages::Asks { tab, id, dialog, url, can_block }
            }
            News::PasteRequested(PasteRequest { tab, reply }) => {
                let id = pages::next_id();
                lock(&self.waiting).keys.insert(id, reply);
                FromPages::Pastes { tab, id }
            }
            News::Wants(tab, power, url, reply) => {
                let (id, mut waiting) = (pages::next_id(), lock(&self.waiting));
                let is_item = matches!(reply, Reply::PasteItem(_));
                match reply {
                    Reply::Paste(tell) => _ = waiting.pastes.insert(id, tell),
                    Reply::PasteItem(tell) => _ = waiting.items.insert(id, tell),
                    Reply::Permit(tell) => _ = waiting.permits.insert(id, tell),
                }
                FromPages::Wants { tab, power, url, id, is_item }
            }
            News::Seeks(tab, seeker) => {
                let (id, is_exact, after) = (pages::next_id(), seeker.is_exact, seeker.after);
                lock(&self.waiting).seekers.insert(id, seeker);
                FromPages::Seeks { tab, id, is_exact, after }
            }
            News::ListsDevices(tab, tell) => {
                let id = pages::next_id();
                lock(&self.waiting).lists.insert(id, tell);
                FromPages::ListsDevices { tab, id }
            }
            News::OpensDevice(tab, opening) => {
                let (id, device) = (pages::next_id(), opening.device.clone());
                let (mode, is_clean) = (opening.mode, opening.is_clean);
                lock(&self.waiting).openings.insert(id, opening);
                FromPages::OpensDevice { tab, id, device, mode, is_clean }
            }
            News::Download(tab, file) => {
                let id = pages::next_id();
                // It must not begin before the browser knows of it.
                let (begin, has_begun) = channel();
                let file = file.and_then(|file| self.send_file(id, file, has_begun));
                self.mouth.say(&FromPages::Download { tab, id, file });
                // Nobody waits if that failed.
                let _ = begin.send(());
                return;
            }
            news => FromPages::News(news),
        };
        self.mouth.say(&message);
    }

    fn send_file(
        &self,
        id: u64,
        Download { url, name, size, body }: Download,
        has_begun: mpsc::Receiver<()>,
    ) -> Result<(Url, String, Option<u64>), String> {
        let flow = Arc::<Flow>::default();
        lock(&self.waiting).files.insert(id, flow.clone());
        let (mouth, waiting) = (self.mouth.clone(), self.waiting.clone());
        let send = move || {
            let _ = has_begun.recv();
            flow.send(body, |piece| match piece {
                Piece::Data(data) => mouth.say(&FromPages::File(id, data)),
                Piece::Again(size) => mouth.say(&FromPages::FileAgain(id, size)),
                Piece::End(result) => mouth.say(&FromPages::EndFile(id, result)),
            });
            lock(&waiting).files.remove(&id);
        };
        let thread = std::thread::Builder::new().name("download".into()).spawn(send);
        thread.map(|_| (url, name, size)).map_err(|error| error.to_string())
    }
}

// The side of the browser.

pub enum Event {
    /// Comes with the number of the process.
    News(u64, News),
    /// The process with this number ended.
    Gone(u64),
    /// Nothing uses the files of a space anymore.
    SpaceClosed(SpaceId),
    /// The process with this number wrote everything that was asked for so.
    Saved(u64, u64),
    /// Nothing that a process saves is on its way any more.
    Rests,
    /// How short memory is, as long as it is.
    Short(Pressure),
    /// A process for the next site is there.
    Spare(Spare),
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
    /// Whether the window did not get what was drawn before the next one.
    is_behind: bool,
    /// Frames that the window has, by where they are in memory, and memory for more.
    given: HashMap<usize, u64>,
    spare: Vec<Vec<u8>>,
}

/// What the browser knows of a tab in the process.
struct Tab {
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
    /// Where the user wanted to copy something, and nothing came since.
    copies: Presses<PaneId>,
    /// Where the user pressed the key to paste, and nothing was asked for since.
    pastes: Presses<TabId>,
    /// The files that the user dropped on each, and whether it can still say that it
    /// wants them. It does not know their names before.
    dropped: HashMap<TabId, (Vec<PathBuf>, bool)>,
    /// Where the user asked what sites stored.
    lists: VecDeque<PaneId>,
    sign_ins: HashMap<TabId, SignIn>,
    agreed: Agreed,
    /// Pages that may know where the user is, although nobody can note that as
    /// their addresses are not those of a site.
    located: HashSet<(TabId, Url)>,
    /// Who waits for the place of the user, and whether that is still so.
    seekers: HashMap<u64, (TabId, Arc<AtomicBool>)>,
    /// What the system calls the devices that the process was told of. It only hears
    /// where in here they are. Cameras and microphones have what they need.
    devices: Vec<(String, Option<Permission>)>,
    /// How many of its questions which there are have no answer yet.
    lists_devices: usize,
    recordings: Vec<Recording>,
}

/// A camera or microphone that is open, or about to be.
struct Recording {
    tab: TabId,
    power: Permission,
    source: Weak<LiveSource>,
    /// Whether anything can come from it yet.
    is_open: bool,
}

pub struct Process {
    pub number: u64,
    services: Services,
    voice: Voice,
    child: Arc<Mutex<Child>>,
    known: Arc<Mutex<Known>>,
    ear: Option<JoinHandle<()>>,
    /// How many files it saves that are not complete.
    saves: Arc<AtomicUsize>,
    whose: Whose,
    rules: Rules,
}

/// A process that is in its sandbox, or soon will be, and has no pages yet. It does not
/// know whose it will get.
pub struct Spare {
    /// Nothing once it has some.
    child: Option<Child>,
    sender: Option<Sender>,
    /// Hears of it once that is so.
    hello: mpsc::Receiver<Result<Receiver, Error>>,
    receiver: Option<Result<Receiver, Error>>,
}

impl Spare {
    pub fn start() -> Result<Self, Error> {
        let (Channel { sender, mut receiver }, handle) = Channel::pair()?;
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
        let child = command.spawn()?;
        let (tell, hello) = channel();
        let hear = move || {
            receiver.allow(MAX_FROM_PAGES);
            let greeting = match receiver.receive() {
                Ok((FromPages::Hello(VERSION), _)) => Ok(receiver),
                // The program may have been replaced since the browser started.
                Ok(_) => Err(Error::Broken("it is of another version")),
                Err(error) => Err(error),
            };
            // Nobody may need it any more.
            let _ = tell.send(greeting);
        };
        let spare = Self { child: Some(child), sender: Some(sender), hello, receiver: None };
        std::thread::Builder::new().name("hello".into()).spawn(hear)?;
        Ok(spare)
    }

    /// Waits until the process is there and gave up everything that it must not
    /// have. Returns whether it did.
    pub fn has_begun(&mut self, limit: Duration) -> bool {
        if self.receiver.is_none() {
            self.receiver = self.hello.recv_timeout(limit).ok();
        }
        matches!(self.receiver, Some(Ok(_)))
    }
}

impl Spare {
    /// Whether it is still there.
    pub fn is_alive(&mut self) -> bool {
        self.child.as_mut().is_some_and(|child| matches!(child.try_wait(), Ok(None)))
    }
}

impl Drop for Spare {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// What a process gets from the browser.
pub struct Outside {
    pub services: Services,
    pub speakers: Option<Arc<Mixer>>,
    /// The answers that are for other processes.
    pub handover: Handover,
    pub events: mpsc::Sender<Event>,
    pub wake: Waker,
}

impl Process {
    /// Gives a process its pages.
    pub fn start(mut spare: Spare, number: u64, group: Group, outside: Outside) -> Result<Self, Error> {
        let Outside { services, speakers, handover, events, wake } = outside;
        let (Some(child), Some(sender)) = (spare.child.take(), spare.sender.take()) else {
            return Err(Error::Closed);
        };
        let (known_by_now, later) = (spare.receiver.take(), std::mem::replace(&mut spare.hello, channel().1));
        let hello = move || known_by_now.unwrap_or_else(|| later.recv().unwrap_or(Err(Error::Closed)));
        let child = Arc::new(Mutex::new(child));
        let can = platform::permissions();
        let agreed = Agreed::new(can.clone());
        let known = Arc::new(Mutex::new(Known { agreed, ..Known::default() }));
        let (say, sayings) = channel();
        let voice = Voice(Arc::new(Mutex::new(Some(say))));
        let (begin, has_begun) = channel();
        let challenges = Challenges::default();
        let own = known.clone();
        let addresses = Addresses::new(move || lock(&own).may_record_somewhere());
        let lent = Lent::default();
        let mut rules = Rules::of(group.home.clone());
        (rules.challenges, rules.addresses) = (challenges.clone(), addresses);
        (rules.lent, rules.handover) = (lent.clone(), handover.of(number));
        let own = open_services(services.clone(), rules.clone(), &child)?;
        let has_sound = speakers.is_some();
        let home = group.home.clone();
        let write = move || {
            if has_begun.recv().is_ok() {
                // Nobody has to know here if this fails.
                let _ = write(sender, (number, home, can, has_sound), own, &lent, &sayings);
            }
        };
        std::thread::Builder::new().name("to pages".into()).spawn(write)?;
        let own_rules = rules.clone();
        let (saves, whose) = (Arc::<AtomicUsize>::default(), group.whose);
        let ear = Ear {
            number,
            group,
            voice: voice.clone(),
            child: child.clone(),
            known: known.clone(),
            events,
            wake,
            sound: asks_for_sound(&voice),
            speakers,
            files: HashMap::new(),
            decoders: Decoders::default(),
            challenges,
            rules,
            saves: saves.clone(),
        };
        let ear =
            std::thread::Builder::new().name("from pages".into()).spawn(move || ear.run(hello, &begin))?;
        Ok(Self { number, services, voice, child, known, ear: Some(ear), saves, whose, rules: own_rules })
    }

    /// Whether a message for this origin may go to its pages, which see all of it.
    pub fn may_read(&self, target: Option<&str>) -> bool {
        target.is_none_or(|target| Url::parse(target).is_ok_and(|target| self.rules.knows(&target)))
    }

    /// Whether files from it are still on their way.
    pub fn is_saving(&self) -> bool {
        self.saves.load(Ordering::Relaxed) > 0
    }

    #[cfg(test)]
    pub fn kill(&self) {
        lock(&self.child).kill().unwrap();
    }

    /// Lets another frame be drawn where this one came from.
    pub fn give_back(&self, pane: PaneId, pixels: Vec<u8>) {
        let mut known = lock(&self.known);
        let Some(slots) = known.slots.get_mut(&pane) else { return };
        // One of another size, or of another process, is of no use here.
        if let Some(id) = slots.given.remove(&pixels.as_ptr().addr()) {
            slots.spare.push(pixels);
            drop(known);
            self.voice.say(ToPages::Return(pane, id));
        }
    }

    pub fn save(&self, id: u64) {
        self.voice.say(ToPages::Save(id));
    }

    pub fn send(&self, order: Order) {
        let may_end = matches!(order, Order::Permits(..) | Order::Close(_));
        let mut known = lock(&self.known);
        if let Order::Pressed(pane, ..) | Order::KeyPressed(pane, _) | Order::ClipboardKey(pane, ..) = &order
            && let Some(tab) = known.panes.get(pane).copied()
        {
            known.saved.remove(&tab);
        }
        if let Order::Pressed(pane, ..)
        | Order::Released(pane, ..)
        | Order::KeyPressed(pane, _)
        | Order::ClipboardKey(pane, ..)
        | Order::Dropping(pane, _) = &order
            && let Some(tab) = known.panes.get(pane).copied()
        {
            known.acted.insert(tab, Instant::now());
        }
        let order = match order {
            Order::ExitFullscreen(tab, number) => {
                known.let_go(tab, 0);
                Order::ExitFullscreen(tab, number)
            }
            Order::PointerLock(tab, false) => {
                known.let_go(tab, 1);
                Order::PointerLock(tab, false)
            }
            Order::Open { tab, space, is_private, history } => {
                let whose = if is_private { Whose::Private } else { Whose::Space(space) };
                known.tabs.insert(tab, Tab { whose });
                Order::Open { tab, space, is_private, history }
            }
            Order::Show(pane, Some(tab)) => {
                known.panes.insert(pane, tab);
                Order::Show(pane, Some(tab))
            }
            Order::Show(pane, None) => {
                self.clear(&mut known, pane);
                Order::Show(pane, None)
            }
            Order::PaneClosed(pane) => {
                self.clear(&mut known, pane);
                Order::PaneClosed(pane)
            }
            Order::Close(tab) => {
                known.forget(tab);
                Order::Close(tab)
            }
            Order::Area(pane, area) => {
                if let Some((message, handles)) = known.canvas(pane, area) {
                    self.voice.say_with(message, handles);
                    self.voice.say(ToPages::Order(Order::Area(pane, area)));
                    // Frames that were on their way had nowhere to go.
                    Order::Missed(pane)
                } else {
                    Order::Area(pane, area)
                }
            }
            Order::ClipboardKey(pane, key, action) => {
                match action {
                    ClipboardKey::Copy | ClipboardKey::Cut => known.copies.note(pane),
                    ClipboardKey::Paste => {
                        if let Some(tab) = known.panes.get(&pane).copied() {
                            known.pastes.note(tab);
                        }
                    }
                }
                Order::ClipboardKey(pane, key, action)
            }
            Order::Hovering(pane, Some(dropped)) => Order::Hovering(pane, Some(unnamed(dropped))),
            Order::Dropping(pane, dropped) => {
                if let Some(tab) = known.panes.get(&pane).copied() {
                    known.dropped.insert(tab, (dropped.paths.clone(), true));
                }
                Order::Dropping(pane, unnamed(dropped))
            }
            Order::Drop(tab, dropped, files) => Order::Drop(tab, unnamed(dropped), files),
            Order::Copy { pane, cut } => {
                known.copies.note(pane);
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
            // Its devices close, and nothing of it is seen.
            Order::Sleep(tab) => {
                known.forget(tab);
                known.tabs.insert(tab, Tab { whose: self.whose });
                Order::Sleep(tab)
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
        let over = if may_end { known.may_not_record() } else { Vec::new() };
        drop(known);
        end(over);
        if let Some(asked) = trace::asked(&order) {
            self.voice.say(ToPages::Asked(asked));
        }
        self.voice.say(ToPages::Order(order));
    }
}

impl Process {
    /// The pane shows nothing of this process any more.
    fn clear(&self, known: &mut Known, pane: PaneId) {
        known.panes.remove(&pane);
        if known.slots.remove(&pane).is_some() {
            self.voice.say(ToPages::Canvas(pane, (0, 0), Vec::new()));
        }
    }
}

/// Pages only hear of what kind files are before they get them.
fn unnamed(dropped: Dropped) -> Dropped {
    Dropped { paths: dropped.paths.iter().map(|path| files::stand_in(path)).collect(), ..dropped }
}

/// What the user gave to a page with an order.
fn files_of(order: &mut Order) -> &mut [ChosenFile] {
    match order {
        Order::Files(_, files) | Order::Drop(_, _, files) => files,
        _ => &mut [],
    }
}

/// Has the process ask for files on the disk, which it never learns the place of.
fn lend(files: &mut [ChosenFile], lent: &Lent) -> Vec<Option<Ticket>> {
    let lend = |file: &mut ChosenFile| {
        if file.bytes.memory().is_some() {
            return None;
        }
        // Without a ticket, it is empty.
        lent.lend(std::mem::take(&mut file.bytes))
    };
    files.iter_mut().map(lend).collect()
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

/// What the user asked for, each good for one answer. Keys can be faster than pages.
struct Presses<T>(VecDeque<(T, Instant)>);

impl<T> Default for Presses<T> {
    fn default() -> Self {
        Self(VecDeque::new())
    }
}

impl<T: PartialEq> Presses<T> {
    /// A page can be busy, but may not keep this for when nobody expects it.
    const LIMIT: Duration = Duration::from_secs(30);

    fn note(&mut self, of: T) {
        self.0.retain(|(_, since)| since.elapsed() < Self::LIMIT);
        self.0.push_back((of, Instant::now()));
    }

    /// Whether there was one, which is used up then.
    fn take(&mut self, of: &T) -> bool {
        self.0.retain(|(_, since)| since.elapsed() < Self::LIMIT);
        let first = self.0.iter().position(|(own, _)| own == of);
        first.and_then(|first| self.0.remove(first)).is_some()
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
        self.pastes.0.retain(|(of, _)| *of != tab);
        self.dropped.remove(&tab);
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

    /// Whether a tab uses a camera, and a microphone.
    fn records(&self, tab: TabId) -> [bool; 2] {
        [Permission::Camera, Permission::Microphone].map(|power| {
            let is_open = |own: &Recording| own.is_open && own.is_there();
            self.recordings.iter().any(|own| own.tab == tab && own.power == power && is_open(own))
        })
    }

    /// Whether the site that the user sees in a tab may use a camera or microphone.
    fn may_record(&self, tab: TabId, power: Permission) -> bool {
        let (Some(Tab { whose, .. }), Some(url)) = (self.tabs.get(&tab), self.shown.get(&tab)) else {
            return false;
        };
        self.agreed.permit(*whose, power, url) == Permit::Granted
    }

    fn may_record_somewhere(&self) -> bool {
        let powers = [Permission::Camera, Permission::Microphone];
        self.tabs.keys().any(|tab| powers.into_iter().any(|power| self.may_record(*tab, power)))
    }

    /// The devices that have to be closed, by [`end`] once nobody has this any more.
    fn may_not_record(&mut self) -> Vec<Arc<LiveSource>> {
        self.recordings.retain(Recording::is_there);
        let over = self.recordings.iter().filter(|own| !self.may_record(own.tab, own.power));
        over.filter_map(|own| own.source.upgrade()).collect()
    }

    /// What a process may know of devices: their names only if the user lets the site
    /// use them, and never what the system calls them.
    fn told(&mut self, tab: TabId, all: Vec<Device>) -> Vec<Device> {
        let may = [Permission::Camera, Permission::Microphone].map(|power| self.may_record(tab, power));
        let mut number = |id: String, power| {
            let at =
                self.devices.iter().position(|known| *known == (id.clone(), power)).unwrap_or_else(|| {
                    self.devices.push((id, power));
                    self.devices.len() - 1
                });
            at.to_string()
        };
        let tell = |device: Device| {
            let (power, may_name) = match device.kind {
                DeviceKind::Camera { .. } => (Some(Permission::Camera), may[0]),
                DeviceKind::Microphone { .. } => (Some(Permission::Microphone), may[1]),
                DeviceKind::Speaker => (None, false),
            };
            let has_group = !device.group.is_empty();
            Device {
                id: number(device.id, power),
                group: if has_group { number(device.group, None) } else { String::new() },
                name: if may_name { device.name } else { String::new() },
                ..device
            }
        };
        all.into_iter().map(tell).collect()
    }

    /// Memory for frames of a new size.
    fn canvas(&mut self, pane: PaneId, area: Area) -> Option<(ToPages, Vec<Handle>)> {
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
                self.slots.insert(
                    pane,
                    Slots { size, memories, is_behind: true, given: HashMap::new(), spare: Vec::new() },
                );
                Some((ToPages::Canvas(pane, size, ids), handles))
            }
            Err(error) => {
                eprintln!("there is no memory for a page: {error}");
                None
            }
        }
    }
}

impl Recording {
    fn is_there(&self) -> bool {
        self.source.upgrade().is_some_and(|source| !source.has_ended())
    }
}

/// Closes devices. That tells others, so nobody may have [`Known`] meanwhile.
fn end(over: Vec<Arc<LiveSource>>) {
    over.iter().for_each(|source| _ = source.feeder().give(&Live::End));
}

/// Tells the window which tabs use a camera or microphone, from any thread.
#[derive(Clone)]
struct Lamp {
    number: u64,
    known: Arc<Mutex<Known>>,
    events: mpsc::Sender<Event>,
    wake: Waker,
}

impl Lamp {
    fn look(&self, tab: TabId) {
        // What is told last has to be true, so nobody else tells anything meanwhile.
        let known = lock(&self.known);
        let records = known.records(tab);
        // This only fails once the window is gone.
        let _ = self.events.send(Event::News(self.number, News::Records(tab, records)));
        drop(known);
        (self.wake)();
    }
}

/// What the process plays, as it is needed.
fn asks_for_sound(voice: &Voice) -> Arc<Remote> {
    let voice = voice.clone();
    Arc::new(Remote::new(move |count, heard| voice.say(ToPages::Mix(count, heard))))
}

/// The process that decodes for that of the pages.
#[derive(Default)]
struct Decoders {
    child: Option<Child>,
    starts: VecDeque<Instant>,
}

impl Decoders {
    /// Starts another one instead of the last, and gives the end for the pages. They
    /// only ask for it if they lost that.
    fn start(&mut self) -> Result<Handle, Error> {
        self.end();
        self.starts.retain(|start| start.elapsed() < STARTS);
        if self.starts.len() >= MAX_STARTS {
            return Err(Error::Broken("what decodes films ends too often"));
        }
        self.starts.push_back(Instant::now());
        let (own, other) = std::os::unix::net::UnixStream::pair()?;
        let mut command = if has_sandbox() {
            spook_sandbox::decoders()?
        } else {
            let mut command = Command::new(std::env::current_exe()?);
            command.arg(NO_SANDBOX);
            command
        };
        command.args(DECODERS).stdin(Stdio::from(Handle::from(own)));
        if cfg!(test) {
            command.stdout(Stdio::null());
        }
        self.child = Some(command.spawn()?);
        Ok(other.into())
    }

    fn end(&mut self) {
        if let Some(mut child) = self.child.take() {
            // It may have ended by itself.
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for Decoders {
    fn drop(&mut self) {
        self.end();
    }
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
    (number, home, can, has_sound): (u64, Home, Vec<Permission>, bool),
    services: Handle,
    lent: &Lent,
    sayings: &mpsc::Receiver<(ToPages, Vec<Handle>)>,
) -> Result<(), Error> {
    let start = ToPages::Start {
        clock: wire::clock(),
        region: system_region(),
        first_tab: (number << NUMBERS) + 1,
        home,
        can,
        has_sound,
    };
    sender.send(&start, &[services.as_fd()])?;
    for (message, handles) in sayings {
        let message = match message {
            ToPages::Order(mut order @ (Order::Files(..) | Order::Drop(..))) => {
                let tickets = lend(files_of(&mut order), lent);
                ToPages::Files(order, tickets)
            }
            message => message,
        };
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

    /// Somebody else says it.
    fn answered(mut self) {
        self.1 = None;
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
    decoders: Decoders,
    challenges: Challenges,
    rules: Rules,
    /// How many of the files are not complete.
    saves: Arc<AtomicUsize>,
}

impl Ear {
    fn run(mut self, hello: impl FnOnce() -> Result<Receiver, Error>, begin: &mpsc::Sender<()>) {
        let error = self.hear_all(hello, begin).unwrap_err();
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
        hello: impl FnOnce() -> Result<Receiver, Error>,
        begin: &mpsc::Sender<()>,
    ) -> Result<std::convert::Infallible, Error> {
        let mut receiver = hello()?;
        // Nobody has to hear it if the browser does not need the process any more.
        let _ = begin.send(());
        loop {
            let (message, handles) = receiver.receive()?;
            if !handles.is_empty() {
                return Err(Error::Broken("pages have no files to give away"));
            }
            self.hear(message)?;
        }
    }

    /// Whether a page can have an address here.
    fn may_show(&self, url: &Url) -> bool {
        self.group.home.has(&about(url))
    }

    /// Whether the user can be asked about something for a page.
    fn can_ask(&self, known: &Known, tab: TabId, url: &Url) -> bool {
        known.tabs.contains_key(&tab) && self.may_show(url) && known.shows(tab, url)
    }

    fn is_known(&self, tab: TabId) -> bool {
        lock(&self.known).tabs.contains_key(&tab)
    }

    fn lamp(&self) -> Lamp {
        let (known, events) = (self.known.clone(), self.events.clone());
        Lamp { number: self.number, known, events, wake: self.wake.clone() }
    }

    /// Opens a camera or microphone if the user said yes to the site, and sees the tab.
    fn open_device(&self, tab: TabId, id: u64, device: &str, mode: Option<Mode>, is_clean: bool) {
        let refused = || Err("The browser does not open it".to_owned());
        let due = Due(self.voice.clone(), Some(ToPages::Opened(id, refused())));
        let power = if mode.is_some() { Permission::Camera } else { Permission::Microphone };
        let source = LiveSource::new();
        let device = {
            let mut known = lock(&self.known);
            known.recordings.retain(Recording::is_there);
            // Nobody would know who films them in a tab that is not seen.
            let is_seen = known.panes.values().any(|shown| *shown == tab);
            if !is_seen || !known.may_record(tab, power) || known.recordings.len() >= MAX_RECORDINGS {
                return;
            }
            let at = device.parse::<usize>().ok();
            let Some((device, needs)) = at.and_then(|at| known.devices.get(at)).cloned() else { return };
            if needs != Some(power) {
                return;
            }
            let source = Arc::downgrade(&source);
            known.recordings.push(Recording { tab, power, source, is_open: false });
            device
        };
        let lamp = self.lamp();
        let (own, voice) = (source.clone(), self.voice.clone());
        let answer = move |result: Result<String, String>| {
            let name = match result {
                Ok(name) => name,
                Err(why) => return due.say(ToPages::Opened(id, Err(why))),
            };
            {
                // The user may have changed their mind while the system asked as well.
                let mut known = lock(&lamp.known);
                let may = known.may_record(tab, power);
                let is_it = |one: &&mut Recording| std::ptr::eq(one.source.as_ptr(), Arc::as_ptr(&own));
                match known.recordings.iter_mut().find(is_it) {
                    Some(recording) if may => recording.is_open = true,
                    _ => return,
                }
            }
            lamp.look(tab);
            let later = lamp.clone();
            match spook_decode::send_live(own, move || later.look(tab)) {
                Ok(handle) => {
                    due.answered();
                    voice.say_with(ToPages::Opened(id, Ok(name)), vec![handle]);
                }
                // The device closes with its source.
                Err(_) => lamp.look(tab),
            }
        };
        platform::devices::open(Opening { device, mode, is_clean, source, answer: Box::new(answer) });
    }

    fn hear(&mut self, message: FromPages) -> Result<(), Error> {
        let news = match message {
            FromPages::Hello(_) => return Err(Error::Broken("it started already")),
            FromPages::News(news) => {
                let may_end = matches!(news, News::State(..));
                let checked = self.check(news)?;
                if may_end {
                    // The tab may show another site now.
                    let over = lock(&self.known).may_not_record();
                    end(over);
                }
                match checked {
                    Some(news) => news,
                    None => return Ok(()),
                }
            }
            FromPages::Frame { pane, tab, area, id, changed, asked } => {
                let mut known = lock(&self.known);
                let is_there = known.tabs.contains_key(&tab);
                // The window may have another size by now.
                let Some(slots) = known.slots.get_mut(&pane) else { return Ok(()) };
                let Some((_, memory)) = slots.memories.iter().find(|(known, _)| *known == id) else {
                    return Ok(());
                };
                if area.pixels() != slots.size {
                    return Err(Error::Broken("a frame has the wrong size"));
                }
                if !is_there {
                    slots.is_behind = true;
                    self.voice.say(ToPages::Return(pane, id));
                    return Ok(());
                }
                if slots.given.values().any(|given| *given == id) {
                    return Err(Error::Broken("a frame is where the window looks at another one"));
                }
                // The process can still change the shared memory, so the window gets a copy.
                let mut pixels = slots.spare.pop().unwrap_or_default();
                pixels.resize(bytes(slots.size), 0);
                memory.read(0, &mut pixels)?;
                slots.given.insert(pixels.as_ptr().addr(), id);
                // Damage is only a hint. Fall back to a full repaint if it doesn't fit.
                let is_behind = std::mem::take(&mut slots.is_behind);
                let changed = changed.filter(|parts| {
                    !is_behind
                        && parts.len() <= MAX_PARTS
                        && parts.iter().all(|&[x, y, w, h]| {
                            x.checked_add(w).is_some_and(|end| end <= slots.size.0)
                                && y.checked_add(h).is_some_and(|end| end <= slots.size.1)
                        })
                });
                News::Frame(pane, Frame { tab, area, pixels, changed, asked })
            }
            FromPages::Asks { tab, id, dialog, url, can_block } => {
                let due = Due(self.voice.clone(), Some(ToPages::Answer(id, None)));
                let reply = Answering::new(move |answer| due.say(ToPages::Answer(id, Some(answer))));
                // Dropping it is an answer too.
                if !self.is_known(tab) {
                    return Ok(());
                }
                News::Asks(tab, Question::new(dialog, url, can_block, reply))
            }
            FromPages::Pastes { tab, id } => {
                let due = Due(self.voice.clone(), Some(ToPages::PasteItem(id, None)));
                // Only the user can want that.
                if !lock(&self.known).pastes.take(&tab) {
                    return Ok(());
                }
                let reply = Answering::new(move |item| due.say(ToPages::PasteItem(id, Some(item))));
                News::PasteRequested(PasteRequest { tab, reply })
            }
            FromPages::ListsDevices { tab, id } => {
                let due = Due(self.voice.clone(), Some(ToPages::Devices(id, Vec::new())));
                let mut known = lock(&self.known);
                if !known.tabs.contains_key(&tab) || known.lists_devices >= MAX_LISTS {
                    return Ok(());
                }
                known.lists_devices += 1;
                drop(known);
                let known = self.known.clone();
                platform::devices::list(Box::new(move |all| {
                    let mut known = lock(&known);
                    known.lists_devices -= 1;
                    let all = known.told(tab, all);
                    drop(known);
                    due.say(ToPages::Devices(id, all));
                }));
                return Ok(());
            }
            FromPages::OpensDevice { tab, id, device, mode, is_clean } => {
                // Only microphones have echo.
                self.open_device(tab, id, &device, mode, is_clean && mode.is_none());
                return Ok(());
            }
            FromPages::WantsDecoders if !cfg!(target_os = "macos") => {
                return Err(Error::Broken("there are no decoders on this system"));
            }
            FromPages::WantsDecoders => {
                let handles = match self.decoders.start() {
                    Ok(handle) => vec![handle],
                    Err(error) => {
                        eprintln!("films cannot be decoded: {error}");
                        Vec::new()
                    }
                };
                self.voice.say_with(ToPages::Decoders, handles);
                return Ok(());
            }
            FromPages::Saved(id) => {
                self.tell(Event::Saved(self.number, id));
                return Ok(());
            }
            FromPages::Wants { tab, power, url, id, is_item } => {
                let due = |no| Due(self.voice.clone(), Some(no));
                let reply = match power {
                    Power::Clipboard if is_item => {
                        let due = due(ToPages::PasteItem(id, None));
                        Reply::PasteItem(Box::new(move |item| due.say(ToPages::PasteItem(id, item))))
                    }
                    Power::Clipboard => {
                        let due = due(ToPages::Paste(id, None));
                        Reply::Paste(Box::new(move |text| due.say(ToPages::Paste(id, text))))
                    }
                    Power::Location | Power::Notifications | Power::Camera | Power::Microphone => {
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
            FromPages::Seeks { tab, id, is_exact, after } => {
                let due = Due(self.voice.clone(), Some(ToPages::Place(id, Err(NoPlace::Unavailable))));
                let mut known = lock(&self.known);
                if !known.tabs.contains_key(&tab) || known.seekers.len() >= MAX_SEEKERS {
                    return Ok(());
                }
                // The page only says that it may, so this goes by what the user sees.
                let shown = known.shown.get(&tab).cloned();
                let may = |url: Url| self.can_ask(&known, tab, &url) && known.may_locate(tab, &url);
                if !shown.is_some_and(may) {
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
                        self.saves.fetch_add(1, Ordering::Relaxed);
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
            FromPages::FileAgain(id, size) => {
                if let Some(file) = self.files.get(&id) {
                    file.again(size);
                }
                return Ok(());
            }
            FromPages::EndFile(id, result) => {
                if let Some(file) = self.files.remove(&id) {
                    if let Err(error) = result {
                        file.fail(error);
                    }
                    if self.saves.fetch_sub(1, Ordering::Relaxed) == 1 {
                        self.tell(Event::Rests);
                    }
                }
                return Ok(());
            }
        };
        let said = if let News::State(tab, state) = &news { Some((*tab, state.records)) } else { None };
        self.tell(Event::News(self.number, news));
        // A device may have opened or closed since that was written.
        if let Some((tab, records)) = said
            && lock(&self.known).records(tab) != records
        {
            self.lamp().look(tab);
        }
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
                let Some(Tab { whose }) = known.tabs.get(opener) else {
                    self.voice.say(ToPages::Order(Order::Close(*tab)));
                    return Ok(None);
                };
                let new = Tab { whose: *whose };
                known.tabs.insert(*tab, new);
            }
            News::Related(tab, opener, _) => {
                let is_here = |tab: &TabId| known.tabs.contains_key(tab);
                let is_fine = is_here(tab) && opener.as_ref().is_none_or(|(opener, _)| is_here(opener));
                return Ok(is_fine.then_some(news));
            }
            // Whether the two may talk is checked by who knows all tabs.
            News::Sends(_, parcel) => match parcel {
                Parcel::Message(mail) => {
                    // Nobody can speak for a site whose documents are not here.
                    let is_known = |origin: Url| self.rules.knows(&origin);
                    if mail.from != "null" && !Url::parse(&mail.from).is_ok_and(is_known) {
                        return Ok(None);
                    }
                }
                Parcel::Navigate { request, .. } => {
                    self.rules.check_departing(request);
                    if !is_web(&request.url) {
                        return Ok(None);
                    }
                }
                Parcel::Close | Parcel::Focus | Parcel::Port { .. } | Parcel::PortClosed => {}
            },
            News::Rested(tab, None) => return Ok(known.tabs.contains_key(tab).then_some(news)),
            News::Keeps(tab, session) | News::Rested(tab, Some(session)) => {
                let mut room = MAX_SESSION;
                session.retain(|(key, text)| {
                    let fits = self.group.home.has_key(key) && text.len() <= room;
                    room -= if fits { text.len() } else { 0 };
                    fits
                });
                return Ok(known.tabs.contains_key(tab).then_some(news));
            }
            News::State(tab, state) if known.tabs.contains_key(tab) => {
                let visits = state.visits.iter().map(|visit| &visit.url);
                let mut urls = visits.filter(|url| number_elsewhere(url).is_none()).chain(&state.url);
                if !urls.all(|url| self.may_show(url)) {
                    return Err(Error::Broken("a page says that it is of another site"));
                }
                // It may go to other sites, but not to files.
                state.target.take_if(|url| !self.may_show(url) && !is_web(url));
                match &state.url {
                    Some(url) => known.shown.insert(*tab, url.clone()),
                    None => known.shown.remove(tab),
                };
                // What the user sees of that is what is open, whatever a page says.
                state.records = known.records(*tab);
                let wants = [state.fullscreen, state.pointer_lock];
                let holds = known.can_hold(*tab, wants);
                [state.fullscreen, state.pointer_lock] = holds;
                if wants[0] && !holds[0] {
                    self.voice.say(ToPages::Order(Order::ExitFullscreen(*tab, state.left)));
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
                if let Some(answer) = departure.request.answer {
                    // It may have waited too long.
                    let Some(url) = self.rules.handover.url(answer) else {
                        self.voice.say(ToPages::Order(Order::Stop(*tab)));
                        return Ok(None);
                    };
                    departure.lead_to(url);
                }
                // Back and forward, it only knows that there is something.
                let leads_back = departure.entry().is_some() && number_elsewhere(departure.url()).is_some();
                if !is_web(departure.url()) && !leads_back {
                    return Err(Error::Broken("a page leaves for where it may not go"));
                }
                self.rules.check_departing(&mut departure.request);
            }
            // The browser goes by the names that it knows.
            News::WantsDropped(tab, dropped) => {
                let Some((paths, can_want)) = known.dropped.get_mut(tab) else { return Ok(None) };
                if !std::mem::take(can_want) {
                    return Ok(None);
                }
                dropped.paths.clone_from(paths);
            }
            News::LeavesDropped(tab, paths) => {
                let Some((real, _)) = known.dropped.remove(tab) else { return Ok(None) };
                *paths = real;
            }
            News::Copied(pane, _) => {
                if !known.copies.take(pane) || !known.panes.contains_key(pane) {
                    return Ok(None);
                }
            }
            // The browser knows the rest.
            News::SiteData(pane, all) => {
                if known.lists.pop_front() != Some(*pane) {
                    return Ok(None);
                }
                // Pages do not know of cookies.
                all.iter_mut().for_each(|data| data.cookies = 0);
            }
            _ => {
                if tab_of(&news).is_some_and(|tab| !known.tabs.contains_key(&tab))
                    || pane_of(&news).is_some_and(|pane| !known.panes.contains_key(&pane))
                {
                    return Ok(None);
                }
                // The user cannot be led to files by the web.
                let is_led = |url: &Url| self.group.home != Home::Files && is_file(url);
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
                        [&mut notice.title, &mut notice.body].into_iter().for_each(shorten);
                    }
                    News::Plays(_, Some(now)) => {
                        [&mut now.title, &mut now.artist, &mut now.album].into_iter().for_each(shorten);
                        now.artwork.retain(|[url, ..]| Url::parse(url).is_ok_and(|url| !is_led(&url)));
                        // The system gets these numbers.
                        now.duration = now.duration.filter(|length| length.is_finite() && *length >= 0.0);
                        now.position = if now.position.is_finite() { now.position } else { 0.0 };
                        now.rate = if now.rate.is_finite() { now.rate } else { 1.0 };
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

/// Whether a process with this number counted so far.
pub fn is_of(number: u64, process: u64) -> bool {
    number >> NUMBERS == process
}

/// Nobody reads more than this outside of the window.
fn shorten(text: &mut String) {
    let end = (0..=MAX_NOTICE).rev().find(|at| text.is_char_boundary(*at));
    text.truncate(end.unwrap_or(0));
}

/// The tab that something is about, if it is about one.
pub fn tab_of(news: &News) -> Option<TabId> {
    match news {
        News::Inspected(tab, ..)
        | News::State(tab, _)
        | News::Broken(tab)
        | News::Opened { opener: tab, .. }
        | News::Blocked(tab, _)
        | News::Closes(tab)
        | News::Focuses(tab)
        | News::Asks(tab, _)
        | News::PasteRequested(PasteRequest { tab, .. })
        | News::WantsDropped(tab, _)
        | News::LeavesDropped(tab, _)
        | News::WantsFiles(tab, _)
        | News::Copies(tab, _)
        | News::CopiesItem(tab, _)
        | News::Wants(tab, ..)
        | News::Seeks(tab, _)
        | News::Records(tab, _)
        | News::ListsDevices(tab, _)
        | News::OpensDevice(tab, _)
        | News::Notices(tab, ..)
        | News::Plays(tab, _)
        | News::WantsChoice(tab, _)
        | News::WantsValue(tab, _)
        | News::Problem(tab, _)
        | News::Download(tab, _)
        | News::Prints(tab)
        | News::Printed(tab, ..)
        | News::Found(tab, _)
        | News::Leaves(tab, _)
        | News::Stays(tab)
        | News::Cuts(tab)
        | News::Keeps(tab, _)
        | News::Rested(tab, _)
        | News::Accessible(tab, _)
        | News::Objects(tab, _) => Some(*tab),
        News::Frame(_, frame) => Some(frame.tab),
        News::Cursor(..)
        | News::Copied(..)
        | News::Caret(..)
        | News::FreeKey(..)
        | News::Link(..)
        | News::Menu(..)
        | News::SiteData(..)
        | News::Related(..)
        | News::Sends(..)
        | News::SpaceClosed(_)
        | News::SpaceForgets(..) => None,
    }
}

/// The pane that something is about, if a page in it says so.
fn pane_of(news: &News) -> Option<PaneId> {
    match news {
        News::Cursor(pane, _)
        | News::Copied(pane, _)
        | News::Caret(pane, _)
        | News::FreeKey(pane, _)
        | News::Link(pane, _)
        | News::Menu(pane, ..)
        | News::Frame(pane, _) => Some(*pane),
        _ => None,
    }
}

#[cfg(test)]
mod tests;
