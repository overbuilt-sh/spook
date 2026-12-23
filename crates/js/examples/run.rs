//! Runs JavaScript files: `cargo run -p spook-js --example run -- file.js`.
//! Files ending in `.mjs` are loaded as modules. `-e` runs an argument.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use spook_js::{Error, Hooks, Limits, ModuleSource, Value, Vm};

struct FileHooks;

impl Hooks for FileHooks {
    fn resolve_module(&mut self, _: u32, specifier: &str, referrer: &str) -> Result<String, String> {
        if !specifier.starts_with('.') && !specifier.starts_with('/') {
            return Err(format!("Cannot resolve module '{specifier}'"));
        }
        let base = Path::new(referrer).parent().map_or(PathBuf::new(), Path::to_owned);
        Ok(base.join(specifier).to_string_lossy().into_owned())
    }

    fn load_module(&mut self, _: u32, address: &str, _kind: Option<&str>) -> ModuleSource {
        match std::fs::read_to_string(address) {
            Ok(text) => ModuleSource::Ready(text),
            Err(error) => ModuleSource::Failed(format!("{address}: {error}")),
        }
    }
}

fn main() -> ExitCode {
    let stress_gc = std::env::var("STRESS_GC").ok().and_then(|n| n.parse().ok()).unwrap_or(0);
    let mut vm = Vm::new(Box::new(FileHooks), Limits { stress_gc, ..Limits::default() });
    let global = vm.global();
    vm.define_function(global, "print", 1, |vm, call| {
        let mut line = Vec::new();
        for index in 0..call.len() {
            line.push(vm.to_js_string(call.arg(vm, index))?.to_string());
        }
        println!("{}", line.join(" "));
        Ok(Value::Undefined)
    });

    let mut failed = false;
    let mut arguments = std::env::args().skip(1);
    while let Some(argument) = arguments.next() {
        let result = if argument == "-e" {
            let result = vm.run_script(&arguments.next().unwrap_or_default(), "argument");
            if let Ok(value) = result {
                println!("{}", vm.describe(value));
            }
            result
        } else if argument.ends_with(".mjs") {
            vm.import(&format!("./{argument}"), "").map(Value::from)
        } else {
            match std::fs::read_to_string(&argument) {
                Ok(text) => vm.run_script(&text, &argument),
                Err(error) => {
                    eprintln!("{argument}: {error}");
                    return ExitCode::FAILURE;
                }
            }
        };
        let mut errors: Vec<Value> = Vec::new();
        match result {
            Ok(_) => {}
            Err(Error::Exception(value)) => errors.push(value),
            Err(Error::Terminated) => eprintln!("Terminated"),
        }
        for error in &errors {
            eprintln!("Uncaught {}", vm.describe_exception(*error));
        }
        failed |= !errors.is_empty();
        for error in vm.run_jobs() {
            failed = true;
            eprintln!("Uncaught {}", vm.describe_exception(error));
        }
        for (_, reason) in vm.take_unhandled_rejections() {
            failed = true;
            eprintln!("Uncaught (in promise) {}", vm.describe_exception(reason));
        }
    }
    if failed { ExitCode::FAILURE } else { ExitCode::SUCCESS }
}
