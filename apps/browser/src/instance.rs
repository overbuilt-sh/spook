//! One browser for a profile: when another one starts, it gives its addresses
//! to the first, and is done once they are open and saved there. The first one
//! waits for them on a port of this computer. Everything here could connect to
//! that, also pages, so whoever does has to know a secret from a file in the
//! profile.

use crate::store;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::Path;
use std::sync::mpsc::{Sender, channel};
use std::time::Duration;

const FILE: &str = "instance.json";
/// The first version only understood a list of addresses.
const VERSION: u64 = 2;
const LIMIT: u64 = 1 << 20;
const PATIENCE: Duration = Duration::from_secs(2);
/// How long the first browser may take to open and save addresses. The other
/// one waits a little longer for the answer.
const WORK: Duration = Duration::from_secs(6);
const THANKS: &[u8] = b"ok";
/// Others are asked again if their answer was lost, but not much later.
const REMEMBERED: usize = 32;

/// What another browser was started with.
#[derive(Clone, Debug)]
pub struct HandOver {
    /// Can be none at all. Nothing if they were here before, and only the
    /// answer to that was lost.
    pub addresses: Option<Vec<String>>,
    /// To be told once they are open and saved.
    pub taken: Sender<()>,
}

/// Tells `open` about the addresses that others were started with.
pub fn listen(profile: &Path, open: impl Fn(HandOver) + Send + 'static) -> io::Result<()> {
    let file = profile.join(FILE);
    // That of a browser before this one leads nowhere.
    let _ = std::fs::remove_file(&file);
    let mut start = prepare(&file);
    if let Err(error) = &start {
        eprintln!("links do not open in this browser yet: {error}");
    }
    std::thread::Builder::new().name("instance".into()).spawn(move || {
        let (listener, secret) = loop {
            match start {
                Ok(started) => break started,
                // All ports can be in use for a while.
                Err(_) => std::thread::sleep(PATIENCE),
            }
            start = prepare(&file);
        };
        let mut known = VecDeque::new();
        for stream in listener.incoming() {
            // There can be too many open files for a moment.
            if stream.and_then(|stream| receive(stream, &secret, &mut known, &open)).is_err() {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    })?;
    Ok(())
}

fn random() -> io::Result<String> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(io::Error::other)?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn prepare(file: &Path) -> io::Result<(TcpListener, String)> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let secret = random()?;
    let text = json!({ "port": listener.local_addr()?.port(), "secret": secret, "version": VERSION });
    store::replace(file, &text.to_string())?;
    Ok((listener, secret))
}

fn receive(
    mut stream: TcpStream,
    secret: &str,
    known: &mut VecDeque<String>,
    open: &impl Fn(HandOver),
) -> io::Result<()> {
    stream.set_read_timeout(Some(PATIENCE))?;
    stream.set_write_timeout(Some(PATIENCE))?;
    // Others do not get to send more than this.
    let mut start = vec![0; secret.len()];
    stream.read_exact(&mut start)?;
    if start != secret.as_bytes() {
        return Ok(());
    }
    let mut rest = Vec::new();
    (&stream).take(LIMIT).read_to_end(&mut rest)?;
    let Some((id, addresses)) = understand(&rest) else { return Ok(()) };
    let is_known = id.as_ref().is_some_and(|id| known.contains(id));
    let (taken, is_taken) = channel();
    open(HandOver { addresses: (!is_known).then_some(addresses), taken });
    if let Some(id) = id.filter(|_| !is_known) {
        known.truncate(REMEMBERED - 1);
        known.push_front(id);
    }
    // This also fails if the browser is about to end, and saved nothing.
    if is_taken.recv_timeout(WORK).is_ok() {
        stream.write_all(THANKS)?;
    }
    Ok(())
}

fn understand(text: &[u8]) -> Option<(Option<String>, Vec<String>)> {
    let value: Value = serde_json::from_slice(text).ok()?;
    let id = value["id"].as_str().map(str::to_owned);
    let addresses = value.get("addresses").unwrap_or(&value).as_array()?;
    Some((id, addresses.iter().filter_map(|address| address.as_str().map(str::to_owned)).collect()))
}

/// Addresses for the browser that has the profile.
pub struct Offer<'a> {
    profile: &'a Path,
    addresses: &'a [String],
    /// The same each time, so that nothing opens twice.
    id: String,
}

impl<'a> Offer<'a> {
    pub fn new(profile: &'a Path, addresses: &'a [String]) -> io::Result<Self> {
        Ok(Self { profile, addresses, id: random()? })
    }

    /// Returns whether the other browser took them. If not, it may be about to
    /// start or to end, or be too busy.
    pub fn make(&self) -> bool {
        self.send() == Some(true)
    }

    fn send(&self) -> Option<bool> {
        let text = std::fs::read_to_string(self.profile.join(FILE)).ok()?;
        let place: Value = serde_json::from_str(&text).ok()?;
        let port = u16::try_from(place["port"].as_u64()?).ok()?;
        let is_old = place["version"].as_u64().is_none();
        let message = if is_old {
            json!(self.addresses)
        } else {
            json!({ "id": self.id, "addresses": self.addresses })
        };
        let mut stream = TcpStream::connect_timeout(&(Ipv4Addr::LOCALHOST, port).into(), PATIENCE).ok()?;
        stream.set_read_timeout(Some(WORK + PATIENCE)).ok()?;
        stream.set_write_timeout(Some(PATIENCE)).ok()?;
        stream.write_all(place["secret"].as_str()?.as_bytes()).ok()?;
        stream.write_all(message.to_string().as_bytes()).ok()?;
        stream.shutdown(std::net::Shutdown::Write).ok()?;
        let mut answer = Vec::new();
        stream.take(THANKS.len() as u64).read_to_end(&mut answer).ok()?;
        Some(answer == THANKS)
    }
}

/// Files are named from the directory that a browser was started in, which the
/// first one does not know.
pub fn complete(address: String) -> String {
    let path = Path::new(&address);
    let whole = path.exists().then(|| std::path::absolute(path).ok()).flatten();
    whole.map_or(address, |path| path.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn profile(name: &str) -> PathBuf {
        let profile = std::env::temp_dir().join(format!("spook-instance-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&profile).unwrap();
        profile
    }

    #[test]
    fn addresses_go_to_the_first_browser() {
        let profile = profile("first");
        let addresses = ["https://example.org/ä".to_owned(), "two words.html".to_owned()];
        let offer = Offer::new(&profile, &addresses).unwrap();
        assert!(!offer.make());
        let (sender, opened) = channel();
        let open = move |new: HandOver| {
            sender.send(new.addresses).unwrap();
            new.taken.send(()).unwrap();
        };
        listen(&profile, open).unwrap();
        assert!(offer.make());
        assert_eq!(opened.recv().unwrap().as_deref(), Some(&addresses[..]));

        // Someone who does not know the secret.
        let path = profile.join(FILE);
        let text = std::fs::read_to_string(&path).unwrap();
        let mut place: Value = serde_json::from_str(&text).unwrap();
        place["secret"] = "0".repeat(64).into();
        std::fs::write(&path, place.to_string()).unwrap();
        assert!(!Offer::new(&profile, &addresses).unwrap().make());
        // One from before there were versions.
        let mut place: Value = serde_json::from_str(&text).unwrap();
        place.as_object_mut().unwrap().remove("version");
        std::fs::write(&path, place.to_string()).unwrap();
        assert!(Offer::new(&profile, &[]).unwrap().make());
        assert_eq!(opened.recv().unwrap(), Some(Vec::new()));
        std::fs::remove_dir_all(profile).unwrap();
    }

    #[test]
    fn only_what_is_safe_counts_and_nothing_opens_twice() {
        let profile = profile("safe");
        let addresses = ["https://example.org/".to_owned()];
        let (sender, opened) = channel();
        // This ends before it saves anything the first time.
        let open = move |new: HandOver| {
            if new.addresses.is_none() {
                new.taken.send(()).unwrap();
            }
            sender.send(new.addresses).unwrap();
        };
        listen(&profile, open).unwrap();
        let offer = Offer::new(&profile, &addresses).unwrap();
        assert!(!offer.make());
        assert_eq!(opened.recv().unwrap().as_deref(), Some(&addresses[..]));
        assert!(offer.make());
        assert_eq!(opened.recv().unwrap(), None);
        // Another start with the same address is meant.
        assert!(!Offer::new(&profile, &addresses).unwrap().make());
        assert_eq!(opened.recv().unwrap().as_deref(), Some(&addresses[..]));
        std::fs::remove_dir_all(profile).unwrap();
    }
}
