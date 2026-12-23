#![allow(dead_code)]

use spook_js::{Error, Limits, NoHooks, Value, Vm};

pub fn new_vm() -> Vm {
    Vm::new(Box::new(NoHooks), Limits::default())
}

/// Runs a script and its jobs. Returns the text of its value, or of what it
/// threw after "throws ".
pub fn run_in(vm: &mut Vm, source: &str) -> String {
    match vm.run_script(source, "test.js") {
        Ok(value) => {
            let value = vm.persist(value);
            assert!(vm.run_jobs().is_empty(), "a job threw in {source}");
            let value = vm.persistent_value(&value);
            text(vm, value)
        }
        Err(Error::Exception(error)) => format!("throws {}", text(vm, error)),
        Err(Error::Terminated) => "terminated".to_owned(),
    }
}

/// Arrays show their elements, and promises what they were settled with.
pub fn text(vm: &mut Vm, value: Value) -> String {
    if let Value::Object(object) = value
        && let Some(result) = vm.promise_result(object)
    {
        return match result {
            Ok(value) => text(vm, value),
            Err(reason) => format!("rejects {}", text(vm, reason)),
        };
    }
    vm.to_js_string(value).map_or("no text".to_owned(), |text| text.to_string())
}

pub fn run(source: &str) -> String {
    run_in(&mut new_vm(), source)
}

/// Runs each script on its own and compares the result.
#[track_caller]
pub fn check(cases: &[(&str, &str)]) {
    for (source, expected) in cases {
        assert_eq!(run(source), *expected, "{source}");
    }
}
