mod steps;

#[global_allocator]
static ALLOCATOR: steps::Counted<mimalloc::MiMalloc> = steps::Counted(mimalloc::MiMalloc);

#[allow(unsafe_code)]
fn relief() {
    unsafe { libmimalloc_sys::mi_collect(true) };
}

fn main() {
    steps::main(relief);
}
