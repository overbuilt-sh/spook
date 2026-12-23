//! <https://html.spec.whatwg.org/multipage/webappapis.html#runtime-script-errors>

use crate::dom::events::{self, Event};
use crate::webidl::Cx;
use spook_js::{ObjectId, Value};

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

/// What is known about an error, for those who cannot have the error itself.
#[derive(Clone, Debug)]
pub struct Report {
    message: String,
    file: String,
    line: f64,
    column: f64,
    description: String,
}

/// Tells the window about an error that no script caught.
pub fn report(cx: &mut Cx, error: Value) {
    cx.hold(&[error]);
    let description = cx.vm.describe_exception(error);
    let message = format!("Uncaught {}", description.lines().next().unwrap_or(""));
    let (file, line, column) = place(&description);
    let report = Report { message, file, line, column, description };
    let window = cx.window();
    // An error while reporting one goes only to the console.
    let handled = !window.reporting.replace(true) && {
        let handled = tell(cx, window.this.into(), &report, error);
        window.reporting.set(false);
        handled
    };
    if !handled {
        // Whoever started a worker hears of it, and the console if they do not care.
        if cx.world.inside().is_some_and(|inside| !inside.is_shared) {
            crate::workers::report_outside(&cx.world, report);
        } else {
            log(cx, &report);
        }
    }
}

fn log(cx: &Cx, report: &Report) {
    cx.world.embedder.console("error", &format!("Uncaught {}", report.description));
}

/// Fires an `error` event. Returns whether someone took care of it.
fn tell(cx: &mut Cx, target: Value, report: &Report, error: Value) -> bool {
    let values = [
        ("message", cx.vm.new_string(&report.message)),
        ("filename", cx.vm.new_string(&report.file)),
        ("lineno", report.line.into()),
        ("colno", report.column.into()),
        ("error", error),
    ];
    let event = events::create(cx, "ErrorEvent", "error", [false, true, false], &values);
    !events::dispatch(cx, target, event)
}

/// An error that nothing in a worker took care of.
pub fn report_from_worker(cx: &mut Cx, worker: ObjectId, report: &Report) {
    let window = cx.window();
    if tell(cx, worker.into(), report, Value::Null) || tell(cx, window.this.into(), report, Value::Null) {
        return;
    }
    if cx.world.inside().is_some_and(|inside| !inside.is_shared) {
        crate::workers::report_outside(&cx.world, report.clone());
    } else {
        log(cx, report);
    }
}

/// Tells the window about something wrong that is not an exception.
pub fn report_text(cx: &mut Cx, message: &str) {
    let window = cx.window();
    let text = cx.vm.new_string(message);
    let event = events::create(cx, "ErrorEvent", "error", [false, true, false], &[("message", text)]);
    if events::dispatch(cx, window.this.into(), event) {
        cx.world.embedder.console("error", message);
    }
}

/// <https://html.spec.whatwg.org/multipage/webappapis.html#notify-about-rejected-promises>
pub fn report_rejections(cx: &mut Cx) {
    for (promise, reason) in cx.vm.take_unhandled_rejections() {
        cx.queue(vec![promise.into(), reason], |cx, values| {
            let fields = [("promise", values[0]), ("reason", values[1])];
            let window = cx.window();
            let event = events::create(
                cx,
                "PromiseRejectionEvent",
                "unhandledrejection",
                [false, true, false],
                &fields,
            );
            if events::dispatch(cx, window.this.into(), event) {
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
