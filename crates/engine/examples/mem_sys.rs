mod steps;

#[global_allocator]
static ALLOCATOR: steps::Counted<std::alloc::System> = steps::Counted(std::alloc::System);

#[allow(unsafe_code)]
fn relief() {
    #[cfg(target_os = "macos")]
    unsafe {
        unsafe extern "C" {
            fn malloc_zone_pressure_relief(zone: *mut std::ffi::c_void, goal: usize) -> usize;
        }
        malloc_zone_pressure_relief(std::ptr::null_mut(), 0);
    }
    #[cfg(target_os = "linux")]
    unsafe {
        libc::malloc_trim(0);
    }
}

fn main() {
    steps::main(relief);
}
