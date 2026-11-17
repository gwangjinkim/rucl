//! VM bytecode, tight loop, and CoW heap snapshot/rollback microbenchmarks.

use std::time::Instant;

use rucl_vm::Vm;

fn bench_gabriel_vm_bytecode_clos_and_snapshots() {
    let mut vm = Vm::new();

    // 1. Gabriel TAK(18, 12, 6) — 63,609 recursive function calls
    vm.eval_str(
        "(defun tak (x y z)
           (if (<= x y)
               z
               (tak (tak (- x 1) y z)
                    (tak (- y 1) z x)
                    (tak (- z 1) x y))))
         (compile 'tak)",
    )
    .unwrap();
    let t0 = Instant::now();
    let tak_res = vm.eval_str("(tak 18 12 6)").unwrap();
    let tak_elapsed = t0.elapsed();
    assert_eq!(tak_res.as_fixnum(), Some(7));
    println!(
        "[BENCH] Gabriel TAK(18,12,6) [63,609 recursive calls, Tier-1 Bytecode]: {:?} ({:.1} ns/call)",
        tak_elapsed,
        tak_elapsed.as_nanos() as f64 / 63_609.0
    );

    // 2. Tight Loop Summation (1,000,000 iterations in Tier-1 Bytecode)
    vm.eval_str(
        "(defun sum-loop (n)
           (let ((i 0) (acc 0))
             (tagbody
               top
               (if (<= i n)
                   (progn
                     (setq acc (+ acc i))
                     (setq i (+ i 1))
                     (go top))))
             acc))
         (compile 'sum-loop)",
    )
    .unwrap();
    let t1 = Instant::now();
    let sum_res = vm.eval_str("(sum-loop 1000000)").unwrap();
    let sum_elapsed = t1.elapsed();
    assert_eq!(sum_res.as_fixnum(), Some(500_000_500_000));
    println!(
        "[BENCH] 1,000,000 Loop Iterations (Tier-1 Bytecode): {:?} ({:.2} ns/iter)",
        sum_elapsed,
        sum_elapsed.as_nanos() as f64 / 1_000_000.0
    );

    // 3. AI-Agent Heap Snapshot & Rollback (10,000 CoW world branches)
    let t2 = Instant::now();
    for _ in 0..10_000 {
        let snap = vm.heap.snapshot();
        let _ = vm
            .heap
            .cons(rucl_core::Value::from_fixnum(1), rucl_core::Value::NIL);
        vm.heap.rollback(snap);
    }
    let snap_elapsed = t2.elapsed();
    println!(
        "[BENCH] 10,000 Heap Snapshot + Rollback cycles: {:?} ({:.1} ns/cycle)",
        snap_elapsed,
        snap_elapsed.as_nanos() as f64 / 10_000.0
    );

    // 4. Cached .fasl LOAD vs .lisp source LOAD (50-function module)
    let dir = std::env::temp_dir().join("rucl_bench_fasl");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let lisp_path = dir.join("mod50.lisp");
    let fasl_path = dir.join("mod50.fasl");
    use std::fmt::Write as _;
    let mut src = String::from("(defpackage :b50 (:use :cl))\n(in-package :b50)\n");
    for i in 0..50 {
        let _ = writeln!(
            src,
            "(defun f{i} (x) (declare (type fixnum x)) (the fixnum (+ (* x 3) {i})))"
        );
    }
    std::fs::write(&lisp_path, &src).unwrap();
    let lisp_str = lisp_path.to_string_lossy().replace('\\', "/");
    let fasl_str = fasl_path.to_string_lossy().replace('\\', "/");

    let mut vm_cf = Vm::new();
    let t_cf = Instant::now();
    vm_cf
        .eval_str(&format!("(compile-file \"{lisp_str}\")"))
        .unwrap();
    let cf_elapsed = t_cf.elapsed();

    let mut vm_src = Vm::new();
    let t_src = Instant::now();
    vm_src.eval_str(&format!("(load \"{lisp_str}\")")).unwrap();
    let src_elapsed = t_src.elapsed();

    let mut vm_fasl = Vm::new();
    let t_fasl = Instant::now();
    vm_fasl.eval_str(&format!("(load \"{fasl_str}\")")).unwrap();
    let fasl_elapsed = t_fasl.elapsed();

    assert_eq!(vm_fasl.eval_str("(b50::f49 10)").unwrap().as_fixnum(), Some(79));
    println!(
        "[BENCH] 50-fn module: COMPILE-FILE={:?}, LOAD .lisp={:?}, LOAD .fasl={:?}",
        cf_elapsed, src_elapsed, fasl_elapsed
    );
    let _ = std::fs::remove_dir_all(&dir);
}

fn main() {
    bench_gabriel_vm_bytecode_clos_and_snapshots();
}
