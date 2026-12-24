//! Spaces: sets of tabs that know nothing of each other, as if each was in a
//! browser of its own.
//!
//! Whatever sites could recognize the user by belongs to one space, and so does
//! what the user did there: logins, stored data, connections, tabs, the history,
//! bookmarks and what sites may do. Only the settings are for all of them.
//!
//! The first one has its files in the profile itself, where they were before
//! there were others. Each of the others has a directory in `spaces` with the
//! same files. Browsers from before that only see the first one.

use crate::bookmarks::{self, Bookmarks};
use crate::downloads::{self, Downloads};
use crate::history::{self, History};
use crate::pages::{SpaceId, Whose};
use crate::session::{self, SavedWindow, Session};
use crate::settings::Sites;
use crate::store::{Store, replace};
use crate::tabs::Saved;
use serde_json::{Map, Value, json};
use std::cell::{Cell, RefCell};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const FIRST: SpaceId = 0;
const DIRECTORY: &str = "spaces";
/// What a space is called and the like. Without it, a directory is no space.
const FILE: &str = "space.json";
const SITES: &str = "sites.json";
/// Is there if the user deleted the space, until all of it is gone.
const GONE: &str = "gone";
/// The end of the names of directories that are not spaces yet, or not anymore.
const UNREADY: &str = ".new";
/// The history is written at most this often.
const HISTORY_INTERVAL: Duration = Duration::from_secs(30);
const LONGEST_NAME: usize = 40;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Color {
    #[default]
    Blue,
    Purple,
    Pink,
    Red,
    Orange,
    Yellow,
    Green,
    Gray,
}

impl Color {
    pub const ALL: [Self; 8] = [
        Self::Blue,
        Self::Purple,
        Self::Pink,
        Self::Red,
        Self::Orange,
        Self::Yellow,
        Self::Green,
        Self::Gray,
    ];

    /// What files call it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Blue => "blue",
            Self::Purple => "purple",
            Self::Pink => "pink",
            Self::Red => "red",
            Self::Orange => "orange",
            Self::Yellow => "yellow",
            Self::Green => "green",
            Self::Gray => "gray",
        }
    }
}

/// How the user knows a space.
#[derive(Clone, Debug, PartialEq)]
pub struct Look {
    pub name: String,
    pub color: Color,
    /// What a later version wrote, to give it back.
    rest: Map<String, Value>,
}

impl Look {
    pub fn new(name: &str, color: Color) -> Self {
        Self { name: named(name).unwrap_or_else(|| "Space".to_owned()), color, rest: Map::new() }
    }

    fn from_text(text: &str) -> Option<Self> {
        let Value::Object(mut all) = serde_json::from_str(text).ok()? else { return None };
        let name = all.remove("name").and_then(|name| named(name.as_str()?));
        let color = all.remove("color").unwrap_or_default();
        let color = Color::ALL.into_iter().find(|known| Some(known.name()) == color.as_str());
        Some(Self { name: name?, color: color.unwrap_or_default(), rest: all })
    }

    fn to_text(&self) -> String {
        let mut all = self.rest.clone();
        all.insert("name".into(), self.name.as_str().into());
        all.insert("color".into(), self.color.name().into());
        Value::Object(all).to_string()
    }
}

/// A name without what does not belong into one, or nothing if that is all.
pub fn named(text: &str) -> Option<String> {
    let words: Vec<&str> = text.split(|c: char| c.is_whitespace() || c.is_control()).collect();
    let words: Vec<&str> = words.into_iter().filter(|word| !word.is_empty()).collect();
    let name: String = words.join(" ").chars().take(LONGEST_NAME).collect();
    Some(name.trim_end().to_owned()).filter(|name| !name.is_empty())
}

pub struct Space {
    pub id: SpaceId,
    pub look: RefCell<Look>,
    /// What the user chose for sites.
    pub sites: RefCell<Sites>,
    pub history: RefCell<History>,
    pub bookmarks: RefCell<Bookmarks>,
    /// Closed tabs, the last one at the end, with where they were.
    pub closed: RefCell<Vec<(Saved, usize)>>,
    /// Tabs that are in no window, but come back along with the space.
    pub resting: RefCell<Vec<SavedWindow>>,
    /// Whether what is above was read, and pages can use the data.
    is_open: Cell<bool>,
    saved: RefCell<Written>,
}

/// What was written last.
#[derive(Default)]
struct Written {
    session: String,
    look: String,
    sites: String,
    history: Option<Instant>,
}

impl Space {
    fn new(id: SpaceId, look: Look) -> Self {
        Self {
            id,
            saved: RefCell::new(Written { look: look.to_text(), ..Written::default() }),
            look: RefCell::new(look),
            sites: RefCell::default(),
            history: RefCell::default(),
            bookmarks: RefCell::default(),
            closed: RefCell::default(),
            resting: RefCell::default(),
            is_open: Cell::new(false),
        }
    }

    pub fn is_open(&self) -> bool {
        self.is_open.get()
    }

    /// How many tabs are in no window.
    pub fn resting_tabs(&self) -> usize {
        self.resting.borrow().iter().map(|window| window.tabs.len()).sum()
    }

    /// Takes the tabs that are in no window out, all as one.
    pub fn take_resting(&self) -> Option<SavedWindow> {
        let mut all = self.resting.take().into_iter();
        let mut one = all.next()?;
        for window in all {
            (one.active, one.place) = (one.tabs.len() + window.active, window.place.or(one.place));
            one.tabs.extend(window.tabs);
        }
        Some(one)
    }

    /// Reads what only matters once the space is used. Returns whether this is
    /// the first time.
    pub fn open(&self, store: &Store) -> bool {
        if self.is_open.replace(true) {
            return false;
        }
        self.history.replace(store.load(&self.file(history::FILE), History::from_text));
        self.bookmarks.replace(store.load(&self.file(bookmarks::FILE), Bookmarks::from_text));
        // Those of the first one are in the settings.
        if self.id != FIRST {
            let sites = store.load(&self.file(SITES), Sites::from_text);
            self.saved.borrow_mut().sites = sites.to_text();
            self.sites.replace(sites);
        }
        true
    }

    /// The name that the store has for a file of it.
    fn file(&self, name: &str) -> String {
        if self.id == FIRST { name.to_owned() } else { format!("{DIRECTORY}/{}/{name}", self.id) }
    }

    /// Reads which files were downloaded in it.
    pub fn read_downloads(&self, store: &Store, all: &mut Downloads) {
        let all = RefCell::new(all);
        store.load(&self.file(downloads::FILE), |text| all.borrow_mut().restore(Whose::Space(self.id), text));
    }

    pub fn write_downloads(&self, store: &Store, all: &mut Downloads) {
        if self.is_open()
            && let Some(text) = all.changed(Whose::Space(self.id))
        {
            store.write(&self.file(downloads::FILE), text);
        }
    }

    /// Writes what changed, with the tabs that are open in windows.
    pub fn save(&self, store: &Store, windows: Vec<SavedWindow>, running: Option<u64>) {
        let mut saved = self.saved.borrow_mut();
        let windows = windows.into_iter().chain(self.resting.borrow().iter().cloned()).collect();
        // Only the first one tells how the browser ended.
        let is_first = self.id == FIRST;
        let (is_running, crashes) =
            (is_first && running.is_some(), running.filter(|_| is_first).unwrap_or(0));
        let session = Session { windows, is_running, crashes }.to_text();
        if session != saved.session {
            store.write(&self.file(session::FILE), session.clone());
            saved.session = session;
        }
        let look = self.look.borrow().to_text();
        if look != saved.look {
            store.write(&self.file(FILE), look.clone());
            saved.look = look;
        }
        if !self.is_open() {
            return;
        }
        let sites = self.sites.borrow().to_text();
        if !is_first && sites != saved.sites {
            store.write(&self.file(SITES), sites.clone());
            saved.sites = sites;
        }
        let mut bookmarks = self.bookmarks.borrow_mut();
        if std::mem::take(&mut bookmarks.is_changed) {
            store.write(&self.file(bookmarks::FILE), bookmarks.to_text());
        }
        // This is a lot to write for every page.
        let mut history = self.history.borrow_mut();
        let is_early = saved.history.is_some_and(|last| last.elapsed() < HISTORY_INTERVAL);
        if history.is_changed && (running.is_none() || !is_early) {
            (history.is_changed, saved.history) = (false, Some(Instant::now()));
            store.write(&self.file(history::FILE), history.to_text());
        }
    }
}

/// Where the data of a space is.
pub fn directory(profile: &Path, id: SpaceId) -> PathBuf {
    if id == FIRST { profile.to_owned() } else { profile.join(DIRECTORY).join(id.to_string()) }
}

/// All spaces, the oldest first, and how the first one ended the last time. There
/// is at least one. This also ends what was interrupted.
pub fn load(store: &Store) -> (Vec<Space>, Session, SpaceId) {
    let mut spaces = Vec::new();
    let mut next = FIRST + 1;
    if let Some(profile) = store.directory() {
        let names = fs::read_dir(profile.join(DIRECTORY)).into_iter().flatten().flatten();
        for name in names.filter_map(|entry| entry.file_name().into_string().ok()) {
            let start = name.strip_suffix(UNREADY).unwrap_or(&name);
            // Whatever else there is, it is not from here.
            let Some(id) = start.parse::<SpaceId>().ok().filter(|id| id.to_string() == *start) else {
                continue;
            };
            next = next.max(id.saturating_add(1));
            let directory = profile.join(DIRECTORY).join(&name);
            let has = |file: &str| directory.join(file).try_exists().unwrap_or(true);
            // It is there, even if nothing understood it.
            let is_space = has(FILE) || has(&format!("{FILE}.unreadable"));
            if start != name || !is_space || has(GONE) {
                store.run(move || remove(&directory));
            } else if id != FIRST {
                spaces.push(id);
            }
        }
    }
    spaces.sort_unstable();
    let known = |id: SpaceId| {
        let name = if id == FIRST { "Personal".to_owned() } else { format!("Space {}", id + 1) };
        let file = if id == FIRST { FILE.to_owned() } else { format!("{DIRECTORY}/{id}/{FILE}") };
        let look = store.load(&file, |text| Look::from_text(text).map(Some));
        let is_known = look.is_some();
        let space = Space::new(id, look.unwrap_or_else(|| Look::new(&name, Color::default())));
        if !is_known {
            space.saved.borrow_mut().look.clear();
        }
        space
    };
    let mut session = Session::default();
    let mut list = Vec::new();
    if !is_first_gone(store) || spaces.is_empty() {
        list.push(known(FIRST));
    }
    list.extend(spaces.into_iter().map(known));
    for space in &list {
        let mut own = store.load(&space.file(session::FILE), Session::from_text);
        space.resting.replace(std::mem::take(&mut own.windows));
        if space.id == FIRST {
            session = own;
        }
    }
    (list, session, next)
}

/// Whether the user deleted the first space. What is left of it is removed.
fn is_first_gone(store: &Store) -> bool {
    let Some(profile) = store.directory().map(Path::to_owned) else { return false };
    let Ok(state) = fs::read_to_string(profile.join(GONE)) else { return false };
    // An earlier version, which does not know of this, may have used it since.
    if state == "done" && profile.join(session::FILE).exists() {
        let _ = fs::remove_file(profile.join(GONE));
        return false;
    }
    if state != "done" {
        clear_first(&profile);
    }
    true
}

/// Makes a space on disk, all at once.
pub fn create(store: &Store, id: SpaceId, look: Look) -> io::Result<Space> {
    if let Some(profile) = store.directory() {
        let all = profile.join(DIRECTORY);
        make_directory(&all)?;
        let draft = all.join(format!("{id}{UNREADY}"));
        make_directory(&draft)?;
        replace(&draft.join(FILE), &look.to_text())?;
        fs::rename(&draft, all.join(id.to_string()))?;
    }
    Ok(Space::new(id, look))
}

/// Notes that a space is deleted, whatever happens from now on.
pub fn condemn(store: &Store, id: SpaceId) -> io::Result<()> {
    match store.directory() {
        Some(profile) => replace(&directory(profile, id).join(GONE), "soon"),
        None => Ok(()),
    }
}

/// Removes the files of a space that nobody uses anymore, after everything that
/// was written before.
pub fn bury(store: &Store, id: SpaceId) {
    let Some(profile) = store.directory().map(Path::to_owned) else { return };
    store.run(move || if id == FIRST { clear_first(&profile) } else { remove(&directory(&profile, id)) });
}

/// Removes a directory. Pages that are late cannot write into it, as it has
/// another name before that. What is left is removed the next time.
fn remove(directory: &Path) {
    let mut aside = directory.to_owned();
    if !directory.extension().is_some_and(|end| UNREADY.ends_with(&*end.to_string_lossy())) {
        aside.set_extension(&UNREADY[1..]);
        if fs::rename(directory, &aside).is_err() {
            directory.clone_into(&mut aside);
        }
    }
    if let Err(error) = fs::remove_dir_all(&aside) {
        eprintln!("could not remove {}: {error}", aside.display());
    }
}

/// Removes what belongs to the first space, and leaves what is for all.
fn clear_first(profile: &Path) {
    let own = [history::FILE, bookmarks::FILE, downloads::FILE, session::FILE, FILE];
    let mut is_done = true;
    for name in own.into_iter().chain(spook_engine::PROFILE_FILES) {
        let path = profile.join(name);
        // Also what is only there after a crash.
        let more = [format!("{name}.unreadable"), format!("~{name}")].map(|name| profile.join(name));
        for path in [path.with_extension("new"), path].into_iter().chain(more) {
            let result = if path.is_dir() { fs::remove_dir_all(&path) } else { fs::remove_file(&path) };
            if let Err(error) = result.or_else(|error| match error.kind() {
                io::ErrorKind::NotFound => Ok(()),
                _ => Err(error),
            }) {
                eprintln!("could not remove {}: {error}", path.display());
                is_done = false;
            }
        }
    }
    if is_done && let Err(error) = replace(&profile.join(GONE), "done") {
        eprintln!("could not note that a space is gone: {error}");
    }
}

/// Only the user can read it.
fn make_directory(path: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    match builder.create(path) {
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        result => result,
    }
}

/// Which space new windows and links from elsewhere are for, between launches.
pub fn current(store: &Store) -> Option<SpaceId> {
    let text = store.read(CURRENT)?;
    serde_json::from_str::<Value>(&text).ok()?.get("current")?.as_u64()
}

pub fn write_current(store: &Store, id: SpaceId) {
    store.write(CURRENT, json!({ "current": id }).to_string());
}

const CURRENT: &str = "spaces.json";
