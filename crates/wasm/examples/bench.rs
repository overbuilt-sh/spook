//! Times a few small programs: `cargo run --release -p spook-wasm --example bench`.
//!
//! With `--write DIRECTORY`, writes the programs as modules instead, to time
//! other engines with. Each exports `run`, without parameters.

use std::sync::Arc;
use std::time::Instant;

use spook_wasm::{Extern, Func, Module, Outcome, Reached, Store};

const PROGRAMS: [(&str, &str); 8] = [
    ("calls", CALLS),
    ("integers", INTEGERS),
    ("sieve", SIEVE),
    ("matrix", MATRIX),
    ("mandelbrot", MANDELBROT),
    ("indirect", INDIRECT),
    ("vectors", VECTORS),
    ("trees", TREES),
];

/// Fibonacci numbers, the slow way.
const CALLS: &str = "(module
  (func $fib (param i32) (result i32)
    (if (result i32) (i32.lt_s (local.get 0) (i32.const 2))
      (then (local.get 0))
      (else (i32.add
        (call $fib (i32.sub (local.get 0) (i32.const 1)))
        (call $fib (i32.sub (local.get 0) (i32.const 2)))))))
  (func (export \"run\") (result i32) (call $fib (i32.const 33))))";

/// The longest Collatz sequence.
const INTEGERS: &str = "(module
  (func (export \"run\") (result i32)
    (local $start i32) (local $n i64) (local $length i32) (local $best i32)
    (loop $next
      (local.set $start (i32.add (local.get $start) (i32.const 1)))
      (local.set $n (i64.extend_i32_u (local.get $start)))
      (local.set $length (i32.const 0))
      (block $done
        (loop $step
          (br_if $done (i64.le_u (local.get $n) (i64.const 1)))
          (local.set $length (i32.add (local.get $length) (i32.const 1)))
          (if (i64.eqz (i64.and (local.get $n) (i64.const 1)))
            (then (local.set $n (i64.shr_u (local.get $n) (i64.const 1))))
            (else (local.set $n (i64.add (i64.mul (local.get $n) (i64.const 3)) (i64.const 1)))))
          (br $step)))
      (if (i32.gt_u (local.get $length) (local.get $best))
        (then (local.set $best (local.get $length))))
      (br_if $next (i32.lt_u (local.get $start) (i32.const 300000))))
    (local.get $best)))";

/// Counts primes.
const SIEVE: &str = "(module (memory 80)
  (func (export \"run\") (result i32)
    (local $i i32) (local $j i32) (local $count i32)
    (memory.fill (i32.const 0) (i32.const 0) (i32.const 5000000))
    (local.set $i (i32.const 2))
    (loop $next
      (if (i32.eqz (i32.load8_u (local.get $i)))
        (then
          (local.set $count (i32.add (local.get $count) (i32.const 1)))
          (local.set $j (i32.shl (local.get $i) (i32.const 1)))
          (block $done
            (loop $mark
              (br_if $done (i32.ge_u (local.get $j) (i32.const 5000000)))
              (i32.store8 (local.get $j) (i32.const 1))
              (local.set $j (i32.add (local.get $j) (local.get $i)))
              (br $mark)))))
      (local.set $i (i32.add (local.get $i) (i32.const 1)))
      (br_if $next (i32.lt_u (local.get $i) (i32.const 5000000))))
    (local.get $count)))";

/// Multiplies matrices of 200 by 200 numbers.
const MATRIX: &str = "(module (memory 20)
  (func (export \"run\") (result i32)
    (local $i i32) (local $j i32) (local $k i32) (local $sum f64)
    (loop $fill
      (f64.store (i32.shl (local.get $i) (i32.const 3)) (f64.convert_i32_u (local.get $i)))
      (local.set $i (i32.add (local.get $i) (i32.const 1)))
      (br_if $fill (i32.lt_u (local.get $i) (i32.const 80000))))
    (local.set $i (i32.const 0))
    (loop $rows
      (local.set $j (i32.const 0))
      (loop $columns
        (local.set $k (i32.const 0))
        (local.set $sum (f64.const 0))
        (loop $products
          (local.set $sum (f64.add (local.get $sum) (f64.mul
            (f64.load (i32.shl (i32.add (i32.mul (local.get $i) (i32.const 200)) (local.get $k)) (i32.const 3)))
            (f64.load offset=320000
              (i32.shl (i32.add (i32.mul (local.get $k) (i32.const 200)) (local.get $j)) (i32.const 3))))))
          (local.set $k (i32.add (local.get $k) (i32.const 1)))
          (br_if $products (i32.lt_u (local.get $k) (i32.const 200))))
        (f64.store offset=640000
          (i32.shl (i32.add (i32.mul (local.get $i) (i32.const 200)) (local.get $j)) (i32.const 3))
          (local.get $sum))
        (local.set $j (i32.add (local.get $j) (i32.const 1)))
        (br_if $columns (i32.lt_u (local.get $j) (i32.const 200))))
      (local.set $i (i32.add (local.get $i) (i32.const 1)))
      (br_if $rows (i32.lt_u (local.get $i) (i32.const 200))))
    (i32.trunc_sat_f64_u (f64.sqrt (f64.load offset=640000 (i32.const 319992))))))";

const MANDELBROT: &str = "(module
  (func (export \"run\") (result i32)
    (local $x i32) (local $y i32) (local $n i32) (local $total i32)
    (local $cr f64) (local $ci f64) (local $zr f64) (local $zi f64) (local $r2 f64) (local $i2 f64)
    (loop $rows
      (local.set $x (i32.const 0))
      (loop $columns
        (local.set $cr (f64.sub (f64.mul (f64.convert_i32_u (local.get $x)) (f64.const 0.01)) (f64.const 2)))
        (local.set $ci (f64.sub (f64.mul (f64.convert_i32_u (local.get $y)) (f64.const 0.01)) (f64.const 1)))
        (local.set $zr (f64.const 0)) (local.set $zi (f64.const 0)) (local.set $n (i32.const 0))
        (block $out
          (loop $step
            (local.set $r2 (f64.mul (local.get $zr) (local.get $zr)))
            (local.set $i2 (f64.mul (local.get $zi) (local.get $zi)))
            (br_if $out (f64.gt (f64.add (local.get $r2) (local.get $i2)) (f64.const 4)))
            (local.set $zi (f64.add
              (f64.mul (f64.add (local.get $zr) (local.get $zr)) (local.get $zi)) (local.get $ci)))
            (local.set $zr (f64.add (f64.sub (local.get $r2) (local.get $i2)) (local.get $cr)))
            (local.set $n (i32.add (local.get $n) (i32.const 1)))
            (br_if $step (i32.lt_u (local.get $n) (i32.const 200)))))
        (local.set $total (i32.add (local.get $total) (local.get $n)))
        (local.set $x (i32.add (local.get $x) (i32.const 1)))
        (br_if $columns (i32.lt_u (local.get $x) (i32.const 300))))
      (local.set $y (i32.add (local.get $y) (i32.const 1)))
      (br_if $rows (i32.lt_u (local.get $y) (i32.const 200))))
    (local.get $total)))";

/// Calls through a table, as virtual methods do.
const INDIRECT: &str = "(module (table funcref (elem $add $xor $mul $sub))
  (type $op (func (param i32 i32) (result i32)))
  (func $add (type $op) (i32.add (local.get 0) (local.get 1)))
  (func $xor (type $op) (i32.xor (local.get 0) (local.get 1)))
  (func $mul (type $op) (i32.mul (local.get 0) (local.get 1)))
  (func $sub (type $op) (i32.sub (local.get 0) (local.get 1)))
  (func (export \"run\") (result i32) (local $i i32) (local $value i32)
    (loop $next
      (local.set $value (call_indirect (type $op)
        (local.get $value) (local.get $i) (i32.and (local.get $i) (i32.const 3))))
      (local.set $i (i32.add (local.get $i) (i32.const 1)))
      (br_if $next (i32.lt_u (local.get $i) (i32.const 10000000))))
    (local.get $value)))";

const VECTORS: &str = "(module (memory 16)
  (func (export \"run\") (result i32) (local $i i32) (local $round i32) (local $sum v128)
    (loop $rounds
      (local.set $i (i32.const 0))
      (loop $next
        (local.set $sum (f32x4.add (local.get $sum) (f32x4.mul
          (v128.load (local.get $i)) (f32x4.splat (f32.const 0.5)))))
        (v128.store (local.get $i) (f32x4.add (local.get $sum) (f32x4.splat (f32.const 1))))
        (local.set $i (i32.add (local.get $i) (i32.const 16)))
        (br_if $next (i32.lt_u (local.get $i) (i32.const 1000000))))
      (local.set $round (i32.add (local.get $round) (i32.const 1)))
      (br_if $rounds (i32.lt_u (local.get $round) (i32.const 60))))
    (i32x4.extract_lane 0 (local.get $sum))))";

/// Makes and walks binary trees, most of which are garbage soon.
const TREES: &str = "(module
  (type $tree (struct (field (ref null $tree)) (field (ref null $tree))))
  (func $make (param $depth i32) (result (ref $tree))
    (if (result (ref $tree)) (i32.eqz (local.get $depth))
      (then (struct.new_default $tree))
      (else (struct.new $tree
        (call $make (i32.sub (local.get $depth) (i32.const 1)))
        (call $make (i32.sub (local.get $depth) (i32.const 1)))))))
  (func $count (param $tree (ref null $tree)) (result i32)
    (if (result i32) (ref.is_null (local.get $tree))
      (then (i32.const 0))
      (else (i32.add (i32.const 1) (i32.add
        (call $count (struct.get $tree 0 (local.get $tree)))
        (call $count (struct.get $tree 1 (local.get $tree))))))))
  (func (export \"run\") (result i32) (local $round i32) (local $total i32)
    (loop $next
      (local.set $total (i32.add (local.get $total) (call $count (call $make (i32.const 14)))))
      (local.set $round (i32.add (local.get $round) (i32.const 1)))
      (br_if $next (i32.lt_u (local.get $round) (i32.const 40))))
    (local.get $total)))";

fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let is_writing = arguments.first().is_some_and(|argument| argument == "--write");
    for (name, source) in PROGRAMS {
        let buffer = wast::parser::ParseBuffer::new(source).expect("the programs are correct");
        let mut wat = wast::parser::parse::<wast::Wat>(&buffer).expect("the programs are correct");
        let bytes = wat.encode().expect("the programs are correct");
        if is_writing {
            let path = std::path::Path::new(&arguments[1]).join(format!("{name}.wasm"));
            std::fs::write(path, bytes).expect("the directory exists");
        } else if arguments.is_empty() || arguments.iter().any(|argument| argument == name) {
            let module = Arc::new(Module::new(&bytes).expect("the programs are valid"));
            let best = (0..5).map(|_| run(&module)).fold((f64::MAX, 0), |a, b| (a.0.min(b.0), b.1));
            println!("{name:<12}{:>9.1} ms   {}", best.0, best.1);
        }
    }
}

fn run(module: &Arc<Module>) -> (f64, u64) {
    let mut store = Store::new();
    let instance = store.instantiate(module, &[]).expect("there are no imports");
    let func = match store.exports(instance)[..] {
        [Extern::Func(func)] => func,
        _ => unreachable!("all programs export one function"),
    };
    let started = Instant::now();
    let result = call(&mut store, func);
    (started.elapsed().as_secs_f64() * 1000.0, result)
}

fn call(store: &mut Store, func: Func) -> u64 {
    let mut outcome = store.call(func, &[]);
    loop {
        outcome = match outcome {
            Outcome::Done => return store.results(1)[0],
            Outcome::Collect => {
                store.mark(Reached::Func(func), &mut |_| {});
                store.mark_stack(&mut |_| {});
                store.sweep();
                store.resume()
            }
            Outcome::Interrupt => store.resume(),
            outcome => unreachable!("{outcome:?}"),
        }
    }
}
