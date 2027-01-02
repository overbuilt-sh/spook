//! What the user shares of the screen: <https://w3c.github.io/mediacapture-screen-share/>

use super::constraints::{self, Constraints, Settings, Word};
use super::track::{self, Track, overconstrained, text};
use super::{is_allowed, stream};
use crate::crypto::random_uuid;
use crate::html::user_activation;
use crate::jobs;
use crate::streams::{new_promise, reject, resolve};
use crate::webidl::Cx;
use spook_js::{JsResult, Value};
use spook_media::{LiveSource, Shared, Sharing, Squeezer, Unshared};
use spook_net::policies::Feature;
use std::cell::RefCell;
use std::rc::Rc;

/// How many pictures come in a second at most.
const RATE: f64 = 30.0;

/// What is shared, as all tracks of it know it.
pub struct Display {
    id: String,
    shared: Shared,
    squeezer: Squeezer,
    pub settings: RefCell<Settings>,
}

/// All settings that there can be: as large as it is or as wanted, in its shape.
fn ways(id: &str, shared: Shared, wanted: &Constraints) -> Vec<Settings> {
    let [width, height] = shared.size.map(f64::from);
    let mut sizes = vec![[width, height]];
    let fits = |side: &f64, most: f64| *side >= 1.0 && *side < most;
    let widths = wanted.numbers("width").into_iter().filter(|it| fits(it, width));
    sizes.extend(widths.map(|it| [it, (it * height / width).round().max(1.0)]));
    let heights = wanted.numbers("height").into_iter().filter(|it| fits(it, height));
    sizes.extend(heights.map(|it| [(it * width / height).round().max(1.0), it]));
    let rates = wanted.numbers("frameRate").into_iter().filter(|rate| *rate > 0.0 && *rate < RATE);
    let rates: Vec<f64> = std::iter::once(RATE).chain(rates).collect();
    let way = |[width, height]: [f64; 2], rate: f64| {
        vec![
            ("deviceId", text(id)),
            ("width", Word::Number(width)),
            ("height", Word::Number(height)),
            ("aspectRatio", Word::Number(width / height)),
            ("frameRate", Word::Number(rate)),
            ("resizeMode", text(if [width, height] == sizes[0] { "none" } else { "crop-and-scale" })),
            ("displaySurface", text(if shared.is_window { "window" } else { "monitor" })),
            ("logicalSurface", Word::Flag(false)),
            ("cursor", text("always")),
        ]
    };
    sizes.iter().flat_map(|size| rates.iter().map(|rate| way(*size, *rate))).collect()
}

fn choose(id: &str, shared: Shared, wanted: &Constraints) -> Result<Settings, &'static str> {
    Ok(wanted.select(true, ways(id, shared, wanted), |way| way)?.unwrap_or_default())
}

fn number(settings: &Settings, name: &str) -> f64 {
    if let Some(Word::Number(number)) = constraints::get(settings, name) { *number } else { 1.0 }
}

fn size(settings: &Settings) -> [u32; 2] {
    ["width", "height"].map(|name| number(settings, name) as u32)
}

impl Display {
    pub fn label(&self) -> &'static str {
        if self.shared.is_window { "Window" } else { "Screen" }
    }

    pub fn capabilities(&self, cx: &mut Cx) -> Value {
        let object = cx.vm.new_object();
        cx.hold(&[object.into()]);
        let full = ways(&self.id, self.shared, &Constraints::default()).swap_remove(0);
        for (name, word) in full {
            let value = match &word {
                Word::Number(most) => {
                    let least = match name {
                        "frameRate" => 0.0,
                        "aspectRatio" => *most,
                        _ => 1.0,
                    };
                    let range = cx.vm.new_object();
                    cx.hold(&[range.into()]);
                    cx.put(range, "max", (*most).into());
                    cx.put(range, "min", least.into());
                    range.into()
                }
                Word::Text(_) if matches!(name, "cursor" | "resizeMode") => {
                    let mut words = vec![word.value(cx)];
                    if name == "resizeMode" {
                        cx.hold(&words);
                        words.push(cx.vm.new_string("crop-and-scale"));
                    }
                    cx.vm.new_array(words).into()
                }
                _ => word.value(cx),
            };
            cx.put(object, name, value);
        }
        object.into()
    }

    pub fn apply(&self, cx: &mut Cx, promise: Value, track: &Track, wanted: Constraints) {
        match choose(&self.id, self.shared, &wanted) {
            Ok(settings) => {
                self.squeezer.set(size(&settings), number(&settings, "frameRate"));
                self.settings.replace(settings);
                track.constraints.replace(wanted);
                resolve(cx, promise, Value::Undefined);
            }
            Err(name) => {
                let error = overconstrained(cx, name);
                reject(cx, promise, error);
            }
        }
    }
}

/// Words that say what the picker should offer. That of the system offers what it does.
const HINTS: [(&str, &[&str]); 6] = [
    ("audioSelection", &["preferred"]),
    ("monitorTypeSurfaces", &["include", "exclude"]),
    ("selfBrowserSurface", &["include", "exclude"]),
    ("surfaceSwitching", &["include", "exclude"]),
    ("systemAudio", &["include", "exclude"]),
    ("windowAudio", &["system", "window", "exclude"]),
];

/// <https://w3c.github.io/mediacapture-screen-share/#dom-mediadevices-getdisplaymedia>
pub fn get_display_media(cx: &mut Cx) -> JsResult {
    let options = cx.dict(0)?;
    let mut read = |cx: &mut Cx, name: &str, usual: bool| {
        Ok(match cx.member(options, name)? {
            Some(value @ (Value::Object(_) | Value::Null)) => Some(Constraints::read(cx, value)?),
            Some(value) if !cx.vm.to_boolean(value) => None,
            None if !usual => None,
            _ => Some(Constraints::default()),
        })
    };
    let sound = read(cx, "audio", false)?;
    let pictures = read(cx, "video", true)?;
    for (name, words) in HINTS {
        if let Some(value) = cx.member(options, name)?
            && !words.contains(&cx.text(value)?.as_str())
        {
            return cx.type_error(&format!("This is not something that {name} can be"));
        }
    }
    let Some(wanted) = pictures else { return cx.type_error("There is nothing to share without pictures") };
    if wanted.is_strict() || sound.is_some_and(|sound| sound.is_strict()) {
        return cx.type_error("What is shared cannot have to be like something");
    }
    let window = cx.window();
    if window.is_closed.get() || !window.user.is_active() {
        return cx.throw("InvalidStateError", "This needs a click or key of the user");
    }
    if window.is_hidden() || !cx.world.embedder.has_focus() {
        return cx.throw("InvalidStateError", "The user is somewhere else");
    }
    if !is_allowed(cx, Feature::DISPLAY_CAPTURE) {
        return cx.throw("NotAllowedError", "The page around this one does not want this");
    }
    // One click is good for one question.
    user_activation::use_up(&cx.world);
    let promise = new_promise(cx);
    let source = LiveSource::new();
    let own = source.clone();
    let answer = jobs::expect(cx, vec![promise], move |cx, values, result: Result<Shared, Unshared>| {
        let error = match result {
            Ok(shared) => match hand_over(cx, shared, own, wanted) {
                Ok(result) => return crate::fetch::body::settle(cx, values[0], result),
                Err(name) => overconstrained(cx, name),
            },
            Err(Unshared::Refused) => cx.new_exception("NotAllowedError", "The user does not want this"),
            Err(Unshared::Impossible) => {
                cx.new_exception("NotSupportedError", "Nothing can be shared on this system")
            }
            Err(Unshared::Failed(why)) => cx.new_exception("NotReadableError", &why),
        };
        reject(cx, values[0], error);
    });
    cx.world.embedder.share_screen(Sharing { source, answer: Box::new(answer) });
    Ok(promise)
}

fn hand_over(
    cx: &mut Cx,
    shared: Shared,
    source: std::sync::Arc<LiveSource>,
    wanted: Constraints,
) -> Result<JsResult, &'static str> {
    let id = random_uuid().unwrap_or_default();
    let settings = choose(&id, shared, &wanted)?;
    let (squeezer, source) = Squeezer::new(source, size(&settings), number(&settings, "frameRate"));
    let display = Display { id, shared, squeezer, settings: RefCell::new(settings) };
    cx.world.tracks.has_recorded.set(true);
    // The user did something for the page.
    let window = cx.window();
    user_activation::notify(cx, &window);
    Ok(track::make_of_display(cx, source, Rc::new(display), wanted).and_then(|track| {
        cx.hold(&[track]);
        stream::make(cx, track.as_object().into_iter().collect())
    }))
}
