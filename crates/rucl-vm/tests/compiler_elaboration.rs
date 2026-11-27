//! Milestone 5.1 TDD Tests: Compiler Elaboration, Interval/Union Inference,
//! `DECLAIM FTYPE`/`INLINE`/`NOTINLINE`, `PROCLAIM OPTIMIZE`, and `rustc`-style Optimization Notes.

use rucl_vm::Vm;

#[test]
fn declaim_ftype_and_proclaim_propagate_to_inferred_type_and_jit() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            r#"(progn
                 (declaim (ftype (function ((integer 0 100) (integer 10 20)) (integer 10 220)) score))
                 (proclaim '(optimize (speed 3)))
                 (defun score (x y)
                   (+ (* x 2) y))
                 (list (score 50 15)
                       (rucl-ext:inferred-type 'score)))"#,
        )
        .unwrap();
    assert_eq!(vm.heap.prin1(res), "(115 \"(INTEGER 10 220)\")");

    // Verify `declared_fixnum_params` bitmask was populated from `DECLAIM FTYPE` for both `x` (bit 0) and `y` (bit 1).
    let score_sym = vm
        .heap
        .symbols
        .find_in(vm.heap.symbols.current_pkg, "SCORE")
        .unwrap();
    let fn_val = vm.heap.symbols.get(score_sym).function;
    let bc_idx = match fn_val.as_function().unwrap() {
        (2, bc) => bc,
        (0, c_idx) => vm.closures[c_idx as usize].compiled_bc.unwrap(),
        other => panic!("unexpected SCORE function representation: {other:?}"),
    };
    assert_eq!(vm.bytecode_chunks[bc_idx as usize].declared_fixnum_params & 0b11, 0b11);
}

#[test]
fn flow_sensitive_branch_refinement_and_union_types() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            r#"(progn
                 (defun maybe-inc (x)
                   (if (integerp x) (+ x 1) nil))
                 (defun pick-num (flag)
                   (if flag 10 20))
                 (defun safe-car (x)
                   (declare (optimize (speed 3)))
                   (if (consp x) (car x) nil))
                 (defun refined-arith (x)
                   (declare (optimize (speed 3)))
                   (if (integerp x) (+ x 1) 0))
                 (list (maybe-inc 41)
                       (maybe-inc "no")
                       (rucl-ext:inferred-type 'maybe-inc)
                       (pick-num t)
                       (pick-num nil)
                       (rucl-ext:inferred-type 'pick-num)
                       (safe-car '(99 100))
                       (safe-car nil)
                       (refined-arith 9)
                       (refined-arith :nope)
                       (search "GENERIC-ARITH" (rucl-ext:compiler-notes 'refined-arith))))"#,
        )
        .unwrap();
    assert_eq!(
        vm.heap.prin1(res),
        "(42 NIL \"(OR FIXNUM NULL)\" 10 20 \"(INTEGER 10 20)\" 99 NIL 10 0 NIL)"
    );
}

#[test]
fn optimization_notes_human_and_json_under_speed_3() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            r#"(progn
                 (defun slow-add (x y)
                   (declare (optimize (speed 3)))
                   (+ x y))
                 (defun fast-add (x y)
                   (declare (optimize (speed 3))
                            (type fixnum x y))
                   (+ x y))
                 (let ((slow-human (rucl-ext:compiler-notes 'slow-add))
                       (slow-json (rucl-ext:compiler-notes-json 'slow-add))
                       (fast-human (rucl-ext:compiler-notes 'fast-add)))
                   (list (slow-add 10 32)
                         (fast-add 10 32)
                         (not (null (search "GENERIC-ARITH" slow-human)))
                         (not (null (search "(declare (type fixnum" slow-human)))
                         (not (null (search "\"kind\":\"GENERIC-ARITH\"" slow-json)))
                         (not (null (search "\"function\":\"SLOW-ADD\"" slow-json)))
                         (not (null (search "\"suggestion\"" slow-json)))
                         (null (search "GENERIC-ARITH" fast-human)))))"#,
        )
        .unwrap();
    assert_eq!(vm.heap.prin1(res), "(42 42 T T T T T T)");
}

#[test]
fn declaim_inline_and_notinline_transform() {
    let mut vm = Vm::new();
    let res = vm
        .eval_str(
            r#"(progn
                 (declaim (inline sq-inline))
                 (defun sq-inline (x)
                   (* x x))
                 (defun sum-sq (a b)
                   (declare (optimize (speed 3)))
                   (+ (sq-inline a) (sq-inline b)))
                 (declaim (notinline no-inl))
                 (defun no-inl (x)
                   (+ x 1))
                 (defun call-no-inl (x)
                   (declare (optimize (speed 3)))
                   (no-inl x))
                 (let ((before-redef (call-no-inl 10))
                       (inl-notes (rucl-ext:compiler-notes 'sum-sq))
                       (no-inl-notes (rucl-ext:compiler-notes 'call-no-inl)))
                   (defun no-inl (x)
                     (+ x 100))
                   (list (sum-sq 3 4)
                         before-redef
                         (call-no-inl 10)
                         (not (null (search "INLINED-CALL" inl-notes)))
                         (not (null (search "SQ-INLINE" inl-notes)))
                         (null (search "INLINED-CALL" no-inl-notes)))))"#,
        )
        .unwrap();
    assert_eq!(vm.heap.prin1(res), "(25 11 110 T T T)");
}
