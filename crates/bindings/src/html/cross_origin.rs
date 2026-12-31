//! What pages may do with windows of other origins:
//! <https://html.spec.whatwg.org/multipage/nav-history-apis.html#the-windowproxy-exotic-object>

use super::messaging;
use super::navigable::{self, Navigable};
use super::tabs::{self, Errand, TabFrame};
use crate::webidl::{Cx, Op, world_of};
use spook_js::{Flags, HostClass, HostData, JsResult, ObjectId, PropertyKey, Tracer, Value, Vm};
use std::cell::OnceCell;
use std::rc::Rc;

/// The object that scripts have for a window, whatever document it shows.
#[derive(Clone)]
struct WindowProxy(Place);

/// Filled once the navigable is made, which knows its proxy.
type Place = Rc<OnceCell<Rc<Navigable>>>;

pub fn new_proxy(vm: &mut Vm) -> (ObjectId, Place) {
    let proxy = WindowProxy(Place::default());
    let object = vm.new_host_object(Some(Rc::new(proxy.clone())), 0, Some(Rc::new(proxy.clone())), None);
    vm.set_prototype(object, None);
    (object, proxy.0)
}

impl HostData for WindowProxy {
    /// Keeps the window that it stands for.
    fn trace(&self, tracer: &mut Tracer) {
        if let Some(window) = self.navigable().and_then(|n| n.window()) {
            tracer.object(window.global);
        }
    }
}

/// A `Location` of another origin.
struct Elsewhere(Rc<Navigable>);

impl HostData for Elsewhere {}

const WINDOW_NAMES: [&str; 13] = [
    "window",
    "self",
    "location",
    "close",
    "closed",
    "focus",
    "blur",
    "frames",
    "length",
    "top",
    "opener",
    "parent",
    "postMessage",
];

/// Those that are read by a function, with its name and what it does.
const WINDOW_GETTERS: [(&str, &str, Op); 9] = [
    ("window", "get window", |cx| read_from_this(cx, "window")),
    ("self", "get self", |cx| read_from_this(cx, "self")),
    ("location", "get location", |cx| read_from_this(cx, "location")),
    ("closed", "get closed", |cx| read_from_this(cx, "closed")),
    ("frames", "get frames", |cx| read_from_this(cx, "frames")),
    ("length", "get length", |cx| read_from_this(cx, "length")),
    ("top", "get top", |cx| read_from_this(cx, "top")),
    ("opener", "get opener", |cx| read_from_this(cx, "opener")),
    ("parent", "get parent", |cx| read_from_this(cx, "parent")),
];

/// Reads a property of the window that a getter was called on.
fn read_from_this(cx: &mut Cx, name: &str) -> JsResult {
    let window = match navigable_of(cx, cx.this) {
        Some(navigable) => navigable.value(cx),
        None => return cx.type_error("Illegal invocation"),
    };
    let key = cx.vm.key(name);
    cx.vm.get_value(window, key)
}

/// `location = address`, for a window that this may not look into.
fn set_location(cx: &mut Cx) -> JsResult {
    match navigable_of(cx, cx.this) {
        Some(navigable) => go(cx, &navigable, cx.arg(0), false).map(|()| Value::Undefined),
        None => cx.type_error("Illegal invocation"),
    }
}

fn denied<T>(cx: &mut Cx) -> JsResult<T> {
    cx.throw("SecurityError", "The page may not look into a window of another origin")
}

/// Names that have to look like they are not there, so that promises and
/// others can handle the object.
fn is_harmless(vm: &mut Vm, key: PropertyKey) -> bool {
    let symbols = [vm.symbol_to_string_tag(), vm.symbol_has_instance(), vm.symbol_is_concat_spreadable()];
    symbols.contains(&key) || key == vm.key("then")
}

/// A function of the running script's own realm, always the same one.
fn function(cx: &mut Cx, target: ObjectId, name: &'static str, length: u32, op: Op) -> Value {
    let window = cx.window();
    let known = window.elsewhere.borrow().iter().find(|(of, n, _)| *of == target && *n == name).map(|f| f.2);
    if let Some(known) = known {
        return known;
    }
    let made = cx.vm.new_function_from(name, length, move |vm, call| {
        let Some(world) = world_of(vm) else { return Ok(Value::Undefined) };
        let mut cx = Cx::new(vm, &world);
        cx.this = call.this();
        cx.call = Some(*call);
        op(&mut cx)
    });
    window.elsewhere.borrow_mut().push((target, name, made.into()));
    made.into()
}

impl WindowProxy {
    fn navigable(&self) -> Option<Rc<Navigable>> {
        self.0.get().cloned()
    }

    fn read(cx: &mut Cx, navigable: &Rc<Navigable>, name: &str) -> JsResult<Option<Value>> {
        let nothing: Op = |_| Ok(Value::Undefined);
        let proxy = navigable.proxy;
        Ok(Some(match name {
            "window" | "self" | "frames" => proxy.into(),
            "parent" | "top" if let Some(spot) = &navigable.tab => {
                let around = if name == "top" { TabFrame::page(spot.tab.clone()) } else { spot.parent() };
                match spot.is_gone() {
                    true => Value::Null,
                    false => tabs::navigable(cx.vm, &cx.world.clone(), &around).proxy.into(),
                }
            }
            "parent" => parent(cx, navigable),
            "top" => top(cx, navigable),
            "opener" => {
                let opener = navigable.opener.borrow().clone();
                opener.map_or(Value::Null, |opener| opener.value(cx))
            }
            "closed" => navigable.is_gone().into(),
            "length" => (cx.world.listed_children(navigable).len() as f64).into(),
            "location" => location(cx, navigable),
            "postMessage" => function(cx, proxy, "postMessage", 1, messaging::post_to_window),
            "close" => function(cx, proxy, "close", 0, close),
            "focus" => function(cx, proxy, "focus", 0, focus),
            "blur" => function(cx, proxy, "blur", 0, nothing),
            _ => return Ok(navigable::child(cx, navigable, name).map(|child| child.value(cx))),
        }))
    }
}

pub fn parent(cx: &Cx, navigable: &Rc<Navigable>) -> Value {
    if navigable.is_closed.get() {
        return Value::Null;
    }
    navigable.parent.as_ref().unwrap_or(navigable).value(cx)
}

pub fn top(cx: &Cx, navigable: &Rc<Navigable>) -> Value {
    if navigable.is_closed.get() { Value::Null } else { navigable.top().value(cx) }
}

/// Shows the tab that a window is in, as the user asked a service worker for it.
pub fn bring_forward(cx: &mut Cx, navigable: &Rc<Navigable>) {
    super::focus::focus_window(cx, navigable);
    if let Some(tab) = cx.world.embedder.own_tab() {
        tab.send(Errand::Focus);
    }
}

/// `window.focus()`, for frames and for tabs that scripts opened.
pub fn focus(cx: &mut Cx) -> JsResult {
    let navigable = navigable_of(cx, cx.this);
    if let Some(navigable) = navigable.as_ref().filter(|navigable| navigable.tab.is_none()) {
        super::focus::focus_window(cx, navigable);
    }
    let spot = navigable.and_then(|navigable| navigable.tab.clone());
    if let Some(spot) = spot.filter(|_| cx.window().user.is_active()) {
        spot.tab.send(Errand::Focus);
    }
    Ok(Value::Undefined)
}

/// `window.close()`, for windows that scripts opened.
pub fn close(cx: &mut Cx) -> JsResult {
    let navigable = navigable_of(cx, cx.this);
    let tab = navigable.as_ref().and_then(|navigable| match &navigable.tab {
        None if Rc::ptr_eq(navigable, &cx.world.main()) => cx.world.embedder.own_tab(),
        spot => spot.clone().filter(TabFrame::is_page).map(|spot| spot.tab),
    });
    if let Some(tab) = tab.filter(|tab| tab.is_from_script()) {
        tab.send(Errand::Close);
    } else if let Some(navigable) = navigable
        && navigable.tab.is_none()
        && navigable.is_top()
        && !Rc::ptr_eq(&navigable, &cx.world.main())
        && navigable::may_navigate(&cx.window(), &navigable, None)
    {
        navigable.is_closing.set(true);
        // The running script may be its own.
        cx.world.clone().queue_for(None, Vec::new(), move |cx, _| {
            if crate::window::may_leave(cx, &navigable) {
                navigable::close(cx, &navigable);
            } else {
                navigable.is_closing.set(false);
            }
        });
    }
    Ok(Value::Undefined)
}

/// The window that an object stands for, whether or not the script may look
/// into it.
pub fn navigable_of(cx: &Cx, value: Value) -> Option<Rc<Navigable>> {
    let object = match value {
        Value::Object(object) => object,
        _ => return Some(cx.window().navigable.clone()),
    };
    let known = proxied(cx.vm, object);
    known.or_else(|| Some(cx.world.window_by(cx.vm, object)?.navigable.clone()))
}

/// What a proxy stands for.
pub fn proxied(vm: &Vm, object: ObjectId) -> Option<Rc<Navigable>> {
    vm.host_object_data::<WindowProxy>(object.into())?.navigable()
}

fn location(cx: &mut Cx, navigable: &Rc<Navigable>) -> Value {
    let window = cx.window();
    let proxy = navigable.proxy;
    let known =
        window.elsewhere.borrow().iter().find(|(of, n, _)| *of == proxy && *n == "location").map(|f| f.2);
    known.unwrap_or_else(|| {
        let elsewhere = Rc::new(Elsewhere(navigable.clone()));
        let object = cx.vm.new_host_object(Some(elsewhere.clone()), 0, Some(elsewhere), None);
        cx.vm.set_prototype(object, None);
        window.elsewhere.borrow_mut().push((proxy, "location", object.into()));
        object.into()
    })
}

fn go(cx: &mut Cx, navigable: &Rc<Navigable>, address: Value, replace: bool) -> JsResult<()> {
    let address = cx.text(address)?;
    let Some(url) = cx.world.resolve(cx.entry().document.get(), &address) else {
        return cx.throw("SyntaxError", &format!("'{address}' is not a valid address"));
    };
    navigable::navigate_or_throw(cx, navigable, url, replace)
}

/// Goes to an address, for functions of a location that this may not look into.
fn go_from_this(cx: &mut Cx, replace: bool) -> JsResult {
    let target = cx.vm.host_object_data::<Elsewhere>(cx.this).map(|elsewhere| elsewhere.0.clone());
    match target {
        Some(target) => go(cx, &target, cx.arg(0), replace).map(|()| Value::Undefined),
        None => cx.type_error("Illegal invocation"),
    }
}

const READABLE: Flags = Flags::CONFIGURABLE;

impl HostClass for WindowProxy {
    fn is_fixed(&self) -> bool {
        true
    }

    fn stands_for(&self, vm: &mut Vm, _: ObjectId) -> Option<ObjectId> {
        let window = self.navigable()?.window()?;
        let world = world_of(vm)?;
        let own = world.window(vm);
        (Rc::ptr_eq(&own, &window) || own.origin == window.origin).then_some(window.global)
    }

    fn get(&self, vm: &mut Vm, _: ObjectId, key: PropertyKey) -> JsResult<Option<(Value, Flags)>> {
        let (Some(world), Some(navigable)) = (world_of(vm), self.navigable()) else { return Ok(None) };
        let mut cx = Cx::new(vm, &world);
        if let PropertyKey::Index(index) = key {
            return match cx.world.listed_children(&navigable).get(index as usize) {
                Some(child) => Ok(Some((child.value(&cx), READABLE))),
                None => denied(&mut cx),
            };
        }
        if !cx.vm.is_symbol(key) {
            let name = cx.vm.key_name(key).to_string();
            if let Some(value) = Self::read(&mut cx, &navigable, &name)? {
                return Ok(Some((value, READABLE)));
            }
        }
        if is_harmless(cx.vm, key) {
            return Ok(Some((Value::Undefined, READABLE)));
        }
        denied(&mut cx)
    }

    fn accessors(&self, vm: &mut Vm, _: ObjectId, key: PropertyKey) -> Option<[Value; 2]> {
        let (world, proxy) = (world_of(vm)?, self.navigable()?.proxy);
        let mut cx = Cx::new(vm, &world);
        let (own, name, get) = WINDOW_GETTERS.into_iter().find(|(name, ..)| cx.vm.key(name) == key)?;
        let get = function(&mut cx, proxy, name, 0, get);
        let set = match own {
            "location" => function(&mut cx, proxy, "set location", 1, set_location),
            _ => Value::Undefined,
        };
        Some([get, set])
    }

    fn set(&self, vm: &mut Vm, _: ObjectId, key: PropertyKey, value: Value) -> JsResult<Option<bool>> {
        let (Some(world), Some(navigable)) = (world_of(vm), self.navigable()) else { return Ok(None) };
        let mut cx = Cx::new(vm, &world);
        if key != cx.vm.key("location") {
            return denied(&mut cx);
        }
        go(&mut cx, &navigable, value, false)?;
        Ok(Some(true))
    }

    fn delete(&self, vm: &mut Vm, _: ObjectId, _: PropertyKey) -> JsResult<Option<bool>> {
        let Some(world) = world_of(vm) else { return Ok(None) };
        denied(&mut Cx::new(vm, &world))
    }

    fn keys(&self, vm: &mut Vm, _: ObjectId) -> JsResult<Vec<PropertyKey>> {
        let (Some(world), Some(navigable)) = (world_of(vm), self.navigable()) else { return Ok(Vec::new()) };
        let mut keys: Vec<_> =
            (0..world.listed_children(&navigable).len() as u32).map(PropertyKey::Index).collect();
        keys.extend(WINDOW_NAMES.iter().chain(&["then"]).map(|name| vm.key(name)));
        keys.extend([vm.symbol_to_string_tag(), vm.symbol_has_instance(), vm.symbol_is_concat_spreadable()]);
        Ok(keys)
    }
}

impl HostClass for Elsewhere {
    fn is_fixed(&self) -> bool {
        true
    }

    fn get(&self, vm: &mut Vm, object: ObjectId, key: PropertyKey) -> JsResult<Option<(Value, Flags)>> {
        let Some(world) = world_of(vm) else { return Ok(None) };
        let mut cx = Cx::new(vm, &world);
        if key == cx.vm.key("replace") {
            let replace = function(&mut cx, object, "replace", 1, |cx| go_from_this(cx, true));
            return Ok(Some((replace, READABLE)));
        }
        if is_harmless(cx.vm, key) {
            return Ok(Some((Value::Undefined, READABLE)));
        }
        denied(&mut cx)
    }

    fn accessors(&self, vm: &mut Vm, object: ObjectId, key: PropertyKey) -> Option<[Value; 2]> {
        let world = world_of(vm)?;
        let mut cx = Cx::new(vm, &world);
        // Nobody can read where it is.
        (key == cx.vm.key("href")).then(|| {
            [Value::Undefined, function(&mut cx, object, "set href", 1, |cx| go_from_this(cx, false))]
        })
    }

    fn set(&self, vm: &mut Vm, _: ObjectId, key: PropertyKey, value: Value) -> JsResult<Option<bool>> {
        let Some(world) = world_of(vm) else { return Ok(None) };
        let mut cx = Cx::new(vm, &world);
        if key != cx.vm.key("href") {
            return denied(&mut cx);
        }
        go(&mut cx, &self.0, value, false)?;
        Ok(Some(true))
    }

    fn delete(&self, vm: &mut Vm, _: ObjectId, _: PropertyKey) -> JsResult<Option<bool>> {
        let Some(world) = world_of(vm) else { return Ok(None) };
        denied(&mut Cx::new(vm, &world))
    }

    fn keys(&self, vm: &mut Vm, _: ObjectId) -> JsResult<Vec<PropertyKey>> {
        let mut keys: Vec<_> = ["href", "replace", "then"].iter().map(|name| vm.key(name)).collect();
        keys.extend([vm.symbol_to_string_tag(), vm.symbol_has_instance(), vm.symbol_is_concat_spreadable()]);
        Ok(keys)
    }
}
