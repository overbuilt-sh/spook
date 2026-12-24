//! How long the current thread has been computing. What scripts may take is
//! measured with this: when other programs keep the processor busy, or the
//! computer sleeps, that is not the fault of a page.

use std::time::Duration;

#[cfg(unix)]
pub fn time() -> Duration {
    let time = rustix::time::clock_gettime(rustix::time::ClockId::ThreadCPUTime);
    time.try_into().unwrap_or_default()
}

/// Known gap: this also counts the time that others take.
#[cfg(not(unix))]
pub fn time() -> Duration {
    static START: std::sync::LazyLock<std::time::Instant> = std::sync::LazyLock::new(std::time::Instant::now);
    START.elapsed()
}
