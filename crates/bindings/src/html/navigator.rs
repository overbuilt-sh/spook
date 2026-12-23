//! What a page may know about the browser:
//! <https://html.spec.whatwg.org/multipage/system-state.html#the-navigator-object>,
//! <https://drafts.csswg.org/cssom-view/#the-screen-interface> and
//! <https://w3c.github.io/hr-time/>

use crate::webidl::Member::{self, Get, Method};
use crate::webidl::{Cx, Interface, interface};
use spook_js::{JsResult, Value};

fn languages(cx: &mut Cx) -> JsResult {
    cx.cached("languages", |cx| {
        let region = cx.view().region();
        let list = region.languages().iter().map(|l| cx.vm.new_string(l)).collect();
        let list = cx.vm.new_array(list);
        let freeze = cx.vm.builtin("Object.freeze")?;
        cx.vm.call(freeze, Value::Undefined, &[list.into()])
    })
}

/// What workers know as well.
pub const EVERYWHERE: &[Member] = &[
    Get("appCodeName", |cx| cx.new_string("Mozilla")),
    Get("appName", |cx| cx.new_string("Netscape")),
    Get("appVersion", |cx| cx.new_string(spook_net::USER_AGENT.trim_start_matches("Mozilla/"))),
    Get("platform", |cx| cx.new_string("")),
    Get("product", |cx| cx.new_string("Gecko")),
    Get("userAgent", |cx| cx.new_string(spook_net::USER_AGENT)),
    Get("language", |cx| cx.new_string(cx.view().region().locale())),
    Get("languages", languages),
    Get("onLine", |_| Ok(Value::TRUE)),
    Get("hardwareConcurrency", |_| Ok(4.0.into())),
    super::storage_manager::STORAGE,
    Method("taintEnabled", 0, |_| Ok(Value::FALSE)),
];

pub const NAVIGATOR: Interface = interface("Navigator")
    .members(&[
        Get("productSub", |cx| cx.new_string("20030107")),
        Get("vendor", |cx| cx.new_string("")),
        Get("vendorSub", |cx| cx.new_string("")),
        Get("cookieEnabled", |_| Ok(Value::TRUE)),
        Get("maxTouchPoints", |_| Ok(0.0.into())),
        Get("webdriver", |_| Ok(Value::FALSE)),
        Get("pdfViewerEnabled", |_| Ok(Value::FALSE)),
        Get("userActivation", super::user_activation::user_activation),
        Method("javaEnabled", 0, |_| Ok(Value::FALSE)),
        Method("sendBeacon", 1, crate::fetch::send_beacon),
    ])
    .mixins(&[EVERYWHERE]);

fn screen_size(cx: &mut Cx, axis: usize) -> JsResult {
    Ok(cx.view().viewport()[axis].into())
}

pub const SCREEN: Interface = interface("Screen").members(&[
    Get("availWidth", |cx| screen_size(cx, 0)),
    Get("availHeight", |cx| screen_size(cx, 1)),
    Get("width", |cx| screen_size(cx, 0)),
    Get("height", |cx| screen_size(cx, 1)),
    Get("colorDepth", |_| Ok(24.0.into())),
    Get("pixelDepth", |_| Ok(24.0.into())),
]);

fn time_origin(cx: &Cx) -> f64 {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let now = now.map_or(0.0, |d| d.as_secs_f64() * 1000.0);
    (now - cx.world.precise_now()).round()
}

pub const PERFORMANCE: Interface = interface("Performance").everywhere().extends("EventTarget").members(&[
    Method("now", 0, |cx| Ok(cx.world.now().into())),
    Get("timeOrigin", |cx| cx.cached("timeOrigin", |cx| Ok(time_origin(cx).into()))),
    // The old way to ask when things happened. Only the start is known.
    Get("timing", |cx| {
        cx.cached("timing", |cx| {
            let (timing, start) = (cx.vm.new_object(), time_origin(cx).floor());
            for name in ["navigationStart", "fetchStart", "domainLookupStart", "connectStart", "requestStart"]
            {
                cx.put(timing, name, start.into());
            }
            Ok(timing.into())
        })
    }),
    Method("toJSON", 0, |cx| {
        let object = cx.vm.new_object();
        let origin = time_origin(cx);
        cx.put(object, "timeOrigin", origin.into());
        Ok(object.into())
    }),
    Method("mark", 1, |_| Ok(Value::Undefined)),
    Method("measure", 1, |_| Ok(Value::Undefined)),
    Method("clearMarks", 0, |_| Ok(Value::Undefined)),
    Method("clearMeasures", 0, |_| Ok(Value::Undefined)),
    Method("clearResourceTimings", 0, |_| Ok(Value::Undefined)),
    Method("setResourceTimingBufferSize", 1, |_| Ok(Value::Undefined)),
    Method("getEntries", 0, |cx| Ok(cx.vm.new_array(Vec::new()).into())),
    Method("getEntriesByType", 1, |cx| Ok(cx.vm.new_array(Vec::new()).into())),
    Method("getEntriesByName", 1, |cx| Ok(cx.vm.new_array(Vec::new()).into())),
]);
