//! Takes a process everything that it does not need: files, the network, other
//! programs, and memory with code that was not there from the start.
//!
//! What is left is to compute, to read some folders, and to use what the process
//! was given, such as an end of a channel. The process starts with [`command`]
//! and calls [`enter`] before it does anything else.
//!
//! - On macOS, the system's `sandbox-exec` starts the process with a profile that
//!   denies whatever it does not name. One way to generate code is only closed
//!   for programs that are signed for the hardened runtime.
//! - On Linux, the process gives up files with Landlock, and all system calls but
//!   some with seccomp.
//!
//! See `docs/decisions/0015-process-isolation.md`.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;

use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Why there is no sandbox. The process must not go on.
#[derive(Debug)]
pub struct Error(String);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "there is no sandbox: {}", self.0)
    }
}

impl std::error::Error for Error {}

/// What a process may know of the environment, which can have passwords in it.
const KEPT: [&str; 2] = ["HOME", "RUST_BACKTRACE"];

/// Starts this program again, which then has to call [`enter`]. It can read what
/// is at some paths.
pub fn command(paths: &[PathBuf]) -> std::io::Result<Command> {
    command_of(&std::env::current_exe()?, paths)
}

/// The same with another program, for tests.
#[doc(hidden)]
pub fn command_of(program: &Path, paths: &[PathBuf]) -> std::io::Result<Command> {
    #[cfg(target_os = "macos")]
    let mut command = macos::command(program, paths)?;
    #[cfg(not(target_os = "macos"))]
    let mut command = {
        // The process sees to it itself.
        let _ = paths;
        Command::new(program)
    };
    let kept = KEPT.iter().filter_map(|name| Some((name, std::env::var_os(name)?)));
    command.env_clear().envs(kept);
    Ok(command)
}

/// Whether the process has no other threads yet, as far as that matters.
pub fn is_alone() -> bool {
    !cfg!(target_os = "linux") || std::fs::read_dir("/proc/self/task").is_ok_and(|all| all.count() == 1)
}

/// Gives up everything but reading what is at some paths. It cannot be undone.
///
/// Files are only out of reach for this thread and those that it starts, so see
/// that it [`is_alone`].
pub fn enter(paths: &[PathBuf]) -> Result<(), Error> {
    #[cfg(target_os = "linux")]
    return linux::enter(paths);
    #[cfg(target_os = "macos")]
    {
        // The process had to say it when it started this one.
        let _ = paths;
        macos::check()
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = paths;
        Err(Error("nobody wrote one for this system".to_owned()))
    }
}
