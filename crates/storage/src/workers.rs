//! The service workers of a site, for when the browser starts again:
//! <https://w3c.github.io/ServiceWorker/#dfn-service-worker-registration>
//!
//! They are few and seldom change, so each storage key has one file that is
//! always written as a whole.

use crate::keeper::{Keeper, Kept, Place};
use crate::record::{Answer, List, Reader, Writer};
use redb::Error;
use std::fs::{self, File};
use std::io::Write;
use std::path::Path;

/// Changes whenever the format does.
const VERSION: &[u8] = b"spook workers 2\n";
/// The one before had no routes.
const OLD: &[u8] = b"spook workers 1\n";

/// More than this is only kept until the browser is closed.
const MOST: usize = 256 << 20;

/// A registration, with the workers that were installed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Registered {
    pub scope: String,
    /// Whatever else is known about it, by name. This only keeps it.
    pub others: List,
    pub workers: Vec<Installed>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Installed {
    pub url: String,
    pub is_module: bool,
    /// Whether it is in charge, and does not wait for that.
    pub is_active: bool,
    /// What it listens to.
    pub events: Vec<String>,
    /// Who answers which requests instead of it, by name. This only keeps it.
    pub routes: List,
    /// All of its scripts by address.
    pub resources: Vec<(String, Answer)>,
}

/// The service workers of everyone, by storage key.
pub type Workers = Keeper<Store>;

/// The file of a storage key.
pub struct Store {
    place: Place,
    /// What is not written yet.
    next: Option<Vec<Registered>>,
}

impl Store {
    /// What was there the last time.
    pub fn read(&mut self) -> Vec<Registered> {
        match (&self.next, &self.place.path) {
            (Some(next), _) => next.clone(),
            (None, Some(path)) => fs::read(path).ok().and_then(|bytes| read(&bytes)).unwrap_or_default(),
            (None, None) => Vec::new(),
        }
    }

    /// Replaces everything, soon.
    pub fn write(&mut self, all: Vec<Registered>) {
        // In memory, whoever has them keeps them.
        if self.place.path.is_some() {
            self.next = Some(all);
        }
    }

    fn flush(&mut self) {
        let (Some(next), Some(path)) = (self.next.take(), &self.place.path) else { return };
        let size: usize = next.iter().flat_map(|own| &own.workers).map(Installed::size).sum();
        let result = match next.is_empty() || size > MOST {
            true => remove(path),
            false => replace(path, &write(&next)),
        };
        if let Err(error) = result {
            eprintln!("could not store the service workers of a site: {error}");
        }
    }
}

impl Installed {
    fn size(&self) -> usize {
        self.resources.iter().map(|(_, answer)| answer.body.as_ref().map_or(0, |body| body.len())).sum()
    }
}

fn remove(path: &Path) -> std::io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Either all of it is there afterwards, or what was there before.
fn replace(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(directory) = path.parent() {
        fs::create_dir_all(directory)?;
    }
    // This is no name of a storage key.
    let mut next = path.as_os_str().to_owned();
    next.push("%next");
    let mut file = File::create(&next)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    fs::rename(next, path)
}

impl Kept for Store {
    fn new(place: Place) -> Self {
        Self { place, next: None }
    }

    fn open(&mut self) -> Result<(), Error> {
        Ok(())
    }

    fn save(&mut self) {
        self.flush();
    }

    fn close(&mut self) {
        self.flush();
    }

    fn remove(&mut self) {
        self.next = Some(Vec::new());
        self.flush();
    }
}

fn write(all: &[Registered]) -> Vec<u8> {
    let mut out = Writer(VERSION.to_vec());
    out.number(all.len());
    for own in all {
        out.text(&own.scope);
        out.list(&own.others);
        out.number(own.workers.len());
        for worker in &own.workers {
            out.text(&worker.url);
            out.0.extend([u8::from(worker.is_module), u8::from(worker.is_active)]);
            out.number(worker.events.len());
            worker.events.iter().for_each(|event| out.text(event));
            out.list(&worker.routes);
            out.number(worker.resources.len());
            for (address, answer) in &worker.resources {
                out.text(address);
                out.answer(answer);
                out.bytes(answer.body.as_deref().unwrap_or_default());
            }
        }
    }
    out.0
}

fn read(bytes: &[u8]) -> Option<Vec<Registered>> {
    let has_routes = bytes.starts_with(VERSION);
    let mut from = Reader(bytes.strip_prefix(VERSION).or_else(|| bytes.strip_prefix(OLD))?);
    let count = from.number()?;
    let all = (0..count).map(|_| {
        let (scope, others, count) = (from.text()?, from.list()?, from.number()?);
        let workers = (0..count).map(|_| {
            let url = from.text()?;
            let [is_module, is_active] = from.array()?;
            let count = from.number()?;
            let events = (0..count).map(|_| from.text()).collect::<Option<_>>()?;
            let routes = if has_routes { from.list()? } else { List::new() };
            let count = from.number()?;
            let resources = (0..count).map(|_| {
                let (address, mut answer) = (from.text()?, from.answer()?);
                let body = from.bytes()?;
                answer.body = answer.body.map(|_| body.into());
                Some((address, answer))
            });
            let resources = resources.collect::<Option<_>>()?;
            Some(Installed {
                url,
                is_module: is_module != 0,
                is_active: is_active != 0,
                events,
                routes,
                resources,
            })
        });
        let workers = workers.collect::<Option<_>>()?;
        Some(Registered { scope, others, workers })
    });
    let all = all.collect::<Option<_>>()?;
    from.0.is_empty().then_some(all)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn some() -> Vec<Registered> {
        let script = |body: Option<&[u8]>| Answer {
            url: "https://a.example/sw.js".to_owned(),
            status: 200,
            body: body.map(Into::into),
            ..Answer::default()
        };
        let worker = Installed {
            url: "https://a.example/sw.js".to_owned(),
            is_module: true,
            is_active: true,
            events: vec!["fetch".to_owned()],
            routes: vec![("source".to_owned(), "network".to_owned())],
            resources: vec![
                ("https://a.example/sw.js".to_owned(), script(Some(b"\xff1"))),
                ("https://a.example/b.js".to_owned(), script(None)),
            ],
        };
        let others = vec![("space".to_owned(), "0".to_owned())];
        let workers = vec![worker, Installed::default()];
        vec![Registered { scope: "https://a.example/é".to_owned(), others, workers }, Registered::default()]
    }

    #[test]
    fn workers_come_back() {
        let bytes = write(&some());
        assert_eq!(read(&bytes), Some(some()));
        // Damage is no reason to panic, and half a worker is none.
        for end in 0..bytes.len() {
            assert_eq!(read(&bytes[..end]), None);
        }
        for at in 0..bytes.len() {
            let mut bytes = bytes.clone();
            bytes[at] = 255;
            read(&bytes);
        }
    }

    #[test]
    fn workers_outlive_the_browser() {
        let directory = std::env::temp_dir().join(format!("spook-workers-{}", std::process::id()));
        let found = |all: &Workers| {
            let (sender, receiver) = std::sync::mpsc::channel();
            all.origin("https://a.example").run(move |store| _ = sender.send(store.read()));
            receiver.recv().unwrap()
        };
        let all = Workers::new(Some(directory.clone()));
        assert_eq!(found(&all), []);
        all.origin("https://a.example").run(|store| store.write(some()));
        assert_eq!(found(&all), some());
        all.finish();
        let all = Workers::new(Some(directory.clone()));
        assert_eq!(found(&all), some());
        assert!(all.sizes()["https://a.example"] > 0);
        all.origin("https://a.example").clear();
        assert_eq!(found(&all), []);
        all.finish();
        assert_eq!(fs::read_dir(&directory).unwrap().count(), 0);
        fs::remove_dir_all(directory).unwrap();
    }
}
