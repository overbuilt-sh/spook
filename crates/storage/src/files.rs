//! The files of <https://fs.spec.whatwg.org/#sandboxed-filesystem>, without
//! scripts.
//!
//! What is in files is in files, but with numbers for names. The names and
//! directories that a site makes up are in an index.

use crate::content::{Content, forget, remove_file};
use crate::keeper::{Keeper, Kept, Origin, Place};
use redb::{Database, Durability, Error, ReadableDatabase, ReadableTable, TableDefinition};
use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasher, RandomState};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};
use std::time::SystemTime;

/// The number of an entry and whether it is a directory, by the number of its
/// directory and its name.
const ENTRIES: TableDefinition<(u64, &str), (u64, bool)> = TableDefinition::new("entries");
/// The number of what is in a file, by the number of its entry.
const CONTENTS: TableDefinition<u64, u64> = TableDefinition::new("contents");
/// The next number for anything.
const NEXT: TableDefinition<(), u64> = TableDefinition::new("next");

/// Something random, which makes the identifiers of entries unique.
const SEED: TableDefinition<(), u128> = TableDefinition::new("seed");

/// The directory that everything is in.
const ROOT: u64 = 0;
/// The name of the file with the index.
const INDEX: &str = "index";
/// What an entry counts for besides its name and what is in it. Otherwise there
/// could be any number of empty files.
const ENTRY: u64 = 256;

/// The names from the root to something. It does not have to be there.
pub type Path = Vec<String>;

/// Why something did not work.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// There is no such file or directory.
    Missing,
    /// It is a directory and not a file, or the other way around.
    Mismatch,
    /// It is a directory that has something.
    NotEmpty,
    /// Someone has it open.
    Locked,
    /// It would be too much.
    Quota,
    /// A directory cannot be inside of itself.
    Inside,
}

/// How a file is open. Two that are not the same exclude each other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lock {
    /// Writes to a copy of its own.
    Siloed,
    /// The same, but there is only one.
    Exclusive,
    ReadOnly,
    /// Only one, which reads and writes the file itself.
    ReadWrite,
    /// The same, but there may be many.
    Unsafe,
}

impl Lock {
    fn is_shared(self) -> bool {
        matches!(self, Self::Siloed | Self::ReadOnly | Self::Unsafe)
    }

    fn has_copy(self) -> bool {
        matches!(self, Self::Siloed | Self::Exclusive)
    }
}

/// The files of everyone, by storage key.
pub type Files = Keeper<Tree>;

/// The files of a storage key.
pub struct Tree {
    place: Place,
    index: Option<Arc<Database>>,
    is_dirty: bool,
    /// Numbers are never used again, not even after everything was cleared.
    next: u64,
    /// How often the file of an entry is open, and how.
    locks: HashMap<u64, (Lock, usize)>,
    /// What is in files that are open, by its number, or in all if there is only
    /// memory.
    contents: HashMap<u64, Weak<Content>>,
    memory: HashMap<u64, Arc<Content>>,
    /// Copies that are not done yet.
    copies: HashMap<u64, Weak<Content>>,
    /// What nobody can find any more. The files are only removed once the index
    /// is saved: after a crash, an old index would still name them.
    gone: Vec<u64>,
    /// See `SEED`. None until it is known.
    seed: Option<u128>,
    /// Whether it is known how much there is.
    is_measured: bool,
}

/// A file that is open. It is closed when this is dropped, and a copy that is
/// not [kept](Tree::keep) is thrown away then.
pub struct Open {
    origin: Arc<Origin<Tree>>,
    pub content: Arc<Content>,
    entry: u64,
    number: u64,
    lock: Lock,
}

impl Drop for Open {
    fn drop(&mut self) {
        let (entry, number, content) = (self.entry, self.number, self.content.clone());
        self.origin.run(move |tree| {
            if tree.copies.remove(&number).is_some() {
                content.discard();
                tree.gone.push(number);
            }
            if let Some((_, count)) = tree.locks.get_mut(&entry) {
                *count -= 1;
                if *count == 0 {
                    tree.locks.remove(&entry);
                }
            }
        });
    }
}

impl Open {
    /// Closes the file, and waits until others can have it.
    pub fn close(self) {
        let origin = self.origin.clone();
        drop(self);
        let (sender, done) = std::sync::mpsc::channel();
        origin.run(move |_| _ = sender.send(()));
        _ = done.recv();
    }

    /// Makes sure that the file and its name would survive a crash.
    pub fn save(&self) -> std::io::Result<()> {
        self.content.save()?;
        let (sender, done) = std::sync::mpsc::channel();
        self.origin.run(move |tree| {
            tree.save();
            _ = sender.send(());
        });
        _ = done.recv();
        Ok(())
    }
}

/// What a path leads to.
#[derive(Clone, Copy, Debug)]
struct Found {
    parent: u64,
    id: u64,
    is_directory: bool,
}

fn charge(name: &str) -> u64 {
    ENTRY + name.len() as u64
}

fn io_error(error: std::io::Error) -> Error {
    Error::Io(error)
}

/// Passes a fault on to who asked, and an error up.
macro_rules! check {
    ($result:expr) => {
        match $result {
            Ok(value) => value,
            Err(fault) => return Ok(Err(fault)),
        }
    };
}

type Outcome<T> = Result<Result<T, Fault>, Error>;

impl Tree {
    fn open_index(&mut self) -> Result<Arc<Database>, Error> {
        if let Some(index) = &self.index {
            return Ok(index.clone());
        }
        if let Some(path) = &self.place.path {
            std::fs::create_dir_all(path).map_err(io_error)?;
        }
        let path = self.place.path.as_ref().map(|path| path.join(INDEX));
        let index = Arc::new(spook_databases::open_file(path.as_deref())?);
        let writes = index.begin_write()?;
        let mut known = HashSet::new();
        let mut size = 0;
        {
            let next = writes.open_table(NEXT)?;
            self.next = self.next.max(next.get(())?.map_or(0, |next| next.value()));
            let mut seeds = writes.open_table(SEED)?;
            let seed = seeds.get(())?.map(|seed| seed.value()).or(self.seed).unwrap_or_else(|| {
                let half = |part: u8| u128::from(RandomState::new().hash_one(part));
                half(0) << 64 | half(1)
            });
            seeds.insert((), seed)?;
            self.seed = Some(seed);
            for entry in writes.open_table(ENTRIES)?.iter()? {
                size += charge(entry?.0.value().1);
            }
            for content in writes.open_table(CONTENTS)?.iter()? {
                known.insert(content?.1.value().to_string());
            }
        }
        writes.commit()?;
        if !std::mem::replace(&mut self.is_measured, true) {
            if let Some(path) = &self.place.path {
                for file in std::fs::read_dir(path).map_err(io_error)?.flatten() {
                    let name = file.file_name();
                    let number = name.to_str().filter(|name| name.bytes().all(|b| b.is_ascii_digit()));
                    let Some(number) = number else { continue };
                    if known.contains(number) {
                        size += file.metadata().map_or(0, |data| data.len());
                    } else {
                        // It was not done, or not removed yet, when the browser ended.
                        remove_file(&file.path());
                    }
                }
            }
            self.place.charged.store(size, Ordering::Release);
        }
        self.index = Some(index.clone());
        Ok(index)
    }

    fn number(&mut self) -> u64 {
        self.next += 1;
        self.next - 1
    }

    /// Changes the index.
    fn write<T>(
        &mut self,
        change: impl FnOnce(&redb::WriteTransaction) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let index = self.open_index()?;
        let mut writes = index.begin_write()?;
        writes.set_durability(Durability::None)?;
        let result = change(&writes)?;
        writes.open_table(NEXT)?.insert((), self.next)?;
        writes.commit()?;
        self.is_dirty = true;
        Ok(result)
    }

    fn child(&mut self, parent: u64, name: &str) -> Result<Option<Found>, Error> {
        let entries = self.open_index()?.begin_read()?.open_table(ENTRIES)?;
        let found = entries.get((parent, name))?.map(|entry| entry.value());
        Ok(found.map(|(id, is_directory)| Found { parent, id, is_directory }))
    }

    fn find(&mut self, path: &[String]) -> Outcome<Found> {
        let mut found = Found { parent: ROOT, id: ROOT, is_directory: true };
        // Nothing is there, and it is not worth a file.
        if self.index.is_none() && self.place.is_missing() && !path.is_empty() {
            return Ok(Err(Fault::Missing));
        }
        for name in path {
            found = match self.child(found.id, name)? {
                Some(child) if found.is_directory => child,
                _ => return Ok(Err(Fault::Missing)),
            };
        }
        Ok(Ok(found))
    }

    /// The number of what a path leads to, if it is of this kind.
    fn locate(&mut self, path: &[String], is_directory: bool) -> Outcome<Found> {
        let found = check!(self.find(path)?);
        // To a handle of the other kind this is as good as nothing.
        Ok(if found.is_directory == is_directory { Ok(found) } else { Err(Fault::Missing) })
    }

    /// Makes sure that there is a file or directory with this name.
    /// <https://fs.spec.whatwg.org/#api-filesystemdirectoryhandle-getfilehandle>
    pub fn enter(
        &mut self,
        path: &[String],
        name: &str,
        is_directory: bool,
        creates: bool,
        most: u64,
    ) -> Outcome<()> {
        let parent = check!(self.locate(path, true)?).id;
        let is_there = self.index.is_some() || !self.place.is_missing();
        if let Some(found) = if is_there { self.child(parent, name)? } else { None } {
            return Ok(if found.is_directory == is_directory { Ok(()) } else { Err(Fault::Mismatch) });
        }
        if !creates {
            return Ok(Err(Fault::Missing));
        }
        self.open_index()?;
        if self.place.charged.load(Ordering::Acquire) + charge(name) > most {
            return Ok(Err(Fault::Quota));
        }
        let id = self.number();
        let number = if is_directory {
            None
        } else {
            let number = self.number();
            // The file has a time from now on.
            let content = Arc::new(self.open_content(number)?);
            self.remember(number, &content);
            Some(number)
        };
        self.write(|writes| {
            writes.open_table(ENTRIES)?.insert((parent, name), (id, is_directory))?;
            if let Some(number) = number {
                writes.open_table(CONTENTS)?.insert(id, number)?;
            }
            Ok(())
        })?;
        self.place.charged.fetch_add(charge(name), Ordering::AcqRel);
        Ok(Ok(()))
    }

    /// An identifier that stays the same for as long as the entry is there.
    pub fn unique_id(&mut self, path: &[String], is_directory: bool) -> Outcome<u128> {
        self.open_index()?;
        let entry = check!(self.locate(path, is_directory)?).id;
        Ok(Ok(self.seed.unwrap_or_default() ^ u128::from(entry)))
    }

    /// The first entry of a directory whose name comes after this one, and
    /// whether it is a directory.
    pub fn next(&mut self, path: &[String], after: Option<&str>) -> Outcome<Option<(String, bool)>> {
        let directory = check!(self.locate(path, true)?).id;
        if self.index.is_none() && self.place.is_missing() {
            return Ok(Ok(None));
        }
        let entries = self.open_index()?.begin_read()?.open_table(ENTRIES)?;
        for entry in entries.range((directory, after.unwrap_or_default())..(directory + 1, ""))? {
            let (key, value) = entry?;
            let name = key.value().1;
            if Some(name) != after {
                return Ok(Ok(Some((name.to_owned(), value.value().1))));
            }
        }
        Ok(Ok(None))
    }

    fn open_content(&self, number: u64) -> Result<Content, Error> {
        let path = self.place.path.as_ref().map(|path| path.join(number.to_string()));
        Content::open(path.as_deref(), self.place.charged.clone()).map_err(io_error)
    }

    fn remember(&mut self, number: u64, content: &Arc<Content>) {
        if self.place.path.is_none() {
            self.memory.insert(number, content.clone());
        } else {
            self.contents.retain(|_, content| content.strong_count() > 0);
            self.contents.insert(number, Arc::downgrade(content));
        }
    }

    /// What is in a file, which all who have it open share.
    fn content(&mut self, entry: u64) -> Outcome<(u64, Arc<Content>)> {
        let contents = self.open_index()?.begin_read()?.open_table(CONTENTS)?;
        let Some(number) = contents.get(entry)?.map(|number| number.value()) else {
            return Ok(Err(Fault::Missing));
        };
        let known = self.memory.get(&number).cloned();
        let known = known.or_else(|| self.contents.get(&number).and_then(Weak::upgrade));
        let content = match known {
            Some(content) => content,
            None => {
                let content = Arc::new(self.open_content(number)?);
                self.remember(number, &content);
                content
            }
        };
        Ok(Ok((number, content)))
    }

    /// Forgets what was in a file.
    fn discard(&mut self, number: u64) {
        let known = self.contents.remove(&number).and_then(|content| content.upgrade());
        if let Some(content) = self.memory.remove(&number).or(known) {
            content.discard();
        } else if let Some(path) = &self.place.path {
            let file = path.join(number.to_string());
            forget(&self.place.charged, file.metadata().map_or(0, |data| data.len()));
        }
        self.gone.push(number);
    }

    /// The bytes of a file, and when they were written.
    pub fn read(&mut self, path: &[String]) -> Outcome<(Vec<u8>, SystemTime)> {
        let entry = check!(self.locate(path, false)?).id;
        let (_, content) = check!(self.content(entry)?);
        Ok(Ok((content.read_all().map_err(io_error)?, content.modified())))
    }

    /// Opens a file, unless others who have it open exclude this. Those that
    /// write to a copy start with what is in the file if it `keeps` that.
    pub fn open_for(
        &mut self,
        origin: &Arc<Origin<Self>>,
        path: &[String],
        lock: Lock,
        keeps: bool,
        most: u64,
    ) -> Outcome<Open> {
        let entry = check!(self.locate(path, false)?).id;
        if self.locks.get(&entry).is_some_and(|(other, _)| *other != lock || !lock.is_shared()) {
            return Ok(Err(Fault::Locked));
        }
        let (mut number, mut content) = check!(self.content(entry)?);
        if lock.has_copy() {
            let old = content;
            number = self.number();
            content = Arc::new(self.open_content(number)?);
            if keeps && let Err(problem) = copy(&old, &content, most) {
                content.discard();
                self.gone.push(number);
                return match problem {
                    crate::Unwritten::Quota => Ok(Err(Fault::Quota)),
                    crate::Unwritten::Failed(error) => Err(io_error(error)),
                };
            }
            self.copies.insert(number, Arc::downgrade(&content));
        }
        self.locks.entry(entry).or_insert((lock, 0)).1 += 1;
        Ok(Ok(Open { origin: origin.clone(), content, entry, number, lock }))
    }

    /// Puts a copy in the place of the file.
    pub fn keep(&mut self, open: &Open) -> Outcome<()> {
        debug_assert!(open.lock.has_copy());
        if !self.copies.contains_key(&open.number) {
            // Everything was cleared.
            return Ok(Err(Fault::Missing));
        }
        // The index must never name a file that is not whole after a crash.
        open.content.save().map_err(io_error)?;
        let old = self.write(|writes| {
            let mut contents = writes.open_table(CONTENTS)?;
            let old = contents.insert(open.entry, open.number)?.map(|old| old.value());
            Ok(old)
        })?;
        self.copies.remove(&open.number);
        self.remember(open.number, &open.content);
        if let Some(old) = old {
            self.discard(old);
        }
        Ok(Ok(()))
    }

    /// All entries inside of a directory, with their directories and names.
    fn below(&mut self, directory: u64) -> Result<Vec<(u64, String, u64, bool)>, Error> {
        let entries = self.open_index()?.begin_read()?.open_table(ENTRIES)?;
        let (mut found, mut todo) = (Vec::new(), vec![directory]);
        while let Some(directory) = todo.pop() {
            for entry in entries.range((directory, "")..(directory + 1, ""))? {
                let (key, value) = entry?;
                let (id, is_directory) = value.value();
                found.push((directory, key.value().1.to_owned(), id, is_directory));
                if is_directory {
                    todo.push(id);
                }
            }
        }
        Ok(found)
    }

    /// Removes a file or directory. Of the root only what is in it is removed.
    /// `kind` is whether it has to be a directory, if that matters.
    pub fn remove_entry(&mut self, path: &[String], kind: Option<bool>, is_deep: bool) -> Outcome<()> {
        let found = check!(self.find(path)?);
        if kind.is_some_and(|is_directory| is_directory != found.is_directory) {
            return Ok(Err(Fault::Missing));
        }
        if self.index.is_none() && self.place.is_missing() {
            return Ok(Ok(()));
        }
        let mut all = if found.is_directory { self.below(found.id)? } else { Vec::new() };
        if let Some(name) = path.last() {
            all.push((found.parent, name.clone(), found.id, found.is_directory));
        }
        if all.iter().any(|(_, _, id, _)| self.locks.contains_key(id)) {
            return Ok(Err(Fault::Locked));
        }
        if !path.is_empty() && all.len() > 1 && !is_deep {
            return Ok(Err(Fault::NotEmpty));
        }
        let gone = self.write(|writes| {
            let (mut entries, mut contents) = (writes.open_table(ENTRIES)?, writes.open_table(CONTENTS)?);
            let mut gone = Vec::new();
            for (parent, name, id, _) in &all {
                entries.remove((*parent, name.as_str()))?;
                gone.extend(contents.remove(id)?.map(|number| number.value()));
            }
            Ok(gone)
        })?;
        for number in gone {
            self.discard(number);
        }
        forget(&self.place.charged, all.iter().map(|(_, name, ..)| charge(name)).sum());
        Ok(Ok(()))
    }

    /// Gives something another name or directory. A file that is there already
    /// is replaced.
    pub fn move_entry(
        &mut self,
        path: &[String],
        is_directory: bool,
        to: &[String],
        name: &str,
    ) -> Outcome<()> {
        let own = check!(self.locate(path, is_directory)?);
        let target = check!(self.locate(to, true)?).id;
        let Some(old_name) = path.last() else { return Ok(Err(Fault::Inside)) };
        let mut all = if is_directory { self.below(own.id)? } else { Vec::new() };
        if target == own.id || all.iter().any(|(_, _, id, _)| *id == target) {
            return Ok(Err(Fault::Inside));
        }
        all.push((own.parent, old_name.clone(), own.id, is_directory));
        let replaced = self.child(target, name)?.filter(|other| other.id != own.id);
        let mut ids = all.iter().map(|(_, _, id, _)| *id).chain(replaced.map(|other| other.id));
        if ids.any(|id| self.locks.contains_key(&id)) {
            return Ok(Err(Fault::Locked));
        }
        if replaced.is_some_and(|other| other.is_directory || is_directory) {
            return Ok(Err(Fault::Mismatch));
        }
        let gone = self.write(|writes| {
            let mut entries = writes.open_table(ENTRIES)?;
            entries.remove((own.parent, old_name.as_str()))?;
            entries.insert((target, name), (own.id, is_directory))?;
            let mut contents = writes.open_table(CONTENTS)?;
            let gone = replaced.map(|other| contents.remove(other.id)).transpose()?;
            let gone = gone.flatten().map(|number| number.value());
            Ok(gone)
        })?;
        if let Some(number) = gone {
            self.discard(number);
        }
        self.place.charged.fetch_add(charge(name), Ordering::AcqRel);
        let less = charge(old_name) + if replaced.is_some() { charge(name) } else { 0 };
        forget(&self.place.charged, less);
        Ok(Ok(()))
    }
}

/// Copies everything, a part at a time.
fn copy(from: &Content, to: &Content, most: u64) -> Result<(), crate::Unwritten> {
    let (mut part, mut at) = (vec![0; 1 << 20], 0);
    loop {
        let count = from.read(&mut part, at)?;
        if count == 0 {
            return Ok(());
        }
        to.write(&part[..count], at, most)?;
        at += count as u64;
    }
}

impl Kept for Tree {
    fn new(place: Place) -> Self {
        Self {
            place,
            index: None,
            is_dirty: false,
            next: ROOT + 1,
            locks: HashMap::new(),
            contents: HashMap::new(),
            memory: HashMap::new(),
            copies: HashMap::new(),
            gone: Vec::new(),
            seed: None,
            is_measured: false,
        }
    }

    fn open(&mut self) -> Result<(), Error> {
        self.open_index().map(|_| ())
    }

    fn save(&mut self) {
        if let Some(index) = self.index.as_ref().filter(|_| self.is_dirty) {
            if let Err(error) = index.begin_write().map_err(Error::from).and_then(|w| Ok(w.commit()?)) {
                eprintln!("could not save files: {error}");
                return;
            }
            self.is_dirty = false;
        }
        let gone = std::mem::take(&mut self.gone);
        if let Some(path) = &self.place.path {
            gone.iter().for_each(|number| remove_file(&path.join(number.to_string())));
        }
    }

    fn close(&mut self) {
        self.save();
        let Some(path) = self.place.path.clone() else { return };
        let Some(index) = self.index.take() else { return };
        let is_empty = |index: &Database| {
            let entries = index.begin_read()?.open_table(ENTRIES)?;
            Ok::<_, Error>(entries.first()?.is_none())
        };
        let is_empty = self.copies.is_empty() && is_empty(&index).unwrap_or(false);
        drop(index);
        if is_empty {
            remove_directory(&path);
        }
    }

    fn remove(&mut self) {
        self.index = None;
        self.is_dirty = false;
        self.seed = None;
        // Whoever has these goes on with files that nobody finds.
        let open = self.contents.drain().chain(self.copies.drain());
        open.filter_map(|(_, content)| content.upgrade()).for_each(|content| content.discard());
        self.memory.drain().for_each(|(_, content)| content.discard());
        self.gone.clear();
        self.place.charged.store(0, Ordering::Release);
        if let Some(path) = &self.place.path {
            remove_directory(path);
        }
    }
}

fn remove_directory(path: &std::path::Path) {
    if let Err(error) = std::fs::remove_dir_all(path)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        eprintln!("could not remove {}: {error}", path.display());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    const MOST: u64 = 1 << 30;

    /// Does something with the files and waits for it.
    fn with<T: Send + 'static>(
        origin: &Arc<Origin<Tree>>,
        work: impl FnOnce(&mut Tree) -> Outcome<T> + Send + 'static,
    ) -> Result<T, Fault> {
        let (sender, result) = channel();
        origin.run(move |tree| _ = sender.send(work(tree).unwrap()));
        result.recv().unwrap()
    }

    fn path(path: &str) -> Path {
        path.split('/').filter(|name| !name.is_empty()).map(str::to_owned).collect()
    }

    fn make(origin: &Arc<Origin<Tree>>, whole: &str, is_directory: bool) -> Result<(), Fault> {
        let mut whole = path(whole);
        let name = whole.pop().unwrap();
        with(origin, move |tree| tree.enter(&whole, &name, is_directory, true, MOST))
    }

    fn open(origin: &Arc<Origin<Tree>>, whole: &str, lock: Lock) -> Result<Open, Fault> {
        let (whole, own) = (path(whole), origin.clone());
        with(origin, move |tree| tree.open_for(&own, &whole, lock, true, MOST))
    }

    fn write(origin: &Arc<Origin<Tree>>, whole: &str, bytes: &'static str) -> Result<(), Fault> {
        let file = open(origin, whole, Lock::Siloed)?;
        file.content.truncate(0, MOST).unwrap();
        file.content.write(bytes.as_bytes(), 0, MOST).unwrap();
        with(origin, move |tree| tree.keep(&file))
    }

    fn read(origin: &Arc<Origin<Tree>>, whole: &str) -> Result<String, Fault> {
        let whole = path(whole);
        with(origin, move |tree| tree.read(&whole)).map(|(bytes, _)| String::from_utf8(bytes).unwrap())
    }

    fn list(origin: &Arc<Origin<Tree>>, whole: &str) -> Vec<String> {
        let (whole, mut names) = (path(whole), Vec::<String>::new());
        loop {
            let (whole, last) = (whole.clone(), names.last().cloned());
            match with(origin, move |tree| tree.next(&whole, last.as_deref())).unwrap() {
                Some((name, _)) => names.push(name),
                None => return names,
            }
        }
    }

    fn remove(origin: &Arc<Origin<Tree>>, whole: &str, is_deep: bool) -> Result<(), Fault> {
        let whole = path(whole);
        with(origin, move |tree| tree.remove_entry(&whole, None, is_deep))
    }

    fn rename(origin: &Arc<Origin<Tree>>, from: &str, is_directory: bool, to: &str) -> Result<(), Fault> {
        let (from, mut to) = (path(from), path(to));
        let name = to.pop().unwrap();
        with(origin, move |tree| tree.move_entry(&from, is_directory, &to, &name))
    }

    fn check(files: &Files, key: &str) {
        let origin = &files.origin(key);
        assert_eq!(read(origin, "a"), Err(Fault::Missing));
        assert_eq!((list(origin, "").len(), remove(origin, "", false)), (0, Ok(())));
        make(origin, "dir", true).unwrap();
        make(origin, "dir/a", false).unwrap();
        make(origin, "dir/B", false).unwrap();
        assert_eq!(
            (make(origin, "dir/a", true), make(origin, "x/a", false)),
            (Err(Fault::Mismatch), Err(Fault::Missing))
        );
        write(origin, "dir/a", "one").unwrap();
        // A copy does not change the file until it is done, or not at all.
        let copy = open(origin, "dir/a", Lock::Siloed).unwrap();
        copy.content.write(b"two and", 1, MOST).unwrap();
        assert_eq!(
            (read(origin, "dir/a").unwrap(), copy.content.read_all().unwrap()),
            ("one".into(), b"otwo and".to_vec())
        );
        for lock in [Lock::Exclusive, Lock::ReadOnly, Lock::ReadWrite, Lock::Unsafe] {
            assert_eq!(open(origin, "dir/a", lock).err(), Some(Fault::Locked));
        }
        assert_eq!(
            (remove(origin, "dir", true), rename(origin, "dir/a", false, "b")),
            (Err(Fault::Locked), Err(Fault::Locked))
        );
        drop(copy);
        assert_eq!(read(origin, "dir/a").unwrap(), "one");
        // This one writes the file itself.
        let file = open(origin, "dir/a", Lock::ReadWrite).unwrap();
        file.content.write(b"!", 5, MOST).unwrap();
        file.save().unwrap();
        assert!(matches!(file.content.write(b"!", MOST, MOST), Err(crate::Unwritten::Quota)));
        drop(file);
        assert_eq!(read(origin, "dir/a").unwrap(), "one\0\0!");
        write(origin, "dir/B", "B").unwrap();
        assert_eq!(rename(origin, "dir/a", false, "dir/B"), Ok(()));
        assert_eq!(
            (list(origin, "dir"), read(origin, "dir/B").unwrap()),
            (vec!["B".into()], "one\0\0!".into())
        );
        make(origin, "dir/deep", true).unwrap();
        assert_eq!(rename(origin, "dir", true, "dir/deep/dir"), Err(Fault::Inside));
        assert_eq!(rename(origin, "dir", true, "new"), Ok(()));
        assert_eq!((read(origin, "dir/B"), read(origin, "new/B").is_ok()), (Err(Fault::Missing), true));
        assert_eq!(remove(origin, "new", false), Err(Fault::NotEmpty));
        // Everything that there is counts, and nothing else.
        assert_eq!(
            origin.charged(),
            3 * ENTRY + "new".len() as u64 + "B".len() as u64 + "deep".len() as u64 + 6
        );
    }

    #[test]
    fn files_work_and_survive() {
        check(&Files::default(), "a");
        let directory = std::env::temp_dir().join(format!("spook-files-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let files = Files::new(Some(directory.clone()));
        check(&files, "a");
        let size = files.origin("a").charged();
        files.finish();
        drop(files);
        let inside = || std::fs::read_dir(directory.join("a")).unwrap().count();
        // The index, and the one file that is left.
        assert_eq!(inside(), 2);
        std::fs::write(directory.join("a/999"), "left from a crash").unwrap();

        let files = Files::new(Some(directory.clone()));
        let origin = files.origin("a");
        assert_eq!(
            (read(&origin, "new/B").unwrap(), origin.charged(), inside()),
            ("one\0\0!".into(), size, 2)
        );
        remove(&origin, "", false).unwrap();
        assert_eq!(origin.charged(), 0);
        files.finish();
        assert!(files.sizes().is_empty() && !directory.join("a").exists());

        // Clearing leaves nothing, also for those who have a file open.
        make(&origin, "a", false).unwrap();
        let [file, copy] = [(Lock::ReadWrite, "a"), (Lock::Siloed, "b")].map(|(lock, name)| {
            make(&origin, name, false).unwrap();
            open(&origin, name, lock).unwrap()
        });
        origin.clear();
        assert!(list(&origin, "").is_empty() && files.sizes().is_empty());
        [&file, &copy].iter().for_each(|file| file.content.write(b"abc", 0, MOST).unwrap());
        assert_eq!((origin.charged(), with(&origin, move |tree| tree.keep(&copy))), (0, Err(Fault::Missing)));
        files.finish();
        assert!(!directory.join("a").exists());
        std::fs::remove_dir_all(directory).unwrap();
    }

    /// An index from before a crash still leads to files that are there.
    #[test]
    fn files_are_replaced_safely() {
        let directory = std::env::temp_dir().join(format!("spook-files-crash-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let files = Files::new(Some(directory.clone()));
        let origin = files.origin("a");
        make(&origin, "a", false).unwrap();
        write(&origin, "a", "old").unwrap();
        files.finish();
        let index = std::fs::read(directory.join("a").join(INDEX)).unwrap();
        write(&origin, "a", "new").unwrap();
        // As if the machine stopped here, before the index was saved.
        let crashed = directory.join("crashed");
        std::fs::create_dir(&crashed).unwrap();
        for file in std::fs::read_dir(directory.join("a")).unwrap().flatten() {
            std::fs::copy(file.path(), crashed.join(file.file_name())).unwrap();
        }
        std::fs::write(crashed.join(INDEX), index).unwrap();
        assert_eq!(read(&files.origin("crashed"), "a").unwrap(), "old");
        assert_eq!(read(&origin, "a").unwrap(), "new");
        files.finish();
        std::fs::remove_dir_all(directory).unwrap();
    }
}
