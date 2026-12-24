mod steps;

#[global_allocator]
static ALLOCATOR: steps::Counted<mimalloc::MiMalloc> = steps::Counted(mimalloc::MiMalloc);

#[allow(unsafe_code)]
fn relief() {
    mimalloc::collect(true);
}

fn main() {
    steps::main(relief);
}
