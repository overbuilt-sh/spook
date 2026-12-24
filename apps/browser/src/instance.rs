//! One browser for a profile: when another one starts, it gives its addresses
//! to the first, and is done. The first one waits for them on a port of this
//! computer. Everything here could connect to that, also pages, so whoever does
//! has to know a secret from a file in the profile.

use crate::store;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::Path;
use std::time::Duration;

const FILE: &str = "instance.json";
const LIMIT: u64 = 1 << 20;
const PATIENCE: Duration = Duration::from_secs(2);
const THANKS: &[u8] = b"ok";

/// Tells `open` about the addresses that others were started with, which can be
/// none at all.
pub fn listen(profile: &Path, open: impl Fn(Vec<String>) + Send + 'static) -> io::Result<()> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let mut secret = [0; 32];
    getrandom::fill(&mut secret).map_err(io::Error::other)?;
    let secret: String = secret.iter().map(|byte| format!("{byte:02x}")).collect();
    let text = serde_json::json!({ "port": listener.local_addr()?.port(), "secret": secret });
    store::replace(&profile.join(FILE), &text.to_string())?;
    std::thread::Builder::new().name("instance".into()).spawn(move || {
        for stream in listener.incoming() {
            match stream.and_then(|stream| receive(stream, &secret)) {
                Ok(Some(addresses)) => open(addresses),
                Ok(None) => {}
                // There can be too many open files for a moment.
                Err(_) => std::thread::sleep(Duration::from_millis(50)),
            }
        }
    })?;
    Ok(())
}

fn receive(mut stream: TcpStream, secret: &str) -> io::Result<Option<Vec<String>>> {
    stream.set_read_timeout(Some(PATIENCE))?;
    // Others do not get to send more than this.
    let mut start = vec![0; secret.len()];
    stream.read_exact(&mut start)?;
    if start != secret.as_bytes() {
        return Ok(None);
    }
    let mut rest = Vec::new();
    (&stream).take(LIMIT).read_to_end(&mut rest)?;
    let addresses = serde_json::from_slice(&rest).ok();
    if addresses.is_some() {
        stream.write_all(THANKS)?;
    }
    Ok(addresses)
}

/// Gives addresses to the browser that has the profile. Returns whether it took
/// them.
pub fn hand_over(profile: &Path, addresses: &[String]) -> bool {
    let send = || -> Option<bool> {
        let text = std::fs::read_to_string(profile.join(FILE)).ok()?;
        let place: serde_json::Value = serde_json::from_str(&text).ok()?;
        let port = u16::try_from(place["port"].as_u64()?).ok()?;
        let mut stream = TcpStream::connect_timeout(&(Ipv4Addr::LOCALHOST, port).into(), PATIENCE).ok()?;
        stream.set_read_timeout(Some(PATIENCE)).ok()?;
        stream.write_all(place["secret"].as_str()?.as_bytes()).ok()?;
        stream.write_all(serde_json::to_string(addresses).ok()?.as_bytes()).ok()?;
        stream.shutdown(std::net::Shutdown::Write).ok()?;
        let mut answer = Vec::new();
        stream.take(THANKS.len() as u64).read_to_end(&mut answer).ok()?;
        Some(answer == THANKS)
    };
    send() == Some(true)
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
    use std::sync::mpsc::channel;

    #[test]
    fn addresses_go_to_the_first_browser() {
        let profile = std::env::temp_dir().join(format!("spook-instance-{}", std::process::id()));
        std::fs::create_dir_all(&profile).unwrap();
        let addresses = ["https://example.org/ä".to_owned(), "two words.html".to_owned()];
        assert!(!hand_over(&profile, &addresses));
        let (sender, opened) = channel();
        listen(&profile, move |addresses| sender.send(addresses).unwrap()).unwrap();
        assert!(hand_over(&profile, &addresses));
        assert_eq!(opened.recv().unwrap(), addresses);

        // Someone who does not know the secret.
        let path = profile.join(FILE);
        let text = std::fs::read_to_string(&path).unwrap();
        let mut place: serde_json::Value = serde_json::from_str(&text).unwrap();
        place["secret"] = "0".repeat(64).into();
        std::fs::write(&path, place.to_string()).unwrap();
        assert!(!hand_over(&profile, &addresses));
        std::fs::write(&path, text).unwrap();
        assert!(hand_over(&profile, &[]));
        assert!(opened.recv().unwrap().is_empty());
        std::fs::remove_dir_all(profile).unwrap();
    }
}
