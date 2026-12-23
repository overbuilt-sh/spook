//! <https://html.spec.whatwg.org/multipage/nav-history-apis.html#the-window-object>

use crate::cssom::{css, declaration, media, view};
use crate::dom::document::body;
use crate::dom::range;
use crate::embedder::State;
use crate::fetch;
use crate::html::script::{self, AnyParser, ReadyState};
use crate::html::{
    console, custom_elements, encoding, handlers, history, location, messaging, storage, timers,
};
use crate::webidl::Member::{self, Attr, Get, Method};
use crate::webidl::{Cx, Interface, Platform, interface, world_of};
use crate::world::World;
use spook_dom::{Namespace, NodeId};
use spook_js::{Flags, HostClass, HostData, JsResult, ObjectId, PropertyKey, Tracer, Value, Vm};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use url::Url;

/// A realm and the document it shows.
pub struct Window {
    pub realm: u32,
    pub global: ObjectId,
    prototypes: Vec<ObjectId>,
    constructors: Vec<Value>,
    pub platform: Rc<Platform>,
    pub document: Cell<NodeId>,
    /// `window.event`
    pub event: Cell<Value>,
    /// Whether an error is being reported at the moment.
    pub reporting: Cell<bool>,
}

impl Window {
    pub fn prototype(&self, interface: u16) -> ObjectId {
        self.prototypes[interface as usize]
    }

    pub fn trace(&self, tracer: &mut Tracer) {
        tracer.object(self.global);
        self.prototypes.iter().for_each(|o| tracer.object(*o));
        self.constructors.iter().for_each(|v| tracer.value(*v));
        tracer.value(self.event.get());
        self.platform.trace(tracer);
    }
}

/// What is known about a document besides its nodes.
pub struct DocumentInfo {
    /// The realm of the window that shows it.
    pub realm: Cell<Option<u32>>,
    pub url: RefCell<Url>,
    pub referrer: RefCell<String>,
    pub encoding: RefCell<String>,
    pub content_type: RefCell<String>,
    pub last_modified: RefCell<String>,
    pub ready: Cell<ReadyState>,
    /// What a script stored with the current history entry.
    pub state: RefCell<Option<State>>,
}

impl Default for DocumentInfo {
    fn default() -> Self {
        Self {
            realm: Cell::new(None),
            url: RefCell::new(Url::parse("about:blank").expect("this is a valid address")),
            referrer: RefCell::default(),
            encoding: RefCell::new("UTF-8".to_owned()),
            content_type: RefCell::new("text/html".to_owned()),
            last_modified: RefCell::new("01/01/1970 00:00:00".to_owned()),
            ready: Cell::default(),
            state: RefCell::default(),
        }
    }
}

impl DocumentInfo {
    /// Takes over what a copy or a new document gets from another one.
    pub fn copy(&self, from: &Self) {
        *self.url.borrow_mut() = from.url.borrow().clone();
        *self.encoding.borrow_mut() = from.encoding.borrow().clone();
        *self.content_type.borrow_mut() = from.content_type.borrow().clone();
        self.ready.set(from.ready.get());
    }
}

/// Where a document came from.
#[derive(Clone, Debug)]
pub struct Origin {
    pub url: Url,
    pub referrer: String,
    pub content_type: String,
    pub encoding: String,
    pub last_modified: Option<String>,
    pub state: Option<State>,
}

/// Makes the window for the world's main document. With markup, it is parsed
/// into the document as `World::run` is called; without, the document is
/// complete already.
pub fn open(vm: &mut Vm, world: &Rc<World>, origin: Origin, markup: Option<&str>) {
    let document = world.document.borrow().root();
    let info = world.info(document);
    info.realm.set(Some(0));
    *info.url.borrow_mut() = origin.url;
    *info.referrer.borrow_mut() = origin.referrer;
    *info.encoding.borrow_mut() = origin.encoding;
    let is_xml = origin.content_type != "text/html";
    *info.content_type.borrow_mut() = origin.content_type;
    if let Some(time) = origin.last_modified {
        *info.last_modified.borrow_mut() = time;
    }
    *info.state.borrow_mut() = origin.state;
    vm.task(|vm| install(vm, world, document));
    match markup {
        Some(markup) => {
            let parser = if is_xml {
                AnyParser::Xml(spook_html::XmlParser::new(markup, document))
            } else {
                let options = spook_html::Options { shadow_roots: true, scripting: true };
                AnyParser::Html(Box::new(spook_html::Parser::new(markup, document, options)))
            };
            script::start(&Cx::new(vm, world), parser);
        }
        None => info.ready.set(ReadyState::Complete),
    }
}

fn install(vm: &mut Vm, world: &Rc<World>, document: NodeId) {
    let global = vm.global();
    let (prototypes, constructors) = world.install(vm);
    let id = world.interface_id("Window");
    let prototype = prototypes[id as usize];
    // Elements with names are found between the two.
    let named = vm.new_host_object(Some(Rc::new(Named)), 0, None, vm.prototype(prototype));
    let tag = vm.new_string("WindowProperties");
    let key = vm.symbol_to_string_tag();
    vm.define_value(named, key, tag, Flags::CONFIGURABLE);
    vm.set_prototype(prototype, Some(named));
    vm.set_prototype(global, Some(prototype));
    let platform = Platform {
        world: world.clone(),
        interface: id,
        node: None,
        listeners: RefCell::default(),
        cache: RefCell::default(),
        state: Rc::new(()),
    };
    world.windows.borrow_mut().push(Rc::new(Window {
        realm: vm.current_realm(),
        global,
        prototypes,
        constructors,
        platform: Rc::new(platform),
        document: Cell::new(document),
        event: Cell::new(Value::Undefined),
        reporting: Cell::new(false),
    }));
    console::install(vm, world);
    css::install(vm);
}

/// The user went back or forward to another entry of the same document.
pub fn traversed(vm: &mut Vm, world: &Rc<World>, url: Url, state: Option<State>) {
    world.task(vm, |cx| history::traversed(cx, url, state));
}

/// The document is left, or comes back as it was.
pub fn shown(vm: &mut Vm, world: &Rc<World>, is_shown: bool) {
    world.task(vm, |cx| {
        let window = cx.world.window(cx.vm);
        let kind = if is_shown { "pageshow" } else { "pagehide" };
        let values = [("persisted", Value::TRUE)];
        let event = crate::dom::events::create(cx, "PageTransitionEvent", kind, [false; 3], &values);
        crate::dom::events::dispatch_as(cx, window.global.into(), event, true);
    });
}

/// `window.name` for elements:
/// <https://html.spec.whatwg.org/multipage/nav-history-apis.html#named-access-on-the-window-object>
struct Named;

impl HostClass for Named {
    fn get(&self, vm: &mut Vm, object: ObjectId, key: PropertyKey) -> JsResult<Option<(Value, Flags)>> {
        if vm.is_symbol(key) || matches!(key, PropertyKey::Index(_)) {
            return Ok(None);
        }
        let Some(world) = world_of(vm) else { return Ok(None) };
        let name = vm.key_name(key).to_string();
        let root = world.window(vm).document.get();
        let found: Vec<NodeId> = {
            let Ok(document) = world.document.try_borrow() else { return Ok(None) };
            let is_named = |n: &NodeId| {
                document.element(*n).is_some_and(|e| {
                    let has_name = matches!(e.name.as_str(), "embed" | "form" | "img" | "object")
                        && e.namespace == Namespace::Html;
                    e.attr("id") == Some(&name) || (has_name && e.attr("name") == Some(&name))
                })
            };
            document.descendants(root).filter(is_named).collect()
        };
        if name.is_empty() || found.is_empty() {
            return Ok(None);
        }
        if let Some(parent) = vm.prototype(object)
            && vm.has_property(parent, key)?
        {
            return Ok(None);
        }
        let mut cx = Cx::new(vm, &world);
        let value = match found[..] {
            [one] => cx.wrap(one)?,
            _ => crate::dom::collection::live(&mut cx, "HTMLCollection", root, false, move |document, n| {
                document
                    .element(n)
                    .is_some_and(|e| e.attr("id") == Some(&name) || e.attr("name") == Some(&name))
            })?,
        };
        Ok(Some((value, Flags::HIDDEN)))
    }
}

/// An attribute that scripts may replace with a value of their own.
macro_rules! replaceable {
    ($name:literal, $get:expr) => {
        Attr($name, $get, |cx| {
            let (global, value) = (cx.vm.global(), cx.arg(0));
            cx.put(global, $name, value);
            Ok(Value::Undefined)
        })
    };
}

fn this_window(cx: &mut Cx) -> JsResult {
    Ok(cx.vm.global_this().into())
}

fn document(cx: &Cx) -> NodeId {
    cx.world.window(cx.vm).document.get()
}

fn page_offset(cx: &mut Cx, axis: usize) -> JsResult {
    Ok(cx.world.embedder.scroll()[axis].into())
}

fn view_size(cx: &mut Cx, axis: usize) -> JsResult {
    Ok(cx.world.embedder.viewport()[axis].into())
}

pub const WINDOW: Interface = interface("Window")
    .extends("EventTarget")
    .members(&[
        Get("window", this_window),
        replaceable!("self", this_window),
        replaceable!("frames", this_window),
        replaceable!("parent", this_window),
        Get("top", this_window),
        Attr(
            "opener",
            |_| Ok(Value::Null),
            |cx| {
                let (global, value) = (cx.vm.global(), cx.arg(0));
                cx.put(global, "opener", value);
                Ok(Value::Undefined)
            },
        ),
        Get("frameElement", |_| Ok(Value::Null)),
        replaceable!("length", |_| Ok(0.0.into())),
        Get("document", |cx| {
            let document = document(cx);
            cx.wrap(document)
        }),
        Attr(
            "name",
            |cx| cx.cached("name", |cx| cx.new_string("")),
            |cx| {
                let name = cx.string(0)?;
                let name = cx.vm.new_string(&name);
                cx.set_cached("name", name);
                Ok(Value::Undefined)
            },
        ),
        Attr(
            "status",
            |cx| cx.cached("status", |cx| cx.new_string("")),
            |cx| {
                let text = cx.string(0)?;
                let text = cx.vm.new_string(&text);
                cx.set_cached("status", text);
                Ok(Value::Undefined)
            },
        ),
        Attr(
            "location",
            |cx| {
                let window = cx.world.window(cx.vm);
                location::object(cx, &window)
            },
            |cx| {
                let address = cx.string(0)?;
                let window = cx.world.window(cx.vm);
                location::go(cx, &window, &address, false)
            },
        ),
        Get("history", |cx| cx.cached("history", |cx| cx.create("History", ()))),
        Get("customElements", custom_elements::registry),
        Get("navigator", |cx| cx.cached("navigator", |cx| cx.create("Navigator", ()))),
        Get("clientInformation", |cx| cx.cached("navigator", |cx| cx.create("Navigator", ()))),
        replaceable!("screen", |cx| cx.cached("screen", |cx| cx.create("Screen", ()))),
        replaceable!("performance", |cx| cx.cached("performance", |cx| cx.create("Performance", ()))),
        Get("crypto", |cx| cx.cached("crypto", |cx| cx.create("Crypto", ()))),
        Get("localStorage", |cx| storage::area(cx, false)),
        Get("sessionStorage", |cx| storage::area(cx, true)),
        Get("closed", |_| Ok(Value::FALSE)),
        replaceable!("origin", |cx| {
            let url = cx.world.info(document(cx)).url.borrow().clone();
            cx.new_string(&url.origin().ascii_serialization())
        }),
        Get("isSecureContext", |cx| {
            let url = cx.world.info(document(cx)).url.borrow().clone();
            let is_local = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
                || url.host_str().is_some_and(|h| h.ends_with(".localhost"));
            Ok((matches!(url.scheme(), "https" | "file") || is_local).into())
        }),
        Get("crossOriginIsolated", |_| Ok(Value::FALSE)),
        Get("originAgentCluster", |_| Ok(Value::FALSE)),
        replaceable!("event", |cx| Ok(cx.world.window(cx.vm).event.get())),
        // Views
        replaceable!("innerWidth", |cx| view_size(cx, 0)),
        replaceable!("innerHeight", |cx| view_size(cx, 1)),
        replaceable!("outerWidth", |cx| view_size(cx, 0)),
        replaceable!("outerHeight", |cx| view_size(cx, 1)),
        replaceable!("scrollX", |cx| page_offset(cx, 0)),
        replaceable!("scrollY", |cx| page_offset(cx, 1)),
        replaceable!("pageXOffset", |cx| page_offset(cx, 0)),
        replaceable!("pageYOffset", |cx| page_offset(cx, 1)),
        replaceable!("screenX", |_| Ok(0.0.into())),
        replaceable!("screenY", |_| Ok(0.0.into())),
        replaceable!("screenLeft", |_| Ok(0.0.into())),
        replaceable!("screenTop", |_| Ok(0.0.into())),
        replaceable!("devicePixelRatio", |cx| Ok(cx.world.embedder.device_pixel_ratio().into())),
        Method("scroll", 0, |cx| view::scroll_page(cx, false)),
        Method("scrollTo", 0, |cx| view::scroll_page(cx, false)),
        Method("scrollBy", 0, |cx| view::scroll_page(cx, true)),
        Method("matchMedia", 1, media::match_media),
        Method("getComputedStyle", 1, declaration::computed_style),
        Method("getSelection", 0, |cx| {
            let node = document(cx);
            cx.this = cx.wrap(node)?;
            cx.cached("selection", |cx| range::new_selection(cx, node))
        }),
        Method("moveTo", 0, |_| Ok(Value::Undefined)),
        Method("moveBy", 0, |_| Ok(Value::Undefined)),
        Method("resizeTo", 0, |_| Ok(Value::Undefined)),
        Method("resizeBy", 0, |_| Ok(Value::Undefined)),
        // Timers
        Method("setTimeout", 1, timers::set_timeout),
        Method("setInterval", 1, timers::set_interval),
        Method("clearTimeout", 0, timers::clear),
        Method("clearInterval", 0, timers::clear),
        Method("requestAnimationFrame", 1, timers::request_frame),
        Method("cancelAnimationFrame", 1, timers::cancel_frame),
        Method("requestIdleCallback", 1, timers::request_idle),
        Method("cancelIdleCallback", 1, timers::clear),
        Method("queueMicrotask", 1, |cx| {
            let callback = cx.function(0)?;
            let run = cx.vm.new_function_from("", 1, |vm, call| {
                let callback = call.arg(vm, 0);
                if let Some(world) = world_of(vm) {
                    let mut cx = Cx::new(vm, &world);
                    cx.call_back(callback, Value::Undefined, &[]);
                }
                Ok(Value::Undefined)
            });
            cx.vm.queue_job(run.into(), vec![callback]);
            Ok(Value::Undefined)
        }),
        Method("structuredClone", 1, messaging::structured_clone),
        Method("postMessage", 1, messaging::post_to_window),
        Method("reportError", 1, |cx| {
            let error = cx.arg(0);
            cx.report(error);
            Ok(Value::Undefined)
        }),
        Method("atob", 1, encoding::atob),
        Method("btoa", 1, encoding::btoa),
        Member::Async("fetch", 1, fetch::fetch),
        // Prompts and the window itself
        Method("alert", 0, |cx| {
            let text = cx.string_or(0, "")?;
            cx.world.embedder.alert(&text);
            Ok(Value::Undefined)
        }),
        Method("confirm", 0, |cx| {
            let text = cx.string_or(0, "")?;
            Ok(cx.world.embedder.confirm(&text).into())
        }),
        Method("prompt", 0, |_| Ok(Value::Null)),
        Method("print", 0, |_| Ok(Value::Undefined)),
        Method("open", 0, |cx| {
            let address = cx.string_or(0, "")?;
            if !address.is_empty() {
                let window = cx.world.window(cx.vm);
                location::go(cx, &window, &address, false)?;
            }
            Ok(Value::Null)
        }),
        Method("close", 0, |_| Ok(Value::Undefined)),
        Method("stop", 0, |_| Ok(Value::Undefined)),
        Method("focus", 0, |_| Ok(Value::Undefined)),
        Method("blur", 0, |_| Ok(Value::Undefined)),
        Method("captureEvents", 0, |_| Ok(Value::Undefined)),
        Method("releaseEvents", 0, |_| Ok(Value::Undefined)),
        Get("external", |cx| cx.cached("external", |cx| Ok(cx.vm.new_object().into()))),
        replaceable!("locationbar", bar),
        replaceable!("menubar", bar),
        replaceable!("personalbar", bar),
        replaceable!("scrollbars", bar),
        replaceable!("statusbar", bar),
        replaceable!("toolbar", bar),
    ])
    .mixins(&[handlers::GLOBAL_HANDLERS, handlers::WINDOW_HANDLERS]);

fn bar(cx: &mut Cx) -> JsResult {
    cx.cached("bar", |cx| {
        let bar = cx.vm.new_object();
        cx.put(bar, "visible", Value::TRUE);
        Ok(bar.into())
    })
}

/// The element that stands for the viewport when a page is scrolled.
pub fn scrolls_page(cx: &Cx, node: NodeId) -> bool {
    let document = cx.world.document.borrow();
    let owner = document.owner(node);
    let is_quirky = document.kind(node).mode == spook_dom::Mode::Quirks;
    let root =
        if is_quirky { body(&document, owner) } else { crate::dom::document::root_element(&document, owner) };
    root == Some(node)
}
