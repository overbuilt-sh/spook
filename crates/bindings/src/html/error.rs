//! <https://html.spec.whatwg.org/multipage/webappapis.html#runtime-script-errors>

use crate::dom::events::{self, Event};
use crate::webidl::Cx;
use spook_js::Value;

/// Where an error came from: the script, line and column at the top of its stack.
fn place(description: &str) -> (String, f64, f64) {
    let unknown = (String::new(), 0.0, 0.0);
    let Some(line) = description.lines().find_map(|l| l.trim_start().strip_prefix("at ")) else {
        return unknown;
    };
    let place = line.rsplit_once(" (").map_or(line, |(_, place)| place.trim_end_matches(')'));
    let mut parts = place.rsplitn(3, ':');
    let (column, row, name) = (parts.next(), parts.next(), parts.next());
    let number = |part: Option<&str>| part.and_then(|p| p.parse().ok()).unwrap_or(0.0);
    (name.unwrap_or("").to_owned(), number(row), number(column))
}

/// Tells the window about an error that no script caught.
pub fn report(cx: &mut Cx, error: Value) {
    cx.hold(&[error]);
    let description = cx.vm.describe_exception(error);
    let message = format!("Uncaught {}", description.lines().next().unwrap_or(""));
    let window = cx.world.window(cx.vm);
    // An error while reporting one goes only to the console.
    let handled = !window.reporting.replace(true) && {
        let (file, line, column) = place(&description);
        let values = [
            ("message", cx.vm.new_string(&message)),
            ("filename", cx.vm.new_string(&file)),
            ("lineno", line.into()),
            ("colno", column.into()),
            ("error", error),
        ];
        let event = events::create(cx, "ErrorEvent", "error", [false, true, false], &values);
        let handled = !events::dispatch(cx, window.global.into(), event);
        window.reporting.set(false);
        handled
    };
    if !handled {
        cx.world.embedder.console("error", &format!("Uncaught {description}"));
    }
}

/// Tells the window about something wrong that is not an exception.
pub fn report_text(cx: &mut Cx, message: &str) {
    let window = cx.world.window(cx.vm);
    let text = cx.vm.new_string(message);
    let event = events::create(cx, "ErrorEvent", "error", [false, true, false], &[("message", text)]);
    if events::dispatch(cx, window.global.into(), event) {
        cx.world.embedder.console("error", message);
    }
}

/// <https://html.spec.whatwg.org/multipage/webappapis.html#notify-about-rejected-promises>
pub fn report_rejections(cx: &mut Cx) {
    for (promise, reason) in cx.vm.take_unhandled_rejections() {
        cx.world.queue(vec![promise.into(), reason], |cx, values| {
            let fields = [("promise", values[0]), ("reason", values[1])];
            let window = cx.world.window(cx.vm);
            let event = events::create(
                cx,
                "PromiseRejectionEvent",
                "unhandledrejection",
                [false, true, false],
                &fields,
            );
            if events::dispatch(cx, window.global.into(), event) {
                let description = cx.vm.describe_exception(values[1]);
                cx.world.embedder.console("error", &format!("Uncaught (in promise) {description}"));
            }
        });
    }
}

/// The parts of an `ErrorEvent` that `window.onerror` gets as arguments.
pub fn handler_arguments(event: &Event) -> Vec<Value> {
    ["message", "filename", "lineno", "colno", "error"].map(|name| event.field(name)).to_vec()
}
