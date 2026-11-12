//! Core cons-arena and nursery GC throughput microbenchmark.

use std::time::Instant;

use rucl_core::{ConsArena, Value};

fn bench_cons_nursery_and_gc_throughput() {
    let mut arena = ConsArena::with_nursery_capacity(131_072);
    let iterations = 10_000_000_u64;
    let start = Instant::now();
    let mut acc = Value::NIL;
    for i in 0..iterations {
        if arena.nursery_is_full() {
            // Keep only a tiny 4-element list alive across each 2MB nursery cycle!
            let mut keep = Value::NIL;
            for k in 0..4 {
                keep = arena.cons(Value::from_fixnum(k), keep);
            }
            let mut roots = [keep];
            arena.collect_nursery(&mut roots);
            acc = roots[0];
        }
        acc = arena.cons(Value::from_fixnum(i as i64), acc);
    }
    let elapsed = start.elapsed();
    let ns_per_cons = elapsed.as_nanos() as f64 / iterations as f64;
    println!(
        "[BENCH] 10,000,000 cons + 76 minor GCs: {:?} ({:.2} ns/cons, old_len: {})",
        elapsed,
        ns_per_cons,
        arena.old_len()
    );
    assert!(ns_per_cons < 10.0);
}

fn main() {
    bench_cons_nursery_and_gc_throughput();
}
