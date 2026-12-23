//! What the tests of the specification do not cover: hosts, limits, and what
//! is freed when.

use std::sync::Arc;

use spook_wasm::{
    Extern, Func, FuncType, InstanceId, LinkError, Module, Outcome, Reached, Ref, Store, Trap, ValType,
};

fn module(source: &str) -> Arc<Module> {
    let buffer = wast::parser::ParseBuffer::new(source).unwrap();
    let bytes = wast::parser::parse::<wast::Wat>(&buffer).unwrap().encode().unwrap();
    Arc::new(Module::new(&bytes).unwrap())
}

fn instance(store: &mut Store, source: &str, imports: &[Extern]) -> InstanceId {
    store.instantiate(&module(source), imports).unwrap()
}

fn func(store: &Store, instance: InstanceId, index: usize) -> Func {
    match store.exports(instance)[index] {
        Extern::Func(func) => func,
        _ => panic!("not a function"),
    }
}

fn collect(store: &mut Store, roots: &[Reached]) {
    for root in roots {
        store.mark(*root, &mut |_| {});
    }
    store.mark_stack(&mut |_| {});
    store.sweep();
}

#[test]
fn hosts_can_call_back() {
    let mut store = Store::new();
    let ty = FuncType { params: [ValType::I32].into(), results: [ValType::I32].into() };
    let host = store.new_host_function(ty, 7);
    let source = r#"(module
        (import "" "" (func $host (param i32) (result i32)))
        (func (export "outer") (param i32) (result i32)
            (i32.add (i32.const 1) (call $host (local.get 0))))
        (func (export "inner") (param i32) (result i32) (i32.mul (local.get 0) (local.get 0))))"#;
    let instance = instance(&mut store, source, &[Extern::Func(host)]);
    let (outer, inner) = (func(&store, instance, 0), func(&store, instance, 1));
    assert_eq!(store.call(outer, &[5]), Outcome::Call { func: host, id: 7 });
    assert_eq!(store.arguments(host), [5]);
    // While the host is at it, it uses the same store.
    assert_eq!(store.call(inner, &[6]), Outcome::Done);
    let result = store.results(1)[0];
    assert_eq!(store.finish_call(&[result]), Outcome::Done);
    assert_eq!(store.results(1), [37]);
}

#[test]
fn hosts_can_throw_and_give_up() {
    let mut store = Store::new();
    let host = store.new_host_function(FuncType::default(), 0);
    let tag = store.new_tag(&[ValType::EXTERN]);
    let source = r#"(module
        (import "" "f" (func $host))
        (import "" "t" (tag $tag (param externref)))
        (func (export "run") (result externref)
            (block $caught (result externref)
                (try_table (catch $tag $caught) (call $host))
                (ref.null extern))))"#;
    let instance = instance(&mut store, source, &[Extern::Func(host), Extern::Tag(tag)]);
    let run = func(&store, instance, 0);
    store.call(run, &[]);
    let value = Ref::Extern(3).to_bits();
    let exception = store.new_exception(tag, &[value]).to_bits();
    assert_eq!(store.throw(exception), Outcome::Done);
    assert_eq!(store.results(1), [value]);
    // Other tags are not caught.
    let other = store.new_tag(&[]);
    let exception = store.new_exception(other, &[]).to_bits();
    store.call(run, &[]);
    assert_eq!(store.throw(exception), Outcome::Exception(exception));
    store.call(run, &[]);
    store.abandon();
    assert_eq!(store.calling_instance(), None);
}

#[test]
fn endless_loops_can_be_stopped() {
    let mut store = Store::new();
    let instance = instance(&mut store, r#"(module (func (export "run") (loop (br 0))))"#, &[]);
    let run = func(&store, instance, 0);
    assert_eq!(store.call(run, &[]), Outcome::Interrupt);
    assert_eq!(store.resume(), Outcome::Interrupt);
    store.abandon();
    assert_eq!(store.call(run, &[]), Outcome::Interrupt);
}

#[test]
fn cycles_are_freed() {
    let mut store = Store::new();
    let source = r#"(module
        (type $node (struct (field (mut (ref null $node)))))
        (table (export "t") 1 funcref)
        (elem (i32.const 0) $run)
        (func $run (export "run") (local $a (ref null $node))
            (local.set $a (struct.new $node (struct.new_default $node)))
            (struct.set $node 0 (struct.get $node 0 (local.get $a)) (local.get $a))))"#;
    let instance = instance(&mut store, source, &[]);
    let run = func(&store, instance, 1);
    let before = store.count();
    assert_eq!(store.call(run, &[]), Outcome::Done);
    assert_eq!(store.count(), before + 2);
    // The table keeps the function, which keeps the instance.
    let table = Reached::from(store.exports(instance)[0]);
    collect(&mut store, &[table]);
    assert_eq!(store.count(), before);
    collect(&mut store, &[]);
    assert_eq!(store.count(), 0);
}

#[test]
fn references_on_the_stack_are_kept() {
    let mut store = Store::new();
    let host = store.new_host_function(FuncType::default(), 0);
    let source = r#"(module
        (type $box (struct (field i32)))
        (import "" "" (func $host))
        (func (export "run") (param i32) (result i32)
            (struct.new $box (local.get 0))
            (call $host)
            (struct.get $box 0)))"#;
    let instance = instance(&mut store, source, &[Extern::Func(host)]);
    let run = func(&store, instance, 0);
    store.call(run, &[42]);
    // Nothing but the call in progress keeps any of it.
    collect(&mut store, &[]);
    assert_eq!(store.finish_call(&[]), Outcome::Done);
    assert_eq!(store.results(1), [42]);
}

#[test]
fn memory_is_limited() {
    let mut store = Store::new();
    let large = module("(module (memory i64 0x100000))");
    assert_eq!(store.instantiate(&large, &[]), Err(LinkError::OutOfMemory));
    let half = module("(module (memory 0x8000))");
    let kept = store.instantiate(&half, &[]).unwrap();
    store.instantiate(&half, &[]).unwrap();
    assert_eq!(store.instantiate(&half, &[]), Err(LinkError::OutOfMemory));
    collect(&mut store, &[Reached::Instance(kept)]);
    store.instantiate(&half, &[]).unwrap();
}

#[test]
fn deep_recursion_traps() {
    let mut store = Store::new();
    let source = r#"(module
        (func $f (export "run") (param i32) (result i32) (call $f (i32.add (local.get 0) (i32.const 1)))))"#;
    let instance = instance(&mut store, source, &[]);
    let run = func(&store, instance, 0);
    assert_eq!(store.call(run, &[0]), Outcome::Trap(Trap::StackOverflow));
    assert_eq!(store.call(run, &[0]), Outcome::Trap(Trap::StackOverflow));
}

/// Branches that are too far for the short form.
#[test]
fn large_functions_work() {
    let filler = "(local.set 1 (i32.add (local.get 1) (local.get 0)))".repeat(40_000);
    let source = format!(
        r#"(module (func (export "run") (param i32) (result i32) (local i32)
            (loop $again
                (if (i32.lt_s (local.get 0) (i32.const 3))
                    (then {filler})
                    (else (return (local.get 1))))
                (local.set 0 (i32.add (local.get 0) (i32.const 1)))
                (br_if $again (i32.ne (local.get 0) (i32.const 9))))
            (i32.const -1)))"#
    );
    let mut store = Store::new();
    let instance = instance(&mut store, &source, &[]);
    let run = func(&store, instance, 0);
    assert_eq!(store.call(run, &[1]), Outcome::Done);
    assert_eq!(store.results(1), [120_000]);
}

/// Many functions are compiled on several threads, which must not show.
#[test]
fn large_modules_work() {
    let functions: String = (0..20_000)
        .map(|i| format!("(func (result i32) (i32.add (call {}) (i32.const 1)))", (i + 1).min(20_000)))
        .collect();
    let source =
        format!(r#"(module {functions} (func (result i32) (i32.const 5)) (export "run" (func 19000)))"#);
    let mut store = Store::new();
    let instance = instance(&mut store, &source, &[]);
    let run = func(&store, instance, 0);
    assert_eq!(store.call(run, &[]), Outcome::Done);
    assert_eq!(store.results(1), [1005]);
}

#[test]
fn garbage_is_no_module() {
    let bytes = |text: &[u8]| [b"\0asm\x01\0\0\0", text].concat();
    assert!(Module::new(&bytes(&[])).is_ok());
    // Counts that promise much more than there is.
    for section in 1..=12 {
        assert!(Module::new(&bytes(&[section, 5, 0xff, 0xff, 0xff, 0xff, 0x0f])).is_err());
    }
    // Bytes of a module that change at random never panic.
    let source = r#"(module (memory 1) (table 3 funcref) (global (mut i64) (i64.const 1)) (tag (param i32))
        (type $s (struct (field i8) (field (ref null $s))))
        (func (param i32 f64) (result i32) (local v128)
            (block (result i32) (try_table (catch 0 0) (br_table 0 0 1 (i32.const 1) (local.get 0))) (i32.const 1))
            (if (result i32) (then (i32.load offset=100000 (local.get 0))) (else (call_indirect (i32.const 1)) (i32.const 3))))
        (func (drop (struct.get_s $s 0 (struct.new $s (i32.const 1) (ref.null $s))))))"#;
    let buffer = wast::parser::ParseBuffer::new(source).unwrap();
    let bytes = wast::parser::parse::<wast::Wat>(&buffer).unwrap().encode().unwrap();
    let mut random = 1_u64;
    for _ in 0..200_000 {
        let mut bytes = bytes.clone();
        for _ in 0..3 {
            random ^= random << 13;
            random ^= random >> 7;
            random ^= random << 17;
            let at = 8 + random as usize % (bytes.len() - 8);
            bytes[at] = (random >> 32) as u8;
        }
        let Ok(module) = Module::new(&bytes) else { continue };
        let mut store = Store::new();
        if let Ok(instance) = store.instantiate(&Arc::new(module), &[]) {
            let _ = store.start_function(instance);
        }
    }
}

/// Several instructions become one operation where nothing can tell.
#[test]
fn merged_operations_do_the_same() {
    let bodies = [
        // Counts up, by a slot and by constants.
        (
            "(loop (local.set 1 (i32.add (local.get 1) (i32.const 3)))
                (local.set 2 (i32.add (local.get 2) (i32.const 1)))
                (br_if 0 (i32.lt_u (local.get 1) (local.get 0)))) (local.get 2)",
            [(0, 1), (3, 1), (10, 4), (100, 34)],
        ),
        // Down to zero, and signed.
        (
            "(local.set 1 (i32.const 5))
            (loop (local.set 2 (i32.add (local.get 2) (local.get 0)))
                (br_if 0 (local.tee 1 (i32.sub (local.get 1) (i32.const 1)))))
            (loop (local.set 1 (i32.add (local.get 1) (i32.const -2)))
                (br_if 0 (i32.gt_s (local.get 1) (i32.const -7)))) (i32.add (local.get 1) (local.get 2))",
            [(0, -8), (1, -3), (10, 42), (-1, -13)],
        ),
        // One way skips the addition, but not the comparison.
        (
            "(block (br_if 0 (i32.eqz (local.get 0)))
                (local.set 1 (i32.add (local.get 1) (i32.const 4))))
            (if (result i32) (i32.lt_s (local.get 1) (i32.const 4))
                (then (i32.const 100)) (else (local.get 1)))",
            [(0, 100), (1, 4), (2, 4), (-1, 4)],
        ),
        // The limit changes along with the number.
        (
            "(local.set 1 (local.get 0))
            (local.set 1 (i32.add (local.get 1) (i32.const 1)))
            (if (result i32) (i32.ne (local.get 1) (local.get 1)) (then (i32.const 1)) (else (local.get 1)))",
            [(0, 1), (1, 2), (-1, 0), (7, 8)],
        ),
        // Shifted, on either side, and with itself.
        (
            "(local.set 1 (i32.add (local.get 0) (i32.shl (local.get 0) (i32.const 2))))
            (local.set 1 (i32.add (i32.shl (local.get 1) (i32.const 1)) (local.get 0)))
            (i32.add (i32.shl (local.get 1) (i32.const 3)) (i32.shl (local.get 0) (i32.const 3)))",
            [(0, 0), (1, 96), (-1, -96), (100, 9600)],
        ),
        // Rounds twice, unlike a fused multiplication.
        (
            "(i32.trunc_sat_f64_s (f64.mul (f64.const 0x1p60) (f64.add
                (f64.mul (f64.const 0x1.0000001p0) (f64.const 0x1.0000001p0))
                (f64.sub (f64.convert_i32_s (i32.mul (local.get 0) (i32.const 0))) (f64.const 0x1.0000002p0)))))",
            [(0, 0), (1, 0), (2, 0), (3, 0)],
        ),
    ];
    for (body, cases) in bodies {
        let mut store = Store::new();
        let source =
            format!(r#"(module (func (export "run") (param i32) (result i32) (local i32 i32) {body}))"#);
        let instance = instance(&mut store, &source, &[]);
        let run = func(&store, instance, 0);
        for (argument, expected) in cases {
            let mut outcome = store.call(run, &[u64::from(argument as u32)]);
            while outcome == Outcome::Interrupt {
                outcome = store.resume();
            }
            assert_eq!(outcome, Outcome::Done);
            assert_eq!(store.results(1)[0] as u32 as i32, expected, "{body} with {argument}");
        }
    }
}

#[test]
fn calls_can_be_set_aside() {
    let mut store = Store::new();
    let ty = FuncType { params: [ValType::I32].into(), results: [ValType::I32].into() };
    let host = store.new_host_function(ty, 0);
    let source = r#"(module
        (import "m" "f" (func $host (param i32) (result i32)))
        (func $deep (param i32 i32) (result i32)
            (if (result i32) (local.get 0)
                (then (i32.add (local.get 1) (call $deep (i32.sub (local.get 0) (i32.const 1)) (local.get 1))))
                (else (call $host (local.get 1)))))
        (func (export "run") (param i32 i32) (result i32) (call $deep (local.get 0) (local.get 1))))"#;
    let instance = instance(&mut store, source, &[Extern::Func(host)]);
    let run = func(&store, instance, 0);
    let mut waiting = Vec::new();
    for (depth, number) in [(3, 5), (10, 1), (0, 9)] {
        assert_eq!(store.call(run, &[depth, number]), Outcome::Call { func: host, id: 0 });
        assert_eq!(store.arguments(host), [number]);
        waiting.push((depth * number, store.suspend().unwrap()));
    }
    // One goes on within another, at another place of the stack.
    let (first, suspension) = waiting.remove(1);
    store.restore(suspension).unwrap();
    for (sum, suspension) in waiting {
        store.restore(suspension).unwrap();
        assert_eq!(store.finish_call(&[100]), Outcome::Done);
        assert_eq!(store.results(1), [sum + 100]);
    }
    assert_eq!(store.finish_call(&[7]), Outcome::Done);
    assert_eq!(store.results(1), [first + 7]);
}
