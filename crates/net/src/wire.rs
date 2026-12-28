//! How requests and answers go to another process and back.
//!
//! What only makes sense in one process is written as something that does so
//! everywhere, or left out.

use serde::de::Error as _;
use serde::ser::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

/// The moment that others are counted from. Processes agree on one when they
/// begin to talk.
static START: OnceLock<Instant> = OnceLock::new();

/// What the clock says, for [`set_clock`] in another process.
pub fn clock() -> i64 {
    count_from_start(Instant::now())
}

/// Counts as another process does, which said just now what its clock says.
/// This only does something before anything was counted.
pub fn set_clock(count: i64) {
    let now = Instant::now();
    let start = u64::try_from(count).ok().and_then(|count| now.checked_sub(Duration::from_nanos(count)));
    START.get_or_init(|| start.unwrap_or(now));
}

/// Nanoseconds since the start, or before it.
fn count_from_start(moment: Instant) -> i64 {
    let start = *START.get_or_init(Instant::now);
    let count = |time: Duration| i64::try_from(time.as_nanos()).unwrap_or(i64::MAX);
    match moment.checked_duration_since(start) {
        Some(after) => count(after),
        None => -count(start.duration_since(moment)),
    }
}

fn moment_at(count: i64) -> Option<Instant> {
    let start = *START.get_or_init(Instant::now);
    let time = Duration::from_nanos(count.unsigned_abs());
    if count < 0 { start.checked_sub(time) } else { start.checked_add(time) }
}

const NO_MOMENT: &str = "there is no such moment";

pub mod moment {
    use super::*;

    pub fn serialize<S: Serializer>(moment: &Instant, serializer: S) -> Result<S::Ok, S::Error> {
        count_from_start(*moment).serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Instant, D::Error> {
        moment_at(i64::deserialize(deserializer)?).ok_or_else(|| D::Error::custom(NO_MOMENT))
    }
}

pub mod moment_or_none {
    use super::*;

    pub fn serialize<S: Serializer>(moment: &Option<Instant>, serializer: S) -> Result<S::Ok, S::Error> {
        moment.map(count_from_start).serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Instant>, D::Error> {
        let count = Option::<i64>::deserialize(deserializer)?;
        count.map(|count| moment_at(count).ok_or_else(|| D::Error::custom(NO_MOMENT))).transpose()
    }
}

/// A count that goes on in the process that counts. Others get what it is now.
pub mod count {
    use super::*;

    type Count = Option<Arc<AtomicUsize>>;

    pub fn serialize<S: Serializer>(count: &Count, serializer: S) -> Result<S::Ok, S::Error> {
        count.as_ref().map(|count| count.load(Ordering::Relaxed)).serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Count, D::Error> {
        Ok(Option::<usize>::deserialize(deserializer)?.map(|count| Arc::new(count.into())))
    }
}

/// Pieces of a body.
pub mod bytes {
    use super::*;
    use hyper::body::Bytes;

    pub fn serialize<S: Serializer>(bytes: &Bytes, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_bytes(bytes)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Bytes, D::Error> {
        struct Pieces;

        impl serde::de::Visitor<'_> for Pieces {
            type Value = Bytes;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("bytes")
            }

            fn visit_bytes<E>(self, bytes: &[u8]) -> Result<Bytes, E> {
                Ok(Bytes::copy_from_slice(bytes))
            }
        }

        deserializer.deserialize_bytes(Pieces)
    }
}

/// The same for those that nobody shares.
pub mod vec {
    use super::*;

    pub fn serialize<S: Serializer>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_bytes(bytes)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<u8>, D::Error> {
        super::bytes::deserialize(deserializer).map(Vec::from)
    }
}

/// What the system says about files: whether there is one, and the words.
pub mod io_error {
    use super::*;
    use std::io::{Error, ErrorKind};

    pub fn serialize<S: Serializer>(error: &Error, serializer: S) -> Result<S::Ok, S::Error> {
        (error.kind() == ErrorKind::NotFound, error.to_string()).serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Error, D::Error> {
        let (is_missing, text) = <(bool, String)>::deserialize(deserializer)?;
        Ok(Error::new(if is_missing { ErrorKind::NotFound } else { ErrorKind::Other }, text))
    }
}

/// Names that are part of the program. Others are refused.
pub mod names {
    use super::*;

    /// What asks for something, where an answer came from, and protocols.
<<<<<<< HEAD
    const KNOWN: [&str; 27] = [
=======
    const KNOWN: [&str; 26] = [
>>>>>>> 4d6b29459 (Carry audio request and timing initiators over the existing service wire format)
        "",
        "audio",
        "beacon",
        "cache",
        "css",
        "embed",
        "fetch",
        "fetch-event",
        "frame",
        "h2",
        "h3",
        "http/1.0",
        "http/1.1",
        "iframe",
        "image",
        "img",
        "input",
        "link",
        "navigation",
        "network",
        "object",
        "other",
        "ping",
        "race-network-and-fetch-handler",
        "script",
        "video",
        "xmlhttprequest",
    ];

    fn known(name: &str) -> Option<&'static str> {
        KNOWN.into_iter().find(|known| *known == name)
    }

    pub fn serialize<S: Serializer>(name: &&'static str, serializer: S) -> Result<S::Ok, S::Error> {
        known(name)
            .ok_or_else(|| S::Error::custom(format!("“{name}” is not in the list")))?
            .serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<&'static str, D::Error> {
        known(&String::deserialize(deserializer)?).ok_or_else(|| D::Error::custom("a name is not known"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Control, Error, Event, Files, Load, Metric, Mode, Request, Response, Rest, Routed, Times, Url,
    };
    use serde::de::DeserializeOwned;
    use spook_policy::{Destination, Policies, ReferrerPolicy};

    fn url(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    fn there<T: Serialize + DeserializeOwned>(what: &T) -> T {
        postcard::from_bytes(&postcard::to_stdvec(what).unwrap()).unwrap()
    }

    #[test]
    fn media_requests_keep_their_initiators() {
        for (destination, initiator) in [(Destination::Audio, "audio"), (Destination::Video, "video")] {
            let mut request = Request::get(url("https://example.org/media"), None);
            request.destination = destination;
            request.initiator = initiator;
            assert_eq!(there(&request).initiator, initiator);
            assert_eq!(there(&Load::start(&request)).initiator, initiator);
        }
    }

    #[test]
    fn requests_arrive_as_they_were() {
        let page = url("https://example.org/a");
        let headers = [("Referrer-Policy".to_owned(), "no-referrer".to_owned())];
        let mut request = Request {
            method: "POST".into(),
            headers: vec![("X-A".into(), "ü".into())],
            body: Some(vec![0, 255].into()),
            mode: Mode::Cors,
            files: Files::Unshown,
            destination: Destination::Script,
            initiator: "script",
            policies: Some(Arc::new(Policies::from_response(&page, 200, &headers))),
            controller: Control::Nobody,
            events: Some("7".into()),
            ..Request::get(url("https://example.com/ü?b#c"), page)
        };
        request.way.was_elsewhere = true;
        let copy = there(&request);
        assert_eq!(copy.policies.as_ref().unwrap().referrer(), ReferrerPolicy::NoReferrer);
        // Whoever asks for another process has to say who answers.
        assert!(copy.controller.is_unknown());
        // All others show what is in them.
        let shown = |request: &Request| {
            format!("{:?}", Request { policies: None, controller: Control::Unknown, ..request.clone() })
        };
        assert_eq!(shown(&copy), shown(&request));
    }

    #[test]
    fn requests_arrive_whatever_asks_for_them() {
        let page = url("https://example.org/");
        for initiator in ["audio", "css", "fetch", "img", "link", "script", "video", "xmlhttprequest"] {
            let request = Request { initiator, ..Request::get(page.clone(), page.clone()) };
            assert_eq!(there(&request).initiator, initiator);
        }
    }

    #[test]
    fn answers_arrive_without_what_follows() {
        clock();
        let now = Instant::now();
        let before = now.checked_sub(Duration::from_millis(1)).unwrap();
        let routed = Routed { matched: "cache", used: "network", began: before, looked_up: Some(now) };
        let response = Response {
            times: Times {
                asked: Some(before),
                answered: Some(now),
                routed: Some(routed),
                protocol: "h2",
                arrived: Some(Arc::new(5.into())),
                metrics: vec![Metric { name: "db".into(), ..Metric::default() }],
                ..Times::default()
            },
            before: vec![(url("https://a.example/"), vec![("a".into(), "b".into())])],
            ..Response::found(url("https://example.org/"), "text/html", b"abc".to_vec())
        };
        let copy = there(&Response { rest: Some(Rest::new(std::io::empty())), ..response.clone() });
        assert!(copy.rest.is_none());
        assert_eq!(format!("{copy:?}"), format!("{response:?}"));

        let load = Load::start(&Request::get(url("https://example.org/"), None)).end::<()>(&Ok(response));
        assert_eq!(format!("{:?}", there(&load)), format!("{load:?}"));
    }

    #[test]
    fn events_arrive() {
        let missing = Error::File(std::io::ErrorKind::NotFound.into());
        let text = missing.to_string();
        let Event::End(Err(error)) = there(&Event::End(Err(missing))) else { panic!("it is something else") };
        assert_eq!(error.to_string(), text);
        assert!(matches!(error, Error::File(error) if error.kind() == std::io::ErrorKind::NotFound));
        let blocked = there(&Event::End(Err(Error::Blocked("no".into()))));
        assert!(matches!(blocked, Event::End(Err(Error::Blocked(why))) if why == "no"));
        assert!(
            matches!(there(&Event::Data(vec![0, 200].into())), Event::Data(data) if data[..] == [0, 200])
        );
        assert!(matches!(there(&Event::End(Ok(()))), Event::End(Ok(()))));
    }

    #[test]
    fn moments_and_names_have_to_make_sense() {
        #[derive(Debug, Serialize, Deserialize)]
        struct Both(#[serde(with = "moment")] Instant, #[serde(with = "names")] crate::message::Name);
        let read = |count: i64, name: &str| {
            postcard::from_bytes::<Both>(&postcard::to_stdvec(&(count, name)).unwrap()).map(|both| both.1)
        };
        assert_eq!(read(1, "css").unwrap(), "css");
        assert!(read(1, "something").is_err());
        assert!(postcard::to_stdvec(&Both(Instant::now(), "something")).is_err());
        // Whether these exist is up to the system, but asking is fine.
        for count in [i64::MIN, i64::MIN + 1, i64::MAX] {
            let _ = read(count, "");
        }
    }
}
