//! Writes down what takes time, for tools that look for slow sites.
//!
//! Only with `SPOOK_TRACE=file`, as addresses in it tell where a user was. Pages
//! in a process of their own can only write there without a sandbox, so the file
//! goes on where it was, for all processes to add to it. Each line starts with the seconds since 1970, to compare it with recordings.

use std::fmt::Arguments;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

static LOG: OnceLock<Option<Mutex<File>>> = OnceLock::new();

fn log() -> Option<&'static Mutex<File>> {
    let open = || {
        Some(OpenOptions::new().create(true).append(true).open(std::env::var_os("SPOOK_TRACE")?).ok()?.into())
    };
    LOG.get_or_init(open).as_ref()
}

pub fn is_on() -> bool {
    log().is_some()
}

/// Adds a line.
pub fn note(what: Arguments) {
    let Some(log) = log() else { return };
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs_f64();
    // Without it, everything else still works.
    let _ = writeln!(log.lock().unwrap_or_else(PoisonError::into_inner), "{now:.4} {what}");
}
