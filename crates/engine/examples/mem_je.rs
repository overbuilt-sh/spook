mod steps;

#[global_allocator]
static ALLOCATOR: steps::Counted<tikv_jemallocator::Jemalloc> = steps::Counted(tikv_jemallocator::Jemalloc);

#[allow(unsafe_code)]
fn relief() {
    // 4096 stands for all arenas.
    let name = c"arena.4096.purge";
    let null = std::ptr::null_mut();
    unsafe { tikv_jemalloc_sys::mallctl(name.as_ptr(), null, null.cast(), null, 0) };
}

fn main() {
    steps::main(relief);
}
