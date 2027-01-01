//! What a page may know about the browser:
//! <https://html.spec.whatwg.org/multipage/system-state.html#the-navigator-object>,
//! <https://drafts.csswg.org/cssom-view/#the-screen-interface> and
//! <https://w3c.github.io/hr-time/>

use crate::webidl::Member::{self, Async, Get, Handler, Method};
use crate::webidl::{Cx, Interface, interface};
use spook_js::{JsResult, Value};

fn languages(cx: &mut Cx) -> JsResult {
    cx.cached("languages", |cx| {
        let region = cx.view().region();
        let list = region.languages().iter().map(|l| cx.vm.new_string(l)).collect();
        let list = cx.vm.new_array(list);
        cx.freeze(list)?;
        Ok(list.into())
    })
}

/// What workers know as well.
pub const EVERYWHERE: &[Member] = &[
    Get("appCodeName", |cx| cx.new_string("Mozilla")),
    Get("appName", |cx| cx.new_string("Netscape")),
    Get("appVersion", |cx| cx.new_string(spook_net::USER_AGENT.trim_start_matches("Mozilla/"))),
    Get("platform", |cx| cx.new_string(if cfg!(target_os = "macos") { "MacIntel" } else { "Linux x86_64" })),
    Get("product", |cx| cx.new_string("Gecko")),
    Get("userAgent", |cx| cx.new_string(spook_net::USER_AGENT)),
    Get("language", |cx| cx.new_string(cx.view().region().locale())),
    Get("languages", languages),
    Get("onLine", |_| Ok(Value::TRUE)),
    Get("hardwareConcurrency", |_| Ok(4.0.into())),
    super::storage_manager::STORAGE,
    crate::service_workers::NAVIGATOR,
    super::locks::LOCKS,
    Get("permissions", super::permission_status::permissions),
    Method("taintEnabled", 0, |_| Ok(Value::FALSE)),
];

pub const NAVIGATOR: Interface = interface("Navigator")
    .members(&[
        Get("productSub", |cx| cx.new_string("20030107")),
        // This and the one before go with the name in `userAgent`.
        Get("vendor", |cx| cx.new_string("Apple Computer, Inc.")),
        Get("vendorSub", |cx| cx.new_string("")),
        Get("cookieEnabled", |_| Ok(Value::TRUE)),
        Get("maxTouchPoints", |_| Ok(0.0.into())),
        Get("webdriver", |_| Ok(Value::FALSE)),
        Get("pdfViewerEnabled", |_| Ok(Value::FALSE)),
        super::clipboard::OF_NAVIGATOR,
        super::geolocation::OF_NAVIGATOR,
        super::media::session::OF_NAVIGATOR,
        crate::capture::OF_NAVIGATOR,
        Get("userActivation", super::user_activation::user_activation),
        Method("javaEnabled", 0, |_| Ok(Value::FALSE)),
        Member::Secure(&Method("getGamepads", 0, super::gamepad::get)),
        Method("sendBeacon", 1, crate::fetch::send_beacon),
    ])
    .mixins(&[EVERYWHERE, super::plugins::OF_NAVIGATOR]);

fn screen_size(cx: &mut Cx, axis: usize) -> JsResult {
    // Without a page there is no screen that shows it.
    if cx.window().navigable.is_gone() {
        return Ok(0.0.into());
    }
    Ok(cx.view().screen_size()[axis].into())
}

pub const SCREEN: Interface = interface("Screen").members(&[
    Get("availWidth", |cx| screen_size(cx, 0)),
    Get("availHeight", |cx| screen_size(cx, 1)),
    Get("width", |cx| screen_size(cx, 0)),
    Get("height", |cx| screen_size(cx, 1)),
    Get("colorDepth", |_| Ok(24.0.into())),
    Get("pixelDepth", |_| Ok(24.0.into())),
    Get("orientation", |cx| cx.cached("orientation", |cx| cx.create("ScreenOrientation", ()))),
]);

/// How the screen is turned: <https://w3c.github.io/screen-orientation/>. Those of
/// computers stay as they are.
pub const SCREEN_ORIENTATION: Interface = interface("ScreenOrientation").extends("EventTarget").members(&[
    Get("type", |cx| {
        let is_wide = cx.window().navigable.is_gone() || {
            let [width, height] = cx.view().screen_size();
            width >= height
        };
        cx.new_string(if is_wide { "landscape-primary" } else { "portrait-primary" })
    }),
    Get("angle", |_| Ok(0.0.into())),
    Member::Secure(&Async("lock", 1, |cx| cx.throw("NotSupportedError", "This screen cannot be turned"))),
    Member::Secure(&Method("unlock", 0, |_| Ok(Value::Undefined))),
    Handler("onchange"),
]);
