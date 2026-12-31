//! Service workers, as far as loading knows them: someone who may answer a
//! request before a server is asked.
//! <https://fetch.spec.whatwg.org/#http-fetch>

use crate::{Error, Loading, Mode, Redirect, Request, Response, ResponseKind, Routed};
use hyper::body::Bytes;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};
use tokio::sync::{mpsc, oneshot};

/// Decides who answers requests of a document or worker, or for one.
pub trait Controller: Send + Sync + fmt::Debug {
    /// Passes a request on, or says with `reply` that there is nobody. This must
    /// not take long, as others wait for the same thread.
    fn ask(&self, request: &Request, reply: Reply);
}

/// Who gets to see a request before the network does.
#[derive(Clone, Debug, Default)]
pub enum Control {
    /// Nobody yet. Whoever passes the request on knows better.
    #[default]
    Unknown,
    /// Nobody, as service workers ask this way themselves.
    Nobody,
    By(Arc<dyn Controller>),
}

impl Control {
    pub fn is_unknown(&self) -> bool {
        matches!(self, Self::Unknown)
    }
}

enum Answer {
    /// It is up to the network. Says whether anybody was asked.
    None(bool),
    Failed(String),
    Response(Box<Response>, Pieces),
    /// The network is asked at the same time, and this has the answer later.
    Race(oneshot::Receiver<(Self, Option<Routed>)>),
}

type Cancel = Box<dyn FnOnce() + Send>;

/// What to do if nobody waits for the answer any more.
#[derive(Clone, Default)]
struct Canceling(Arc<Mutex<Option<Cancel>>>);

impl Canceling {
    fn set(&self, cancel: Option<Cancel>) -> Option<Cancel> {
        std::mem::replace(&mut *self.0.lock().unwrap_or_else(PoisonError::into_inner), cancel)
    }
}

/// Waits for an answer. Dropping this before it is complete cancels it.
struct Waiting(Canceling);

impl Drop for Waiting {
    fn drop(&mut self) {
        if let Some(cancel) = self.0.set(None) {
            cancel();
        }
    }
}

/// Where the answer goes. Dropping this without one is a failure, as whoever
/// should have answered is gone.
pub struct Reply {
    sender: oneshot::Sender<(Answer, Option<Routed>)>,
    canceling: Canceling,
    routed: Option<Routed>,
}

impl fmt::Debug for Reply {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Reply")
    }
}

impl Reply {
    fn send(self, answer: Answer) {
        _ = self.sender.send((answer, self.routed));
    }

    /// Remembers what the routes of the worker say.
    pub fn routed(self, routed: Routed) -> Self {
        Self { routed: Some(routed), ..self }
    }

    /// Lets the network try to be faster than who gets this now.
    pub fn race(self) -> Self {
        let (sender, receiver) = oneshot::channel();
        let canceling = self.canceling.clone();
        self.send(Answer::Race(receiver));
        Self { sender, canceling, routed: None }
    }

    /// Leaves it to the network.
    pub fn pass(self) {
        self.send(Answer::None(true));
    }

    /// There is nobody who could answer.
    pub fn nobody(self) {
        self.send(Answer::None(false));
    }

    pub fn fail(self, reason: impl Into<String>) {
        self.send(Answer::Failed(reason.into()));
    }

    /// Begins an answer, whose body is empty here and follows.
    pub fn answer(self, response: Response) -> Writer {
        let (sender, receiver) = mpsc::unbounded_channel();
        let pieces = Pieces { receiver, left: crate::MAX_BODY, waiting: None };
        self.send(Answer::Response(Box::new(response), pieces));
        Writer(sender)
    }

    /// `cancel` is called if nobody wants the answer any more, or not all of it.
    pub fn on_cancel(&self, cancel: impl FnOnce() + Send + 'static) {
        self.canceling.set(Some(Box::new(cancel)));
    }
}

/// Takes the body of an answer. Dropping this before the end is a failure.
#[derive(Debug)]
pub struct Writer(mpsc::UnboundedSender<Result<Option<Bytes>, String>>);

impl Writer {
    /// Returns whether anyone still wants it.
    pub fn push(&self, bytes: impl Into<Bytes>) -> bool {
        self.0.send(Ok(Some(bytes.into()))).is_ok()
    }

    pub fn end(self) {
        _ = self.0.send(Ok(None));
    }

    pub fn fail(self, reason: impl Into<String>) {
        _ = self.0.send(Err(reason.into()));
    }
}

/// The body of an answer while it arrives.
pub struct Pieces {
    receiver: mpsc::UnboundedReceiver<Result<Option<Bytes>, String>>,
    /// How much more there may be.
    left: u64,
    waiting: Option<Waiting>,
}

impl Pieces {
    pub async fn next(&mut self) -> Result<Option<Bytes>, Error> {
        loop {
            let next = self.receiver.recv().await.unwrap_or_else(|| Err(GONE.to_owned()));
            let Some(bytes) = next.map_err(Error::Network)? else {
                if let Some(waiting) = self.waiting.take() {
                    waiting.0.set(None);
                }
                return Ok(None);
            };
            self.left = self.left.checked_sub(bytes.len() as u64).ok_or(Error::TooLarge)?;
            if !bytes.is_empty() {
                return Ok(Some(bytes));
            }
        }
    }

    /// For files, which nobody keeps in memory.
    pub fn allow_any_size(&mut self) {
        self.left = u64::MAX;
    }
}

const GONE: &str = "the service worker ended before it answered";

/// What came of asking.
#[derive(Default)]
pub struct Asked {
    /// Whether a worker was asked.
    pub had_worker: bool,
    /// None if the network has to be asked.
    pub made: Option<(Response, Pieces)>,
    pub routed: Option<Routed>,
    /// Set if the network should be asked before this has an answer.
    pub rival: Option<Rival>,
}

/// An answer that may still come.
pub struct Rival {
    receiver: oneshot::Receiver<(Answer, Option<Routed>)>,
    waiting: Option<Waiting>,
}

impl Rival {
    /// Can be called again if it was dropped before it was done.
    pub async fn wait(&mut self, request: &Request) -> Result<Option<(Response, Pieces)>, Error> {
        let answer = (&mut self.receiver).await.map(|(answer, _)| answer);
        Ok(match self.waiting.take() {
            Some(waiting) => settle(answer, waiting, request)?.1,
            None => None,
        })
    }

    /// The network was faster. The worker may finish what it does.
    pub fn leave(self) {
        self.waiting.iter().for_each(|waiting| _ = waiting.0.set(None));
    }
}

/// Asks for an answer.
pub async fn ask(controller: &dyn Controller, request: &Request) -> Result<Asked, Error> {
    let (sender, answer) = oneshot::channel();
    let canceling = Canceling::default();
    let waiting = Waiting(canceling.clone());
    controller.ask(request, Reply { sender, canceling, routed: None });
    let (answer, routed) = match answer.await {
        Ok((answer, routed)) => (Ok(answer), routed),
        Err(gone) => (Err(gone), None),
    };
    if let Ok(Answer::Race(receiver)) = answer {
        let rival = Some(Rival { receiver, waiting: Some(waiting) });
        return Ok(Asked { had_worker: true, made: None, routed, rival });
    }
    let (had_worker, made) = settle(answer, waiting, request)?;
    Ok(Asked { had_worker, made, routed, rival: None })
}

/// What a controller says, for a [`Reply`] in another process.
#[derive(Debug, Serialize, Deserialize)]
pub enum Said {
    Routed(Routed),
    /// See [`Reply::race`].
    Race,
    /// See [`Reply::pass`].
    Pass,
    /// See [`Reply::nobody`].
    Nobody,
    Fail(String),
    /// Without the body, which follows.
    Answer(Box<Response>),
    Data(#[serde(with = "crate::wire::bytes")] Bytes),
    End,
}

/// Asks for an answer, and tells what is said until [`Said::Pass`],
/// [`Said::Nobody`], [`Said::Fail`] or [`Said::End`]. Nobody waits any more once
/// the result is dropped.
pub fn relay(
    controller: Arc<dyn Controller>,
    request: Request,
    mut tell: impl FnMut(Said) + Send + 'static,
) -> Loading {
    Loading::of(async move {
        let last = relay_until_last(&*controller, &request, &mut tell).await;
        tell(last.unwrap_or_else(|error| Said::Fail(error.to_string())));
    })
}

async fn relay_until_last(
    controller: &dyn Controller,
    request: &Request,
    tell: &mut (impl FnMut(Said) + Send),
) -> Result<Said, Error> {
    let Asked { had_worker, mut made, routed, rival } = ask(controller, request).await?;
    if let Some(routed) = routed {
        tell(Said::Routed(routed));
    }
    if let Some(mut rival) = rival {
        tell(Said::Race);
        made = rival.wait(request).await?;
    }
    let Some((response, mut pieces)) = made else {
        return Ok(if had_worker { Said::Pass } else { Said::Nobody });
    };
    // Whoever gets these has limits.
    pieces.allow_any_size();
    tell(Said::Answer(Box::new(response)));
    while let Some(bytes) = pieces.next().await? {
        tell(Said::Data(bytes));
    }
    Ok(Said::End)
}

/// Whether a worker was asked, and its answer unless it is up to the network.
fn settle(
    answer: Result<Answer, oneshot::error::RecvError>,
    waiting: Waiting,
    request: &Request,
) -> Result<(bool, Option<(Response, Pieces)>), Error> {
    let answer = answer.unwrap_or_else(|_| Answer::Failed(GONE.to_owned()));
    if !matches!(answer, Answer::Response(..)) {
        waiting.0.set(None);
    }
    match answer {
        Answer::None(was_there) => Ok((was_there, None)),
        Answer::Failed(reason) => Err(Error::Network(reason)),
        Answer::Race(_) => Err(Error::Network(GONE.to_owned())),
        Answer::Response(response, mut pieces) => {
            pieces.waiting = Some(waiting);
            check(request, &response)?;
            Ok((true, Some((*response, pieces))))
        }
    }
}

/// Whether whoever asks could have gotten a response of this kind from the
/// network. Otherwise a worker could show them more than they may see.
fn check(request: &Request, response: &Response) -> Result<(), Error> {
    let is_navigation = request.mode == Mode::Navigate;
    let refuse = |reason| Err(Error::Network(format!("the service worker answered with {reason}")));
    match response.kind {
        ResponseKind::Opaque if request.mode != Mode::NoCors => {
            refuse("something that may not be read, but this asked to read it")
        }
        ResponseKind::Cors if request.mode == Mode::SameOrigin => refuse("something of another origin"),
        ResponseKind::OpaqueRedirect if !is_navigation && request.redirect != Redirect::Manual => {
            refuse("a redirect that may not be seen")
        }
        _ if response.redirected && (is_navigation || request.redirect != Redirect::Follow) => {
            refuse("something that was redirected")
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use url::Url;

    #[test]
    fn answers_show_no_more_than_the_network_does() {
        let url = Url::parse("https://a.example/").unwrap();
        let is_fine = |mode, redirect, kind, redirected| {
            let request = Request { mode, redirect, ..Request::get(url.clone(), url.clone()) };
            let response = Response { kind, redirected, ..Response::found(url.clone(), "", Vec::new()) };
            check(&request, &response).is_ok()
        };
        use Redirect::{Error, Follow, Manual};
        use ResponseKind::{Cors, Made, Opaque, OpaqueRedirect};
        assert!(is_fine(Mode::NoCors, Follow, Opaque, false));
        assert!(!is_fine(Mode::Cors, Follow, Opaque, false));
        assert!(!is_fine(Mode::Navigate, Follow, Opaque, false));
        assert!(!is_fine(Mode::SameOrigin, Follow, Cors, false));
        assert!(is_fine(Mode::Cors, Follow, Cors, true));
        assert!(!is_fine(Mode::Cors, Error, Cors, true));
        assert!(!is_fine(Mode::Navigate, Follow, Made, true));
        assert!(is_fine(Mode::Navigate, Follow, OpaqueRedirect, false));
        assert!(!is_fine(Mode::Cors, Follow, OpaqueRedirect, false));
        assert!(is_fine(Mode::Cors, Manual, OpaqueRedirect, false));
    }

    #[derive(Debug)]
    struct Fixed(fn(Reply));

    impl Controller for Fixed {
        fn ask(&self, _: &Request, reply: Reply) {
            self.0(reply);
        }
    }

    #[test]
    fn answers_come_in_pieces_or_fail() {
        let url = Url::parse("https://a.example/").unwrap();
        let load = |answer: fn(Reply)| {
            let mut request = Request::get(url.clone(), url.clone());
            request.controller = Control::By(Arc::new(Fixed(answer)));
            crate::Client::default().fetch(&request).map(|response| response.body).ok()
        };
        assert_eq!(
            load(|reply| {
                let url = Url::parse("https://a.example/x").unwrap();
                let writer = reply.answer(Response::found(url, "", Vec::new()));
                assert!(writer.push("a") && writer.push("b"));
                writer.end();
            }),
            Some(b"ab".to_vec())
        );
        // It ended before it was done.
        assert_eq!(
            load(|reply| {
                let url = Url::parse("https://a.example/x").unwrap();
                reply.answer(Response::found(url, "", Vec::new())).push("a");
            }),
            None
        );
        assert_eq!(load(drop), None);
        assert_eq!(load(|reply| reply.fail("no")), None);
    }
}
