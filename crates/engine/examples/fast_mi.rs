mod steps;

#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[allow(unsafe_code)]
fn relief() {
    mimalloc::collect(true);
}

fn main() {
    steps::main(relief);
}
