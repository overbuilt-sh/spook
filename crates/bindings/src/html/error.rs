//! <https://html.spec.whatwg.org/multipage/webappapis.html#runtime-script-errors>

use crate::dom::events::{self, Event};
use crate::webidl::Cx;
use spook_js::{JsResult, ObjectId, Value};

/// Where an error came from: the script, line and column at the top of its stack.
pub(super) fn place(description: &str) -> (String, f64, f64) {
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

impl Report {
    fn muted() -> Self {
        let (message, file) = ("Script error.".to_owned(), String::new());
        Self { message, file, line: 0.0, column: 0.0, description: String::new() }
    }
}

/// Tells the window about an error that no script caught:
/// <https://html.spec.whatwg.org/multipage/webappapis.html#report-an-exception>
pub fn report(cx: &mut Cx, error: Value) {
    let (report, error) = examine(cx, error);
    pass_on(cx, report, error);
}

/// <https://html.spec.whatwg.org/multipage/webappapis.html#dom-reporterror>
pub fn report_given(cx: &mut Cx) -> JsResult {
    let (error, at) = (cx.arg(0), cx.vm.reportable_position());
    // What was thrown and caught before has nothing to do with this.
    cx.vm.forget_thrown();
    let (mut report, error) = examine(cx, error);
    if let Some((file, line, column)) = at.filter(|_| report.file.is_empty()) {
        (report.file, report.line, report.column) = (file, line.into(), column.into());
    }
    // This may be a function of another window than the one it is called on.
    let target = cx.this.as_object().and_then(|object| cx.world.window_by(cx.vm, object));
    let realm = target.map_or(cx.vm.current_realm(), |window| window.realm);
    cx.in_realm(realm, |cx| pass_on(cx, report, error));
    Ok(Value::Undefined)
}

fn pass_on(cx: &mut Cx, report: Report, error: Value) {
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

/// What is known about an error that no script caught, and the error itself if
/// scripts may have it.
pub fn examine(cx: &mut Cx, error: Value) -> (Report, Value) {
    let is_muted = cx.vm.take_muted();
    cx.hold(&[error]);
    let description = cx.vm.describe_exception(error);
    let message = format!("Uncaught {}", description.lines().next().unwrap_or(""));
    let thrown_at = cx.vm.take_thrown_at();
    let (mut file, mut line, mut column) = place(&description);
    // Values that are no errors do not know where they are from.
    if let Some(place) = thrown_at.filter(|_| file.is_empty()) {
        (file, line, column) = (place.0, place.1.into(), place.2.into());
    }
    let mut report = Report { message, file, line, column, description };
    let mut error = error;
    if is_muted {
        // The console still says more, as pages cannot read that.
        report = Report { description: report.description, ..Report::muted() };
        error = Value::Null;
    }
    (report, error)
}

pub fn log(cx: &Cx, report: &Report) {
    cx.world.embedder.console("error", &format!("Uncaught {}", report.description));
}

/// Fires an `error` event. Returns whether someone took care of it.
fn tell(cx: &mut Cx, target: Value, report: &Report, error: Value) -> bool {
    let event = event(cx, "error", true, report, error);
    !events::dispatch(cx, target, event)
}

/// Fires an event of another name about an error of another thread.
pub fn fire(cx: &mut Cx, target: Value, kind: &str, report: &Report) {
    let event = event(cx, kind, false, report, Value::Null);
    events::dispatch(cx, target, event);
}

fn event(cx: &mut Cx, kind: &str, can_cancel: bool, report: &Report, error: Value) -> Value {
    let values = [
        ("message", cx.vm.new_string(&report.message)),
        ("filename", cx.vm.new_string(&report.file)),
        ("lineno", report.line.into()),
        ("colno", report.column.into()),
        ("error", error),
    ];
    events::create(cx, "ErrorEvent", kind, [false, can_cancel, false], &values)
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
    let event = events::create(
        cx,
        "ErrorEvent",
        "error",
        [false, true, false],
        &[("message", text), ("error", Value::Null)],
    );
    if events::dispatch(cx, window.this.into(), event) {
        cx.world.embedder.console("error", message);
    }
}

/// <https://html.spec.whatwg.org/multipage/webappapis.html#notify-about-rejected-promises>
pub fn report_rejections(cx: &mut Cx) {
    for (promise, reason, realm) in cx.vm.take_rejections_of_realms() {
        // Nobody hears of what goes wrong in a frame that is gone.
        let Some(window) = cx.world.window_in(realm) else { continue };
        cx.world.queue_for(Some(&window), vec![promise.into(), reason], move |cx, values| {
            // Something before this task may have taken care of it.
            if cx.vm.is_handled(promise) {
                return;
            }
            if tell_of_rejection(cx, "unhandledrejection", values) {
                let description = cx.vm.describe_exception(values[1]);
                cx.world.embedder.console("error", &format!("Uncaught (in promise) {description}"));
            }
            cx.vm.note_reported(promise, realm);
        });
    }
}

/// Fires an event about a promise and its reason. Returns whether nobody
/// canceled it.
pub fn tell_of_rejection(cx: &mut Cx, kind: &str, values: &[Value]) -> bool {
    let fields = [("promise", values[0]), ("reason", values[1])];
    let window = cx.window();
    let flags = [false, kind == "unhandledrejection", false];
    let event = events::create(cx, "PromiseRejectionEvent", kind, flags, &fields);
    events::dispatch(cx, window.this.into(), event)
}

/// The parts of an `ErrorEvent` that `window.onerror` gets as arguments.
pub fn handler_arguments(event: &Event) -> Vec<Value> {
    ["message", "filename", "lineno", "colno", "error"].map(|name| event.field(name)).to_vec()
}
