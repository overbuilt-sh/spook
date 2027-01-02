//! How much memory the computer has, and whether that runs out.

/// How short memory is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Pressure {
    #[default]
    None,
    /// The system asks everybody to need less.
    Some,
    /// It is about to end programs.
    Much,
}

/// A number that the system knows by a name.
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn number<T: Default>(name: &std::ffi::CStr) -> Option<T> {
    let (mut value, mut size) = (T::default(), size_of::<T>());
    // SAFETY: the name ends with a zero, and the system writes no more than `size` bytes,
    // which is the size of the value. Both callers ask for a whole number.
    let result = unsafe {
        libc::sysctlbyname(name.as_ptr(), (&raw mut value).cast(), &raw mut size, std::ptr::null_mut(), 0)
    };
    (result == 0 && size == size_of::<T>()).then_some(value)
}

/// All the memory of the computer, in bytes.
#[cfg(target_os = "macos")]
pub fn total() -> Option<u64> {
    number::<u64>(c"hw.memsize")
}

#[cfg(target_os = "macos")]
pub fn pressure() -> Pressure {
    match number::<i32>(c"kern.memorystatus_vm_pressure_level") {
        Some(4) => Pressure::Much,
        Some(2) => Pressure::Some,
        _ => Pressure::None,
    }
}

#[cfg(not(target_os = "macos"))]
pub fn total() -> Option<u64> {
    let text = std::fs::read_to_string("/proc/meminfo").ok()?;
    let line = text.lines().find_map(|line| line.strip_prefix("MemTotal:"))?;
    Some(line.split_whitespace().next()?.parse::<u64>().ok()? * 1024)
}

/// For how much of the last ten seconds something had to wait for memory.
#[cfg(not(target_os = "macos"))]
pub fn pressure() -> Pressure {
    let text = std::fs::read_to_string("/proc/pressure/memory").unwrap_or_default();
    let share = text.lines().next().and_then(|line| line.split_once("avg10="));
    let share = share.and_then(|(_, rest)| rest.split(' ').next()?.parse::<f32>().ok());
    match share.unwrap_or(0.0) {
        40.0.. => Pressure::Much,
        10.0.. => Pressure::Some,
        _ => Pressure::None,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_system_says_how_much_memory_there_is() {
        assert!(super::total().is_some_and(|bytes| bytes > 256 << 20));
        super::pressure();
    }
}
