//! Windows that are pages of their own, in the tabs of a browser. Scripts of one
//! page can send messages to another, lead it elsewhere and close it, but not
//! look into it, even if it has the same origin.

use super::messaging::{self, Message};
use super::navigable::{self, Navigable};
use crate::embedder::{Request, TextRequest};
use crate::post::{Post, lock};
use crate::webidl::Cx;
use crate::window::Window;
use crate::world::World;
use spook_js::Vm;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// Something that another page wants of a tab.
#[derive(Debug)]
#[expect(clippy::large_enum_variant, reason = "there is hardly ever more than one")]
pub enum Errand {
    Navigate { request: Request, replace: bool, text: TextRequest },
    Close,
    Focus,
}

#[derive(Default)]
struct Inside {
    errands: Vec<Errand>,
    /// Where to reach the document that it shows.
    post: Option<Arc<Post>>,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
    name: String,
    /// The frames in it that other tabs may know, by [`Navigable::serial`].
    frames: HashSet<u64>,
    /// Takes what is for the page there, while that is in another process.
    carrier: Option<Carrier>,
    /// What the host calls it.
    number: u64,
}

/// Something for a page in another process. Comes with the number of its tab.
pub type Carrier = Arc<dyn Fn(u64, Parcel) + Send + Sync>;

/// What a page wants of a tab in another process. Whoever carries it has to check all of
/// this, as the process may be up to something.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub enum Parcel {
    Message(Mail),
    Navigate {
        request: Box<Request>,
        replace: bool,
        directives: Option<String>,
    },
    Close,
    Focus,
    /// A message for a port, which the number is of then.
    Port {
        data: Vec<u8>,
        ports: Vec<u64>,
    },
    PortClosed,
}

/// A message between windows.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub struct Mail {
    /// Empty if it cannot go to other processes. The page there hears of an error then.
    data: Vec<u8>,
    /// The numbers of the ports that move along.
    pub ports: Vec<u64>,
    /// The origin of who sent it.
    pub from: String,
    /// The tab of that window, and the frames there as in [`TabFrame`].
    pub source: u64,
    source_frames: Vec<u64>,
    /// The frames of the window that gets it.
    to: Vec<u64>,
    /// Which origin may get it, if not every one.
    pub target: Option<String>,
}

/// What pages know of a tab.
#[derive(Default)]
pub struct Tab {
    inside: Mutex<Inside>,
    is_closed: AtomicBool,
    /// Whether a script opened it, which may close it then.
    is_from_script: AtomicBool,
}

impl std::fmt::Debug for Tab {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Tab")
    }
}

impl Tab {
    pub fn from_script(name: String) -> Arc<Self> {
        let inside = Mutex::new(Inside { name, ..Inside::default() });
        Arc::new(Self { inside, is_closed: AtomicBool::new(false), is_from_script: AtomicBool::new(true) })
    }

    pub fn is_closed(&self) -> bool {
        self.is_closed.load(Ordering::Relaxed)
    }

    pub fn set_closed(&self) {
        self.is_closed.store(true, Ordering::Relaxed);
        let mut inside = lock(&self.inside);
        (inside.post, inside.wake) = (None, None);
        inside.errands.clear();
    }

    pub fn is_from_script(&self) -> bool {
        self.is_from_script.load(Ordering::Relaxed)
    }

    pub fn name(&self) -> String {
        lock(&self.inside).name.clone()
    }

    pub fn set_name(&self, name: &str) {
        name.clone_into(&mut lock(&self.inside).name);
    }

    /// Says how to call the page of this tab.
    pub fn set_wake(&self, wake: Arc<dyn Fn() + Send + Sync>) {
        lock(&self.inside).wake = Some(wake);
    }

    pub fn set_post(&self, post: Option<Arc<Post>>) {
        lock(&self.inside).post = post;
    }

    /// Says what the host calls it.
    pub fn set_number(&self, number: u64) {
        lock(&self.inside).number = number;
    }

    /// Says who takes what is for its page, if that is in another process.
    pub fn set_carrier(&self, carrier: Option<Carrier>) {
        lock(&self.inside).carrier = carrier;
    }

    /// A tab with its page in another process.
    pub fn far(number: u64, carrier: Carrier) -> Arc<Self> {
        let inside = Inside { number, carrier: Some(carrier), ..Inside::default() };
        Arc::new(Self { inside: Mutex::new(inside), ..Self::default() })
    }

    /// Gives something to who carries it to another process, if it has to go there.
    fn carry(&self, parcel: impl FnOnce() -> Parcel) -> bool {
        let (carrier, number) = {
            let inside = lock(&self.inside);
            (inside.carrier.clone(), inside.number)
        };
        let Some(carrier) = carrier else { return false };
        carrier(number, parcel());
        true
    }

    pub fn send(&self, errand: Errand) {
        if self.is_closed() {
            return;
        }
        let is_far = lock(&self.inside).carrier.is_some();
        if is_far {
            self.carry(|| match errand {
                Errand::Navigate { mut request, replace, text } => {
                    // Nobody else can read those files.
                    request.body.take_if(|body| body.memory().is_none());
                    Parcel::Navigate { request: request.into(), replace, directives: text.directives }
                }
                Errand::Close => Parcel::Close,
                Errand::Focus => Parcel::Focus,
            });
            return;
        }
        let wake = {
            let mut inside = lock(&self.inside);
            inside.errands.push(errand);
            inside.wake.clone()
        };
        if let Some(wake) = wake {
            wake();
        }
    }

    /// Says that a frame which others may know is not there any more.
    pub fn lose_frame(&self, serial: u64) {
        lock(&self.inside).frames.remove(&serial);
    }

    /// What others wanted since the last call.
    pub fn errands(&self) -> Vec<Errand> {
        std::mem::take(&mut lock(&self.inside).errands)
    }
}

/// A window in a tab: that of its page, or of a frame in there.
#[derive(Clone, Debug)]
pub struct TabFrame {
    pub tab: Arc<Tab>,
    /// The frame and those around it, from the outside. Nothing for the page.
    frames: Arc<[u64]>,
}

impl PartialEq for TabFrame {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.tab, &other.tab) && self.frames == other.frames
    }
}

impl TabFrame {
    pub fn page(tab: Arc<Tab>) -> Self {
        Self { tab, frames: Arc::default() }
    }

    /// A window of a page in another process.
    pub fn far(tab: Arc<Tab>, frames: Vec<u64>) -> Self {
        lock(&tab.inside).frames.extend(&frames);
        Self { tab, frames: frames.into() }
    }

    /// The frames around this window, from the outside, and itself.
    pub fn frames(&self) -> &[u64] {
        &self.frames
    }

    /// Where a window of this page is, for others to know it by.
    pub fn of(world: &World, navigable: &Rc<Navigable>) -> Option<Self> {
        let tab = world.embedder.own_tab()?;
        let around = std::iter::once(navigable.clone()).chain(navigable.around());
        let mut frames: Vec<u64> = around.filter(|n| !n.is_top()).map(|n| n.serial).collect();
        frames.reverse();
        lock(&tab.inside).frames.extend(&frames);
        Some(Self { tab, frames: frames.into() })
    }

    pub fn is_page(&self) -> bool {
        self.frames.is_empty()
    }

    pub fn is_gone(&self) -> bool {
        let is_lost = |frame: &u64| !lock(&self.tab.inside).frames.contains(frame);
        self.tab.is_closed() || self.frames.last().is_some_and(is_lost)
    }

    /// The window around this one, which pages have none of.
    pub fn parent(&self) -> Self {
        let around = self.frames.split_last().map(|(_, around)| around).unwrap_or_default();
        Self { tab: self.tab.clone(), frames: around.into() }
    }

    /// The window itself, in the world of its page.
    fn window(&self, world: &World) -> Option<Rc<Window>> {
        let Some(serial) = self.frames.last() else { return world.main().window() };
        world.navigables.borrow().iter().find(|n| n.serial == *serial)?.window()
    }

    /// Has a frame go elsewhere, if `from` has the same origin. Only then is it
    /// as if the frame did so itself.
    pub fn navigate_frame(&self, from: &Window, url: url::Url, replace: bool) {
        let Some(post) = lock(&self.tab.inside).post.clone() else { return };
        let (spot, origin) = (self.clone(), from.origin.clone());
        post.send(move |world, _| {
            let Some(window) = spot.window(world).filter(|window| window.origin == origin) else { return };
            world.clone().queue_for(Some(&window.clone()), Vec::new(), move |cx, _| {
                cx.in_realm(window.realm, |cx| navigable::navigate(cx, &window.navigable, url, replace));
            });
        });
    }
}

/// What a script has for a window in another tab.
pub fn navigable(vm: &mut Vm, world: &World, spot: &TabFrame) -> Rc<Navigable> {
    let is_it = |n: &&Rc<Navigable>| n.tab.as_ref() == Some(spot);
    if let Some(known) = world.tabs.borrow().iter().find(is_it) {
        return known.clone();
    }
    let new = Navigable::for_tab(vm, spot.clone());
    world.tabs.borrow_mut().push(new.clone());
    new
}

/// `postMessage` to a window in a tab. `target` is the origin that may get it,
/// or `None` for any.
pub fn post(cx: &Cx, spot: &TabFrame, from: &Window, message: Message, target: Option<url::Origin>) {
    let source = TabFrame::of(&cx.world, &from.navigable);
    let (spot, origin) = (spot.clone(), from.origin.clone());
    let (carrier, to) = {
        let inside = lock(&spot.tab.inside);
        (inside.carrier.clone(), inside.number)
    };
    if let Some(carrier) = carrier.filter(|_| !spot.is_gone()) {
        let Some(source) = source else { return };
        let number = lock(&source.tab.inside).number;
        message.carry(to, &carrier, |data, ports| {
            Parcel::Message(Mail {
                data,
                ports,
                from: origin.ascii_serialization(),
                source: number,
                source_frames: source.frames.to_vec(),
                to: spot.frames.to_vec(),
                target: target.map(|target| target.ascii_serialization()),
            })
        });
        return;
    }
    let Some(post) = lock(&spot.tab.inside).post.clone() else { return };
    hand_over(&post, spot, message, origin, source, target);
}

/// Gives a message from another process to the page of a tab. `source` is the tab that it
/// is from.
pub fn take_in(tab: &Arc<Tab>, mail: Mail, source: Arc<Tab>, carrier: &Carrier) {
    let message = Message::arrived(&mail.data, mail.ports, carrier);
    let Some(post) = lock(&tab.inside).post.clone() else { return };
    let read =
        |origin: &str| url::Url::parse(origin).map_or_else(|_| url::Origin::new_opaque(), |url| url.origin());
    let Mail { from, source_frames, to, target, .. } = mail;
    let spot = TabFrame { tab: tab.clone(), frames: to.into() };
    let source = TabFrame::far(source, source_frames);
    hand_over(
        &post,
        spot,
        Message::from_bytes(&data),
        read(&from),
        Some(source),
        target.as_deref().map(read),
    );
}

fn hand_over(
    post: &Post,
    spot: TabFrame,
    message: Message,
    origin: url::Origin,
    source: Option<TabFrame>,
    target: Option<url::Origin>,
) {
    post.send(move |world, _| {
        message.note(&world.commons);
        let window = spot.window(world);
        let Some(window) = window.filter(|w| target.is_none_or(|target| target == w.origin)) else { return };
        let world = world.clone();
        world.clone().queue_for(Some(&window.clone()), Vec::new(), move |cx, _| {
            let source = source.map(|spot| navigable(cx.vm, &world, &spot).proxy.into());
            let source = source.unwrap_or(spook_js::Value::Null);
            messaging::receive(cx, window.this.into(), message, Some(origin), source);
        });
    });
}
