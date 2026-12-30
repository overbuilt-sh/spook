//! `document.fonts`, and `fonts` in workers: <https://drafts.csswg.org/css-font-loading/>

use crate::dom::events;
use crate::embedder::{Credentials, Destination, FontState, Mode, Request};
use crate::html::policy;
use crate::webidl::Member::{Async, AsyncGet, Attr, Get, Handler, Method, SetLike};
use crate::webidl::{Cx, Interface, State, interface};
use spook_css::font::{FontFace, FontSource};
use spook_css::{FontFamily, FontStyle, font_style, parse_font_face};
use spook_js::{JsResult, ObjectId, Tracer, Value};
use spook_text::{FontData, Fonts};
use std::cell::{Cell, RefCell};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;
use url::Url;

struct Face {
    /// Null if a script made it with something that is not valid.
    rule: RefCell<Option<Rc<FontFace>>>,
    /// Whether a style sheet has it.
    is_connected: bool,
    state: Cell<FontState>,
    loaded: ObjectId,
}

impl State for Face {
    fn trace(&self, tracer: &mut Tracer) {
        tracer.object(self.loaded);
    }
}

struct Set {
    /// Those that scripts added, in this order.
    added: RefCell<Vec<Value>>,
    /// The objects of those in style sheets.
    connected: RefCell<Vec<(Rc<FontFace>, Value)>>,
    /// Those that are on their way, also if they are not in the set.
    loading: RefCell<Vec<Value>>,
    /// Those that came to an end since the set started to load.
    finished: RefCell<Vec<Value>>,
    ready: Cell<Option<ObjectId>>,
    is_ready: Cell<bool>,
    is_loading: Cell<bool>,
}

impl State for Set {
    fn trace(&self, tracer: &mut Tracer) {
        for list in [&self.added, &self.loading, &self.finished] {
            list.borrow().iter().for_each(|face| tracer.value(*face));
        }
        self.connected.borrow().iter().for_each(|(_, face)| tracer.value(*face));
        if let Some(ready) = self.ready.get() {
            tracer.object(ready);
        }
    }
}

/// `document.fonts`, or that of a worker.
pub fn of_document(cx: &mut Cx) -> JsResult {
    cx.cached("fonts", |cx| {
        if cx.world.is_worker() {
            cx.window().watches_fonts.set(true);
        } else if let Some(window) = cx.this_node().ok().and_then(|node| cx.world.window_for(node)) {
            window.watches_fonts.set(true);
        }
        let set = Set {
            added: RefCell::default(),
            connected: RefCell::default(),
            loading: RefCell::default(),
            finished: RefCell::default(),
            ready: Cell::new(None),
            is_ready: Cell::new(false),
            is_loading: Cell::new(false),
        };
        cx.create("FontFaceSet", set)
    })
}

/// The set of this window's document. It is only made if there is a use for it.
fn own_set(cx: &mut Cx) -> JsResult<(Value, Rc<Set>)> {
    let owner = if cx.world.is_worker() {
        cx.vm.global().into()
    } else {
        let document = cx.window().document.get();
        cx.wrap(document)?
    };
    let outer = std::mem::replace(&mut cx.this, owner);
    let set = of_document(cx);
    cx.this = outer;
    let set = set?;
    match cx.state_of::<Set>(set) {
        Some(state) => Ok((set, state)),
        None => cx.type_error("There are no fonts here"),
    }
}

fn known_set(cx: &mut Cx) -> Option<(Value, Rc<Set>)> {
    let owner: Value = if cx.world.is_worker() {
        cx.vm.global().into()
    } else {
        cx.world.wrapper(cx.window().document.get())?.into()
    };
    let platform = cx.world.platform(cx.vm, owner)?;
    let set = platform.cache.borrow().iter().find(|(name, _)| *name == "fonts").map(|(_, set)| *set)?;
    Some((set, cx.state_of::<Set>(set)?))
}

fn new_face(cx: &mut Cx, rule: Option<Rc<FontFace>>, is_connected: bool) -> Face {
    let state = rule.as_ref().map_or(FontState::Failed, |rule| cx.view().font_state(rule));
    let loaded = cx.vm.new_host_promise();
    cx.vm.set_handled(loaded);
    Face { rule: rule.into(), is_connected, state: Cell::new(state), loaded }
}

/// Tells who waits for a font that it does not come.
fn fail(cx: &mut Cx, loaded: ObjectId) {
    let error = cx.new_exception("NetworkError", "The font could not be loaded");
    cx.vm.settle_promise(loaded, Err(error));
}

/// The objects of the fonts in style sheets, in their order.
fn connected(cx: &mut Cx, set: &Set) -> JsResult<Vec<Value>> {
    let rules = cx.view().font_faces();
    let old = set.connected.borrow().clone();
    let mut all = Vec::with_capacity(rules.len());
    for rule in rules {
        let known = old.iter().find(|(known, _)| Rc::ptr_eq(known, &rule) || **known == *rule);
        let object = match known {
            Some((_, object)) => *object,
            None => {
                let face = new_face(cx, Some(rule.clone()), true);
                let (state, loaded) = (face.state.get(), face.loaded);
                let object = cx.create("FontFace", face)?;
                match state {
                    FontState::Loaded => cx.vm.settle_promise(loaded, Ok(object)),
                    FontState::Loading => set.loading.borrow_mut().push(object),
                    FontState::Failed => fail(cx, loaded),
                    FontState::Unloaded => {}
                }
                object
            }
        };
        all.push((rule, object));
    }
    let objects = all.iter().map(|(_, object)| *object).collect();
    *set.connected.borrow_mut() = all;
    Ok(objects)
}

fn members(cx: &mut Cx) -> JsResult<Vec<Value>> {
    let set = cx.state::<Set>()?;
    let mut all = connected(cx, &set)?;
    all.extend(set.added.borrow().iter());
    Ok(all)
}

/// Starts to load a font. Nothing happens if that has been done.
fn start(cx: &mut Cx, object: Value) -> JsResult<()> {
    let Some(face) = cx.state_of::<Face>(object) else { return Ok(()) };
    let rule = face.rule.borrow().clone();
    if let Some(rule) = rule.filter(|_| face.state.get() == FontState::Unloaded) {
        let (_, set) = own_set(cx)?;
        face.state.set(FontState::Loading);
        set.loading.borrow_mut().push(object);
        cx.view().load_font(&rule, None);
        if cx.world.is_worker() {
            fetch(cx, rule, 0);
        }
        cx.world.embedder.wake_after(std::time::Duration::ZERO);
    }
    Ok(())
}

/// Loads a font for a worker from the first of its sources that works, without some that did not. Views do
/// that for pages.
fn fetch(cx: &mut Cx, rule: Rc<FontFace>, skipped: usize) {
    for (index, source) in rule.sources.iter().enumerate().skip(skipped) {
        let url = match source {
            FontSource::Local(name) => {
                let Some(font) = Fonts::local(name) else { continue };
                return cx.view().finish_font(&rule, Some(font));
            }
            FontSource::Url(address) => Url::parse(address),
        };
        let Ok(url) = url else { continue };
        let client = cx.world.info(cx.window().document.get()).client();
        // Fonts of other sites only load if those agree.
        let mut request = Request::get(url, client);
        request.mode = Mode::Cors;
        request.credentials = Credentials::SameOrigin;
        request.destination = Destination::Font;
        request.cause = policy::cause(cx, None);
        let own = rule.clone();
        cx.request(request, Vec::new(), false, move |cx, _, result| {
            let body = result.ok().filter(|response| response.status < 400).map(|response| response.body);
            let unpack = AssertUnwindSafe(|| body.and_then(FontData::unpack));
            match catch_unwind(unpack).unwrap_or(None) {
                Some(font) => cx.view().finish_font(&own, Some(font)),
                None => fetch(cx, own, index + 1),
            }
        });
        return;
    }
    cx.view().finish_font(&rule, None);
}

/// Tells scripts which fonts are there now, and that all are.
pub fn progress(cx: &mut Cx) {
    let Some((object, set)) = known_set(cx) else { return };
    cx.hold(&[object]);
    let view = cx.view();
    // Text can need any of them at any time.
    let mut all: Vec<Value> = set.connected.borrow().iter().map(|(_, face)| *face).collect();
    all.extend(set.added.borrow().iter());
    for object in all {
        let Some(face) = cx.state_of::<Face>(object) else { continue };
        let is_started = |rule: &Rc<FontFace>| view.font_state(rule) != FontState::Unloaded;
        let rule = face.rule.borrow().clone().filter(is_started);
        if let Some(rule) = rule.filter(|_| face.state.get() == FontState::Unloaded) {
            face.state.set(FontState::Loading);
            set.loading.borrow_mut().push(object);
            // Text wants it, and nobody else loads it for a worker.
            if cx.world.is_worker() && view.font_state(&rule) == FontState::Loading {
                fetch(cx, rule, 0);
            }
        }
    }
    let loading = set.loading.take();
    for object in loading {
        let Some(face) = cx.state_of::<Face>(object) else { continue };
        let state = face.rule.borrow().as_ref().map_or(FontState::Failed, |rule| view.font_state(rule));
        match state {
            FontState::Loaded => cx.vm.settle_promise(face.loaded, Ok(object)),
            FontState::Failed => fail(cx, face.loaded),
            FontState::Loading | FontState::Unloaded => {
                set.loading.borrow_mut().push(object);
                continue;
            }
        }
        face.state.set(state);
        set.finished.borrow_mut().push(object);
    }
    let is_parsing = cx.window().scripts.parsing.get();
    let is_busy = !set.loading.borrow().is_empty() || view.is_loading_fonts();
    if is_busy && !set.is_loading.replace(is_busy) {
        if set.is_ready.replace(false) {
            set.ready.set(None);
        }
        events::fire(cx, object, "loading", false, false);
    }
    // Pages often wait for this to measure text, so it has to be asked for.
    let is_wanted = set.is_loading.get() || set.ready.get().is_some() && !set.is_ready.get();
    if is_busy || is_parsing || !is_wanted || view.has_pending_sheets() || !view.has_fonts_for_text() {
        return;
    }
    set.is_ready.set(true);
    if let Some(ready) = set.ready.get() {
        cx.vm.settle_promise(ready, Ok(object));
    }
    if set.is_loading.replace(false) {
        let finished = set.finished.take();
        let failed = |cx: &Cx, face: Value| {
            cx.state_of::<Face>(face).is_some_and(|face| face.state.get() == FontState::Failed)
        };
        let (failed, loaded): (Vec<Value>, Vec<Value>) =
            finished.into_iter().partition(|face| failed(cx, *face));
        if !failed.is_empty() {
            fire(cx, object, "loadingerror", failed);
        }
        fire(cx, object, "loadingdone", loaded);
    }
}

/// Fires an event with fonts, after what waits for the promises of those.
fn fire(cx: &mut Cx, set: Value, kind: &'static str, mut values: Vec<Value>) {
    values.push(set);
    cx.queue(values, move |cx, values| {
        let Some((set, faces)) = values.split_last() else { return };
        let faces = cx.vm.new_array(faces.to_vec());
        let _ = cx.freeze(faces);
        let fields = [("fontfaces", faces.into())];
        let event = events::create(cx, "FontFaceSetLoadEvent", kind, [false; 3], &fields);
        events::dispatch(cx, *set, event);
    });
}

/// The members of the set that a `font` value would use for a text:
/// <https://drafts.csswg.org/css-font-loading/#find-the-matching-font-faces>
fn matching(cx: &mut Cx) -> JsResult<Vec<Value>> {
    let (font, text) = (cx.string(0)?, cx.string_or(1, " ")?);
    let Some(style) = font_style(&font, &|_, _| 0.0) else {
        return cx.throw("SyntaxError", "The font is not valid");
    };
    let mut found = Vec::new();
    let all = members(cx)?;
    for family in style.font_family.iter() {
        let FontFamily::Named(name) = family else { continue };
        let name = name.to_lowercase();
        let mut faces: Vec<(Value, Rc<FontFace>)> = Vec::new();
        for object in &all {
            let rule = cx.state_of::<Face>(*object).and_then(|face| face.rule.borrow().clone());
            faces.extend(rule.filter(|rule| rule.family == name).map(|rule| (*object, rule)));
        }
        let distance = |rule: &FontFace| {
            let [light, heavy] = rule.weight.unwrap_or([400, 400]);
            let weight = style.font_weight;
            let is_upright = |style: FontStyle| style == FontStyle::Normal;
            let is_other = is_upright(rule.style) != is_upright(style.font_style);
            (is_other, weight.clamp(light, heavy.max(light)).abs_diff(weight))
        };
        let nearest = faces.iter().map(|(_, rule)| distance(rule)).min();
        let is_for = |rule: &FontFace| text.chars().any(|c| rule.is_for(c));
        let used = faces.iter().filter(|(_, rule)| Some(distance(rule)) == nearest && is_for(rule));
        found.extend(used.map(|(object, _)| *object));
    }
    Ok(found)
}

/// A promise for the fonts that a script asked for, once all are there.
fn load_all(cx: &mut Cx, faces: Vec<Value>) -> JsResult {
    let mut promises = Vec::new();
    for face in faces {
        start(cx, face)?;
        promises.extend(cx.state_of::<Face>(face).map(|face| Value::Object(face.loaded)));
    }
    let list = cx.vm.new_array(promises).into();
    let (all, promise) = (cx.vm.builtin("Promise.all")?, cx.vm.builtin("Promise")?);
    cx.vm.call(all, promise, &[list])
}

pub const FONT_FACE_SET: Interface = interface("FontFaceSet").everywhere().extends("EventTarget").members(&[
    AsyncGet("ready", |cx| {
        let set = cx.state::<Set>()?;
        // What the script just changed may need more fonts.
        if set.is_ready.get() {
            let view = cx.view();
            if !view.has_fonts_for_text() || view.is_loading_fonts() {
                set.is_ready.set(false);
                set.ready.set(None);
            }
        }
        if let Some(ready) = set.ready.get() {
            return Ok(ready.into());
        }
        let ready = cx.vm.new_host_promise();
        set.ready.set(Some(ready));
        if set.is_ready.get() {
            cx.vm.settle_promise(ready, Ok(cx.this));
        }
        cx.world.embedder.wake_after(std::time::Duration::ZERO);
        Ok(ready.into())
    }),
    Get("status", |cx| {
        let set = cx.state::<Set>()?;
        let is_loading = !set.loading.borrow().is_empty() || cx.view().is_loading_fonts();
        cx.new_string(if is_loading { "loading" } else { "loaded" })
    }),
    Get("size", |cx| Ok(members(cx)?.len().into())),
    Method("has", 1, |cx| {
        let face = cx.arg(0);
        Ok(members(cx)?.contains(&face).into())
    }),
    Method("add", 1, |cx| {
        let (object, set) = (cx.arg(0), cx.state::<Set>()?);
        let Some(face) = cx.state_of::<Face>(object) else { return cx.type_error("This is not a FontFace") };
        if face.is_connected {
            return cx.throw("InvalidModificationError", "The font belongs to a style sheet");
        }
        if !set.added.borrow().contains(&object) {
            set.added.borrow_mut().push(object);
            show(cx, &set);
        }
        Ok(cx.this)
    }),
    Method("delete", 1, |cx| {
        let (object, set) = (cx.arg(0), cx.state::<Set>()?);
        let place = set.added.borrow().iter().position(|face| *face == object);
        if let Some(place) = place {
            set.added.borrow_mut().remove(place);
            show(cx, &set);
        }
        Ok(place.is_some().into())
    }),
    Method("clear", 0, |cx| {
        let set = cx.state::<Set>()?;
        set.added.take();
        show(cx, &set);
        Ok(Value::Undefined)
    }),
    Method("check", 1, |cx| {
        let faces = matching(cx)?;
        let is_there = |face: &Value| {
            cx.state_of::<Face>(*face).is_some_and(|face| {
                let rule = face.rule.borrow().clone();
                rule.is_some_and(|rule| cx.view().font_state(&rule) == FontState::Loaded)
            })
        };
        Ok(faces.iter().all(is_there).into())
    }),
    Async("load", 1, |cx| {
        let faces = matching(cx)?;
        load_all(cx, faces)
    }),
    SetLike(|cx| Ok(members(cx)?.into_iter().map(|face| (face, face)).collect())),
    Handler("onloading"),
    Handler("onloadingdone"),
    Handler("onloadingerror"),
]);

/// Lets text use the fonts that scripts added.
fn show(cx: &mut Cx, set: &Set) {
    let rule = |face: &Value| cx.state_of::<Face>(*face).and_then(|face| face.rule.borrow().clone());
    let rules = set.added.borrow().iter().filter_map(rule).collect();
    cx.view().add_fonts(rules);
}

const DESCRIPTORS: [(&str, &str); 11] = [
    ("style", "font-style"),
    ("weight", "font-weight"),
    ("stretch", "font-stretch"),
    ("unicodeRange", "unicode-range"),
    ("variant", "font-variant"),
    ("featureSettings", "font-feature-settings"),
    ("variationSettings", "font-variation-settings"),
    ("display", "font-display"),
    ("ascentOverride", "ascent-override"),
    ("descentOverride", "descent-override"),
    ("lineGapOverride", "line-gap-override"),
];

/// Reads a rule that is put together from descriptors.
fn parse(cx: &mut Cx, descriptors: &[(String, String)]) -> Option<Rc<FontFace>> {
    let is_whole = |text: &str| !text.contains([';', '{', '}']);
    if !descriptors.iter().all(|(name, text)| name == "font-family" || is_whole(text)) {
        return None;
    }
    let css: String = descriptors.iter().map(|(name, text)| format!("{name}: {text};")).collect();
    let base = cx.world.base_url(cx.window().document.get());
    let face = parse_font_face(&css, &|address| Some(base.join(address).ok()?.to_string()))?;
    // Any that is missing was not valid.
    descriptors
        .iter()
        .all(|(name, _)| face.written.iter().any(|(known, _)| known == name))
        .then(|| face.into())
}

/// A family's name, in quotes if it needs them.
fn shown(name: &str) -> String {
    const GENERIC: &[&str] = &[
        "serif",
        "sans-serif",
        "monospace",
        "cursive",
        "fantasy",
        "system-ui",
        "ui-serif",
        "ui-sans-serif",
        "ui-monospace",
        "ui-rounded",
        "math",
        "emoji",
        "inherit",
        "initial",
        "unset",
        "revert",
        "revert-layer",
        "default",
    ];
    let is_word = |word: &str| {
        !word.is_empty()
            && !word.starts_with(|c: char| c.is_ascii_digit() || c == '-')
            && word.chars().all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
    };
    let is_plain = name.split(' ').all(is_word) && !GENERIC.contains(&name.to_ascii_lowercase().as_str());
    if is_plain { name.to_owned() } else { quoted(name) }
}

fn quoted(name: &str) -> String {
    let mut text = "\"".to_owned();
    for c in name.chars() {
        match c {
            '"' | '\\' => text.extend(['\\', c]),
            '\n' => text.push_str("\\a "),
            _ => text.push(c),
        }
    }
    text + "\""
}

fn read(cx: &mut Cx, name: &str, default: &str) -> JsResult {
    let face = cx.state::<Face>()?;
    let text = face.rule.borrow().as_ref().and_then(|rule| {
        let (_, text) = rule.written.iter().find(|(known, _)| known == name)?;
        Some(text.clone())
    });
    cx.new_string(text.as_deref().unwrap_or(default))
}

fn write(cx: &mut Cx, name: &str, text: String) -> JsResult {
    let face = cx.state::<Face>()?;
    let Some(old) = face.rule.borrow().clone() else { return Ok(Value::Undefined) };
    let mut descriptors = old.written.clone();
    match descriptors.iter_mut().find(|(known, _)| known == name) {
        Some((_, known)) => *known = text,
        None => descriptors.push((name.to_owned(), text)),
    }
    let Some(new) = parse(cx, &descriptors) else {
        return cx.throw("SyntaxError", "The value is not valid");
    };
    cx.view().change_font(&old, &new);
    *face.rule.borrow_mut() = Some(new);
    if let Some((_, set)) = known_set(cx) {
        show(cx, &set);
    }
    Ok(Value::Undefined)
}

macro_rules! descriptor {
    ($attribute:literal, $name:literal, $default:literal) => {
        Attr(
            $attribute,
            |cx| read(cx, $name, $default),
            |cx| {
                let text = cx.string(0)?;
                write(cx, $name, text)
            },
        )
    };
}

pub const FONT_FACE: Interface = interface("FontFace")
    .everywhere()
    .constructor(2, |cx| {
        let family = cx.string(0)?;
        let source = cx.arg(1);
        let data = cx.vm.buffer_source_bytes(source);
        let mut descriptors = vec![("font-family".to_owned(), quoted(&family))];
        descriptors.push(match &data {
            // The data goes in place of what this would load.
            Some(_) => ("src".to_owned(), "local(\"\")".to_owned()),
            None => ("src".to_owned(), cx.text(source)?),
        });
        let options = cx.dict(2)?;
        for (attribute, name) in DESCRIPTORS.into_iter().chain([("sizeAdjust", "size-adjust")]) {
            if let Some(text) = cx.member_string(options, attribute)? {
                descriptors.push((name.to_owned(), text));
            }
        }
        let rule = parse(cx, &descriptors);
        let face = new_face(cx, rule.clone(), false);
        let (state, loaded) = (Cell::new(face.state.get()), face.loaded);
        // The same description does not make it the same font.
        face.state.set(if rule.is_some() { FontState::Unloaded } else { state.get() });
        let object = cx.construct(face)?;
        match (rule, data) {
            (None, _) => {
                let error = cx.new_exception("SyntaxError", "The font is not valid");
                cx.vm.settle_promise(loaded, Err(error));
            }
            (Some(rule), Some(data)) => {
                cx.view().load_font(&rule, Some(data));
                let state = cx.view().font_state(&rule);
                if let Some(face) = cx.state_of::<Face>(object) {
                    face.state.set(state);
                }
                let result = match state {
                    FontState::Loaded => Ok(object),
                    _ => Err(cx.new_exception("SyntaxError", "The font is not valid")),
                };
                cx.vm.settle_promise(loaded, result);
            }
            (Some(_), None) => {}
        }
        Ok(object)
    })
    .members(&[
        Attr(
            "family",
            |cx| {
                let face = cx.state::<Face>()?;
                let name = face.rule.borrow().as_ref().map(|rule| shown(&rule.name));
                cx.new_string(&name.unwrap_or_default())
            },
            |cx| {
                let family = quoted(&cx.string(0)?);
                write(cx, "font-family", family)
            },
        ),
        descriptor!("style", "font-style", "normal"),
        descriptor!("weight", "font-weight", "normal"),
        descriptor!("stretch", "font-stretch", "normal"),
        descriptor!("width", "font-stretch", "normal"),
        descriptor!("unicodeRange", "unicode-range", "U+0-10FFFF"),
        descriptor!("variant", "font-variant", "normal"),
        descriptor!("featureSettings", "font-feature-settings", "normal"),
        descriptor!("variationSettings", "font-variation-settings", "normal"),
        descriptor!("display", "font-display", "auto"),
        descriptor!("ascentOverride", "ascent-override", "normal"),
        descriptor!("descentOverride", "descent-override", "normal"),
        descriptor!("lineGapOverride", "line-gap-override", "normal"),
        descriptor!("sizeAdjust", "size-adjust", "100%"),
        Get("status", |cx| {
            let state = cx.state::<Face>()?.state.get();
            cx.new_string(match state {
                FontState::Unloaded => "unloaded",
                FontState::Loading => "loading",
                FontState::Loaded => "loaded",
                FontState::Failed => "error",
            })
        }),
        AsyncGet("loaded", |cx| Ok(cx.state::<Face>()?.loaded.into())),
        Async("load", 0, |cx| {
            start(cx, cx.this)?;
            Ok(cx.state::<Face>()?.loaded.into())
        }),
    ]);
