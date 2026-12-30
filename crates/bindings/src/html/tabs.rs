//! Windows that are pages of their own, in the tabs of a browser. Scripts of one
//! page can send messages to another, lead it elsewhere and close it, but not
//! look into it, even if it has the same origin.

use super::messaging::{self, Message};
use super::navigable::Navigable;
use crate::embedder::Request;
use crate::post::{Post, lock};
use crate::webidl::Cx;
use crate::window::Window;
use crate::world::World;
use spook_js::Vm;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// Something that another page wants of a tab.
#[derive(Debug)]
#[expect(clippy::large_enum_variant, reason = "there is hardly ever more than one")]
pub enum Errand {
    Navigate {
        request: Request,
        replace: bool,
        /// The directives that its address had, if it may go to text.
        text: Option<String>,
    },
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

    pub fn send(&self, errand: Errand) {
        if self.is_closed() {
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

    /// What others wanted since the last call.
    pub fn errands(&self) -> Vec<Errand> {
        std::mem::take(&mut lock(&self.inside).errands)
    }
}

/// What a script has for a tab.
pub fn navigable(vm: &mut Vm, world: &World, tab: &Arc<Tab>) -> Rc<Navigable> {
    let is_it = |n: &&Rc<Navigable>| n.tab.as_ref().is_some_and(|known| Arc::ptr_eq(known, tab));
    if let Some(known) = world.tabs.borrow().iter().find(is_it) {
        return known.clone();
    }
    let new = Navigable::for_tab(vm, tab.clone());
    world.tabs.borrow_mut().push(new.clone());
    new
}

/// `postMessage` to a tab. `target` is the origin that may get it, or `None` for
/// any.
pub fn post(cx: &Cx, tab: &Tab, from: &Window, message: Message, target: Option<url::Origin>) {
    let Some(post) = lock(&tab.inside).post.clone() else { return };
    let origin = from.origin.ascii_serialization();
    let source = cx.world.embedder.own_tab();
    post.send(move |world, _| {
        let window = world.main().window();
        let Some(window) = window.filter(|w| target.is_none_or(|target| target == w.origin)) else { return };
        let world = world.clone();
        world.clone().queue_for(Some(&window.clone()), Vec::new(), move |cx, _| {
            let source = source.map(|tab| navigable(cx.vm, &world, &tab).proxy.into());
            let source = source.unwrap_or(spook_js::Value::Null);
            messaging::receive(cx, window.this.into(), message, &origin, source);
        });
    });
}
