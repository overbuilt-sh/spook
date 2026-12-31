//! A child navigation belongs to the navigable until commit, then to the
//! document's parser. Only the navigation callback can create that parser.

use super::{Cx, Encoding, Load, Markup, Navigated, Request, Response, Window, files, markup};
use crate::embedder::Loader;
use crate::html::feed::Feed;
use crate::html::markup::Decoding;
use spook_net::{Event, Loading};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::Instant;

type Arrived = Box<dyn FnOnce(&mut Cx, Result<Response, String>, Option<&mut FrameStream>)>;

pub(crate) struct FrameStream {
    pub(super) id: u64,
    _loading: Option<Loading>,
    arrived: Option<Arrived>,
    head: Option<Response>,
    body: Option<Body>,
    parent: Option<(Weak<Window>, Load)>,
    size: usize,
}

struct Body {
    feed: Feed,
    decoding: Decoding,
    plain: bool,
    navigation: Navigated,
}

pub(super) fn start(
    cx: &Cx,
    loader: Arc<dyn Loader>,
    request: Request,
    arrived: impl FnOnce(&mut Cx, Result<Response, String>, Option<&mut FrameStream>) + 'static,
) -> u64 {
    let id = cx.world.next_id();
    let post = cx.world.post.clone();
    let mut remaining = Some(spook_net::MAX_BODY);
    let tell = move |mut event: Event| {
        // Match the whole-response cap before retaining bytes in the task queue.
        let Some(left) = remaining else { return };
        if let Event::Data(bytes) = &event {
            remaining = left.checked_sub(bytes.len() as u64);
            if remaining.is_none() {
                event = Event::End(Err(spook_net::Error::TooLarge));
            }
        }
        post.send(move |world, _| {
            // A networking task gets its own parser turn and microtask checkpoint.
            world.queue_for(None, Vec::new(), move |cx, _| {
                // Neither the map nor a window is borrowed across unload handlers.
                let Some(mut load) = cx.world.frame_loads.borrow_mut().remove(&id) else { return };
                if load.hear(cx, event) {
                    cx.world.frame_loads.borrow_mut().insert(id, load);
                }
            });
        });
    };
    let load = FrameStream {
        id,
        _loading: loader.stream(request, Box::new(tell)),
        arrived: Some(Box::new(arrived)),
        head: None,
        body: None,
        parent: None,
        size: 0,
    };
    cx.world.frame_loads.borrow_mut().insert(id, load);
    id
}

impl FrameStream {
    pub(super) fn report_at_end(&mut self, window: &Rc<Window>, load: Load) {
        self.parent = Some((Rc::downgrade(window), load));
    }

    /// Called only after the usual embedding, policy and navigation checks.
    pub(super) fn begin(
        &mut self,
        response: &mut Response,
        around: Option<Encoding>,
        navigation: Navigated,
    ) -> (Markup, Feed) {
        let decoding = Decoding::new(response, around);
        let encoding = decoding.encoding;
        let plain = response.mime_type() == "text/plain";
        let feed = Feed::default();
        if plain {
            feed.push("<pre>\n");
        }
        let mut body = Body { feed: feed.clone(), decoding, plain, navigation };
        body.append(&response.body, false);
        self.body = Some(body);
        let content_type = if plain { "text/plain" } else { "text/html" };
        (Markup { encoding, content_type: content_type.to_owned(), text: String::new() }, feed)
    }

    /// Whether another event for this request is still wanted.
    fn hear(&mut self, cx: &mut Cx, event: Event) -> bool {
        match event {
            Event::Sent(_) => {}
            Event::Start(response) => {
                cx.world.embedder.clear_as_asked();
                // The player asks for what it needs itself, and files are not shown.
                let kind = response.mime_type();
                if response.is_ok()
                    && (markup::is_film(&kind) || !files::is_shown(&kind) || files::is_attached(&response))
                    && let Some(arrived) = self.arrived.take()
                {
                    arrived(cx, Ok(*response), None);
                    return false;
                }
                self.head = Some(*response);
            }
            Event::Data(bytes) => {
                self.size += bytes.len();
                if let Some(body) = &mut self.body {
                    body.append(&bytes, false);
                } else if let Some(head) = &mut self.head {
                    head.body.extend_from_slice(&bytes);
                    // XML, files, and non-document answers retain whole-response handling.
                    if !matches!(head.status, 204 | 205)
                        && matches!(head.url.scheme(), "http" | "https")
                        && matches!(head.mime_type().as_str(), "" | "text/html" | "text/plain")
                        && markup::encoding_so_far(head, false).is_some()
                    {
                        let head = self.head.take().expect("received headers");
                        let arrived = self.arrived.take().expect("first document bytes");
                        arrived(cx, Ok(head), Some(self));
                        if !self.body.as_ref().is_some_and(|body| body.feed.is_read()) {
                            self.report(false);
                            return false;
                        }
                    }
                }
            }
            Event::End(result) => {
                if let Some(arrived) = self.arrived.take() {
                    cx.world.embedder.clear_as_asked();
                    let response = result
                        .map_err(|error| error.to_string())
                        .and_then(|()| self.head.take().ok_or_else(|| "missing response".to_owned()));
                    arrived(cx, response, None);
                } else if let Some(mut body) = self.body.take() {
                    // As for the main document, keep an already visible prefix
                    // on transport failure. Do not navigate a second time.
                    body.append(&[], true);
                    body.navigation.ended(self.size);
                    self.report(result.is_ok());
                    body.feed.close();
                }
                return false;
            }
        }
        true
    }

    fn report(&mut self, success: bool) {
        let Some((parent, mut load)) = self.parent.take() else { return };
        if let Some(window) = parent.upgrade().filter(|window| !window.is_closed.get()) {
            load.ended = Instant::now();
            if let Some(response) = &mut load.response {
                response.size = self.size;
            }
            window.timeline.heard(if success { load } else { load.failed() });
        }
    }
}

impl Body {
    fn append(&mut self, bytes: &[u8], last: bool) {
        let before = self.decoding.encoding;
        let (text, _) = self.decoding.decode(bytes, last, false);
        if self.decoding.encoding != before {
            self.feed.set_encoding(self.decoding.encoding);
        }
        if self.plain {
            self.feed.push(&markup::escape(&text));
            if last {
                self.feed.push("</pre>");
            }
        } else {
            self.feed.push(&text);
        }
    }
}

#[test]
fn a_frame_keeps_the_decoder_across_network_tasks() {
    let url = spook_net::Url::parse("https://example.org/").unwrap();
    let request = Request::get(url.clone(), None);
    let mut response = Response::found(url, "text/plain;charset=windows-1252", b"\xef\xbb\xbfA\xc3".to_vec());
    let navigation = Navigated::new(&request, Instant::now(), &response);
    let mut stream =
        FrameStream { id: 1, _loading: None, arrived: None, head: None, body: None, parent: None, size: 0 };
    let (markup, input) = stream.begin(&mut response, None, navigation);
    assert_eq!(markup.encoding, Encoding::Utf8);
    assert_eq!(input.take().0, "<pre>\nA");
    let body = stream.body.as_mut().unwrap();
    body.append(b"\xa9<\xe2", false);
    assert_eq!(input.take().0, "é&lt;");
    body.append(&[], true);
    assert_eq!(input.take().0, "\u{fffd}</pre>");
}
