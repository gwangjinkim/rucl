#![cfg(target_arch = "aarch64")]

use rucl_core::Value;
use rucl_jit::{JitCmp, JitOp, JitProgram, compile_jit};

#[test]
fn jit_compiles_and_executes_sum_loop_and_negative_fixnums() {
    // (defun sum-loop (n)
    //   (let ((s 0) (n2 n) (i 0))
    //     (tagbody loop (when (>= i n2) (go done)) (setq s (+ s i)) (setq i (+ i 1)) (go loop) done)
    //     s))
    let program = JitProgram {
        arity: 1,
        ops: vec![
            JitOp::Const(Value::from_fixnum(0)), // slot 1 = s
            JitOp::GetLocal(0),                  // slot 2 = n2
            JitOp::Const(Value::from_fixnum(0)), // slot 3 = i
            // pc 3: loop head
            JitOp::JumpIfNotCmpLocal {
                cmp: JitCmp::Ge,
                lhs: 3,
                rhs: 2,
                target: 6,
            },
            JitOp::Truncate(4),
            JitOp::Jump(9),
            // pc 6: loop body
            JitOp::AddAssignLocal { dst: 1, rhs: 3 },
            JitOp::AddConstAssignLocal {
                dst: 3,
                imm: Value::from_fixnum(1),
            },
            JitOp::Jump(3),
            // pc 9: done
            JitOp::GetLocal(1),
            JitOp::TrimLocals(1),
            JitOp::Return,
        ],
    };

    let code = compile_jit(&program).expect("aarch64 should compile sum-loop");
    assert_eq!(
        code.call(&[Value::from_fixnum(200_000)]),
        Some(Value::from_fixnum(19_999_900_000))
    );
    assert_eq!(
        code.call(&[Value::from_fixnum(0)]),
        Some(Value::from_fixnum(0))
    );
    assert_eq!(
        code.call(&[Value::from_fixnum(-10)]),
        Some(Value::from_fixnum(0))
    );
    // Non-fixnum operand must cleanly deopt (return None)
    assert_eq!(code.call(&[Value::NIL]), None);
    assert_eq!(code.call(&[Value::from_f32(10.0)]), None);
}

#[test]
fn jit_compiles_recursive_tak_and_tail_call_self() {
    // (defun tak (x y z) (if (<= x y) z (tak (tak (- x 1) y z) (tak (- y 1) z x) (tak (- z 1) x y))))
    let tak = JitProgram {
        arity: 3,
        ops: vec![
            JitOp::JumpIfNotCmpLocal {
                cmp: JitCmp::Le,
                lhs: 0,
                rhs: 1,
                target: 3,
            },
            JitOp::GetLocal(2),
            JitOp::Return,
            JitOp::SubLocalConst {
                slot: 0,
                imm: Value::from_fixnum(1),
            },
            JitOp::GetLocal(1),
            JitOp::GetLocal(2),
            JitOp::CallSelf(3),
            JitOp::SubLocalConst {
                slot: 1,
                imm: Value::from_fixnum(1),
            },
            JitOp::GetLocal(2),
            JitOp::GetLocal(0),
            JitOp::CallSelf(3),
            JitOp::SubLocalConst {
                slot: 2,
                imm: Value::from_fixnum(1),
            },
            JitOp::GetLocal(0),
            JitOp::GetLocal(1),
            JitOp::CallSelf(3),
            JitOp::TailCallSelf(3),
            JitOp::Return,
        ],
    };

    let tak_code = compile_jit(&tak).expect("aarch64 should compile tak");
    assert_eq!(
        tak_code.call(&[
            Value::from_fixnum(18),
            Value::from_fixnum(12),
            Value::from_fixnum(6),
        ]),
        Some(Value::from_fixnum(7))
    );
    // Negative fixnums and deopt inside deep nested self-calls
    // SBCL oracle: (tak -2 -4 -6) => -5
    assert_eq!(
        tak_code.call(&[
            Value::from_fixnum(-2),
            Value::from_fixnum(-4),
            Value::from_fixnum(-6),
        ]),
        Some(Value::from_fixnum(-5))
    );
    // Mixed fixnum + single-float now executes natively; non-numbers still deopt cleanly.
    assert_eq!(
        tak_code.call(&[
            Value::from_fixnum(10),
            Value::from_fixnum(5),
            Value::from_f32(1.0),
        ]),
        Some(Value::from_fixnum(5))
    );
    assert_eq!(
        tak_code.call(&[Value::from_fixnum(10), Value::from_fixnum(5), Value::NIL]),
        None
    );

    // (defun sum-tail (n acc) (if (<= n 0) acc (sum-tail (- n 1) (+ acc n))))
    let sum_tail = JitProgram {
        arity: 2,
        ops: vec![
            JitOp::JumpIfNotCmpLocalConst {
                cmp: JitCmp::Le,
                lhs: 0,
                imm: Value::from_fixnum(0),
                target: 3,
            },
            JitOp::GetLocal(1),
            JitOp::Return,
            JitOp::SubLocalConst {
                slot: 0,
                imm: Value::from_fixnum(1),
            },
            JitOp::AddLocalLocal { lhs: 1, rhs: 0 },
            JitOp::TailCallSelf(2),
            JitOp::Return,
        ],
    };
    let tail_code = compile_jit(&sum_tail).expect("aarch64 should compile sum-tail");
    assert_eq!(
        tail_code.call(&[Value::from_fixnum(200_000), Value::from_fixnum(0)]),
        Some(Value::from_fixnum(20_000_100_000))
    );
}

#[test]
fn jit_arithmetic_overflow_and_spilled_slots_deopt_soundly() {
    // 1. Add overflow: MOST_POSITIVE_FIXNUM + 1 -> deopt (None)
    let add_fn = JitProgram {
        arity: 2,
        ops: vec![
            JitOp::GetLocal(0),
            JitOp::GetLocal(1),
            JitOp::Add2,
            JitOp::Return,
        ],
    };
    let add_code = compile_jit(&add_fn).expect("compile add2");
    assert_eq!(
        add_code.call(&[
            Value::from_fixnum(Value::MOST_POSITIVE_FIXNUM - 5),
            Value::from_fixnum(5),
        ]),
        Some(Value::from_fixnum(Value::MOST_POSITIVE_FIXNUM))
    );
    assert_eq!(
        add_code.call(&[
            Value::from_fixnum(Value::MOST_POSITIVE_FIXNUM),
            Value::from_fixnum(1),
        ]),
        None
    );

    // 2. Sub underflow: MOST_NEGATIVE_FIXNUM - 1 -> deopt (None)
    let sub_fn = JitProgram {
        arity: 2,
        ops: vec![
            JitOp::GetLocal(0),
            JitOp::GetLocal(1),
            JitOp::Sub2,
            JitOp::Return,
        ],
    };
    let sub_code = compile_jit(&sub_fn).expect("compile sub2");
    assert_eq!(
        sub_code.call(&[
            Value::from_fixnum(Value::MOST_NEGATIVE_FIXNUM),
            Value::from_fixnum(1),
        ]),
        None
    );

    // 3. Mul exactness & 61-bit overflow -> deopt (None)
    let mul_fn = JitProgram {
        arity: 2,
        ops: vec![
            JitOp::GetLocal(0),
            JitOp::GetLocal(1),
            JitOp::Mul2,
            JitOp::Return,
        ],
    };
    let mul_code = compile_jit(&mul_fn).expect("compile mul2");
    assert_eq!(
        mul_code.call(&[Value::from_fixnum(-7), Value::from_fixnum(6)]),
        Some(Value::from_fixnum(-42))
    );
    assert_eq!(
        mul_code.call(&[
            Value::from_fixnum(1_i64 << 40),
            Value::from_fixnum(1_i64 << 25),
        ]),
        None
    );

    // 4. Deep stack frame exceeding 10 callee-saved registers (>= 14 slots) works via spill slots
    let mut ops = Vec::new();
    for _ in 0..14 {
        ops.push(JitOp::GetLocal(0));
    }
    for _ in 0..13 {
        ops.push(JitOp::Add2);
    }
    ops.push(JitOp::Return);
    let spill_fn = JitProgram { arity: 1, ops };
    let spill_code = compile_jit(&spill_fn).expect("compile spilled frame");
    assert_eq!(
        spill_code.call(&[Value::from_fixnum(3)]),
        Some(Value::from_fixnum(42))
    );

    // 5. Boolean & comparison value materialization (`Eq2`, `Cmp2`, `Not`, `JumpIfNil`, `JumpIfTruthy`)
    let cmp_fixed = JitProgram {
        arity: 2,
        ops: vec![
            JitOp::GetLocal(0),
            JitOp::GetLocal(1),
            JitOp::Eq2,
            JitOp::JumpIfNil(6),
            JitOp::True,
            JitOp::Return,
            JitOp::GetLocal(0),
            JitOp::GetLocal(1),
            JitOp::Cmp2(JitCmp::Lt),
            JitOp::Not,
            JitOp::JumpIfTruthy(13),
            JitOp::Nil,
            JitOp::Return,
            JitOp::True,
            JitOp::Return,
        ],
    };
    let cmp_code = compile_jit(&cmp_fixed).expect("compile cmp/eq/not");
    assert_eq!(cmp_code.call(&[Value::NIL, Value::NIL]), Some(Value::T));
    assert_eq!(
        cmp_code.call(&[Value::from_fixnum(3), Value::from_fixnum(5)]),
        Some(Value::NIL)
    );
    assert_eq!(
        cmp_code.call(&[Value::from_fixnum(5), Value::from_fixnum(3)]),
        Some(Value::T)
    );
    assert_eq!(cmp_code.call(&[Value::from_fixnum(5), Value::T]), None);
}

#[cfg(target_arch = "aarch64")]
#[test]
fn jit_compiles_cons_car_cdr_list_loop_and_deopt_rollback() {
    use rucl_core::ConsArena;
    use rucl_jit::{JitCmp, JitOp, JitProgram, compile_jit};

    // Build linked list of n integers `(0..n)` in nursery, then sum all cars via Car/Cdr loop:
    // slots: 0 = n, 1 = lst, 2 = i, 3 = sum
    let list_sum = JitProgram {
        arity: 1,
        ops: vec![
            JitOp::Nil,                          // 0: lst
            JitOp::Const(Value::from_fixnum(0)), // 1: i
            JitOp::Const(Value::from_fixnum(0)), // 2: sum
            JitOp::JumpIfNotCmpLocal {
                // 3: while i < n
                cmp: JitCmp::Lt,
                lhs: 2,
                rhs: 0,
                target: 10,
            },
            JitOp::GetLocal(2),    // 4
            JitOp::GetLocal(1),    // 5
            JitOp::Cons,           // 6
            JitOp::PopSetLocal(1), // 7: lst = (cons i lst)
            JitOp::AddConstAssignLocal {
                // 8
                dst: 2,
                imm: Value::from_fixnum(1),
            },
            JitOp::Jump(3),        // 9
            JitOp::GetLocal(1),    // 10: while lst != nil
            JitOp::JumpIfNil(21),  // 11
            JitOp::GetLocal(1),    // 12
            JitOp::Car,            // 13
            JitOp::GetLocal(3),    // 14
            JitOp::Add2,           // 15
            JitOp::PopSetLocal(3), // 16
            JitOp::GetLocal(1),    // 17
            JitOp::Cdr,            // 18
            JitOp::PopSetLocal(1), // 19
            JitOp::Jump(10),       // 20
            JitOp::GetLocal(3),    // 21
            JitOp::Return,         // 22
        ],
    };
    let code = compile_jit(&list_sum).expect("compile list_sum");

    let mut arena = ConsArena::with_nursery_capacity(1024);
    let n = Value::from_fixnum(100);
    let res = {
        let (nursery, old, total) = arena.jit_buffers_mut(0);
        code.call_with_arena(&[n], nursery, old, total, &[])
    };
    assert_eq!(res, Some(Value::from_fixnum(4950)));
    assert_eq!(arena.nursery_len(), 100);
    assert_eq!(arena.total_cons_allocated, 100);

    // Exhausting nursery capacity must deopt cleanly AND leave nursery rolled back atomically!
    let mut tiny = ConsArena::with_nursery_capacity(10);
    let tiny_res = {
        let (nursery, old, total) = tiny.jit_buffers_mut(0);
        code.call_with_arena(&[Value::from_fixnum(50)], nursery, old, total, &[])
    };
    assert_eq!(tiny_res, None);
    assert_eq!(tiny.nursery_len(), 0);
    assert_eq!(tiny.total_cons_allocated, 0);

    // Car/Cdr NIL semantics, Old-gen read, and TYPE-ERROR deopt on non-list
    let car_fn = compile_jit(&JitProgram {
        arity: 1,
        ops: vec![JitOp::GetLocal(0), JitOp::Car, JitOp::Return],
    })
    .expect("compile car");
    let cdr_fn = compile_jit(&JitProgram {
        arity: 1,
        ops: vec![JitOp::GetLocal(0), JitOp::Cdr, JitOp::Return],
    })
    .expect("compile cdr");

    let old_cell = arena.cons_old(Value::from_fixnum(77), Value::from_fixnum(88));
    let (nursery, old, total) = arena.jit_buffers_mut(0);
    assert_eq!(
        car_fn.call_with_arena(&[Value::NIL], nursery, old, total, &[]),
        Some(Value::NIL)
    );
    assert_eq!(
        cdr_fn.call_with_arena(&[Value::NIL], nursery, old, total, &[]),
        Some(Value::NIL)
    );
    assert_eq!(
        car_fn.call_with_arena(&[old_cell], nursery, old, total, &[]),
        Some(Value::from_fixnum(77))
    );
    assert_eq!(
        cdr_fn.call_with_arena(&[old_cell], nursery, old, total, &[]),
        Some(Value::from_fixnum(88))
    );
    assert_eq!(
        car_fn.call_with_arena(&[Value::from_fixnum(42)], nursery, old, total, &[]),
        None
    );
    assert_eq!(
        cdr_fn.call_with_arena(&[Value::from_fixnum(42)], nursery, old, total, &[]),
        None
    );
}

#[cfg(target_arch = "aarch64")]
#[test]
fn jit_compiles_external_cross_chunk_call_and_deopt() {
    use rucl_core::ConsArena;
    use rucl_jit::{JitCmp, JitOp, JitProgram, compile_jit};

    let step = compile_jit(&JitProgram {
        arity: 1,
        ops: vec![
            JitOp::GetLocal(0),
            JitOp::Const(Value::from_fixnum(1)),
            JitOp::Add2,
            JitOp::Return,
        ],
    })
    .expect("compile step");

    // Loop 0..n calling external step(s): slots 0=n, 1=s, 2=i
    let caller = compile_jit(&JitProgram {
        arity: 1,
        ops: vec![
            JitOp::Const(Value::from_fixnum(0)), // 0: s
            JitOp::Const(Value::from_fixnum(0)), // 1: i
            JitOp::JumpIfNotCmpLocal {
                // 2: while i < n
                cmp: JitCmp::Lt,
                lhs: 2,
                rhs: 0,
                target: 8,
            },
            JitOp::GetLocal(1), // 3
            JitOp::CallExtern {
                callee_idx: 0,
                argc: 1,
            }, // 4
            JitOp::PopSetLocal(1), // 5
            JitOp::AddConstAssignLocal {
                // 6
                dst: 2,
                imm: Value::from_fixnum(1),
            },
            JitOp::Jump(2),     // 7
            JitOp::GetLocal(1), // 8
            JitOp::Return,      // 9
        ],
    })
    .expect("compile caller");

    let mut arena = ConsArena::with_nursery_capacity(64);
    let entries = [step.internal_entry_addr()];
    let (nursery, old, total) = arena.jit_buffers_mut(0);

    assert_eq!(
        caller.call_with_arena(&[Value::from_fixnum(1000)], nursery, old, total, &entries),
        Some(Value::from_fixnum(1000))
    );
    // Uncompiled entry (0) or missing index -> clean deopt (None)
    assert_eq!(
        caller.call_with_arena(&[Value::from_fixnum(10)], nursery, old, total, &[0]),
        None
    );
    assert_eq!(
        caller.call_with_arena(&[Value::from_fixnum(10)], nursery, old, total, &[]),
        None
    );
}

#[cfg(target_arch = "aarch64")]
#[test]
fn jit_hoists_loop_guards_and_eliminates_redundant_checks_plus_consp_listp() {
    use rucl_core::ConsArena;
    use rucl_jit::{JitCmp, JitOp, JitProgram, compile_jit};

    // 1. Consp / Listp predicate test on nil, fixnum, symbol, nursery cons, old cons
    let pred_prog = compile_jit(&JitProgram {
        arity: 1,
        ops: vec![
            JitOp::GetLocal(0),
            JitOp::Consp,
            JitOp::GetLocal(0),
            JitOp::Listp,
            JitOp::Cons,
            JitOp::Return,
        ],
    })
    .expect("compile consp/listp");

    let mut arena = ConsArena::with_nursery_capacity(64);
    let old_pair = arena.cons_old(Value::from_fixnum(2), Value::NIL);
    let n2 = arena.cons(Value::from_fixnum(3), old_pair);
    let sym = Value::from_symbol_raw(7);

    let mut expected_pairs = Vec::new();
    for &input in &[Value::NIL, Value::from_fixnum(42), sym, old_pair, n2] {
        let (nursery, old, total) = arena.jit_buffers_mut(0);
        let res = pred_prog
            .call_with_arena(&[input], nursery, old, total, &[])
            .expect("consp/listp must not deopt");
        let cid = res.as_cons().expect("result cons");
        expected_pairs.push((arena.car(cid) == Value::T, arena.cdr(cid) == Value::T));
    }
    assert_eq!(
        expected_pairs,
        vec![
            (false, true),  // NIL: consp=nil, listp=t
            (false, false), // 42:  consp=nil, listp=nil
            (false, false), // sym: consp=nil, listp=nil
            (true, true),   // old cons
            (true, true),   // nursery cons
        ]
    );

    // 2. dolist + dotimes invariant-bound loop to exercise preheader guard hoisting,
    // branch fallthrough inversion (JumpIfNotCmpLocal -> Jump), and non-nil/cons mask elimination.
    // Slots: 0 = lst, 1 = limit, 2 = sum, 3 = i, 4 = cur
    let clean_prog = compile_jit(&JitProgram {
        arity: 2,
        ops: vec![
            JitOp::Const(Value::from_fixnum(0)), // 0: slot 2 = sum
            JitOp::Const(Value::from_fixnum(0)), // 1: slot 3 = i
            JitOp::GetLocal(0),                  // 2: slot 4 = cur
            JitOp::JumpIfNotCmpLocal {
                cmp: JitCmp::Lt,
                lhs: 3,
                rhs: 1,
                target: 7,
            }, // 3
            JitOp::AddConstAssignLocal {
                dst: 2,
                imm: Value::from_fixnum(1),
            }, // 4
            JitOp::AddConstAssignLocal {
                dst: 3,
                imm: Value::from_fixnum(1),
            }, // 5
            JitOp::Jump(3),                      // 6
            JitOp::GetLocal(4),                  // 7
            JitOp::JumpIfNil(18),                // 8
            JitOp::GetLocal(2),                  // 9
            JitOp::GetLocal(4),                  // 10
            JitOp::Car,                          // 11
            JitOp::Add2,                         // 12
            JitOp::PopSetLocal(2),               // 13
            JitOp::GetLocal(4),                  // 14
            JitOp::Cdr,                          // 15
            JitOp::PopSetLocal(4),               // 16
            JitOp::Jump(7),                      // 17
            JitOp::GetLocal(2),                  // 18
            JitOp::Return,                       // 19
        ],
    })
    .expect("compile hoisted loop");

    let mut list = Value::NIL;
    for k in 1..=10 {
        list = arena.cons(Value::from_fixnum(k), list);
    }
    let (nursery, old, total) = arena.jit_buffers_mut(0);
    // sum = 100 + (1+..+10) = 155
    assert_eq!(
        clean_prog.call_with_arena(&[list, Value::from_fixnum(100)], nursery, old, total, &[]),
        Some(Value::from_fixnum(155))
    );
    // Non-fixnum limit with empty list (0 iterations): preheader guard MUST deopt BEFORE skipping!
    assert_eq!(
        clean_prog.call_with_arena(&[Value::NIL, Value::NIL], nursery, old, total, &[]),
        None
    );
    // Negative limit (0 iterations) with fixnum limit: returns 0 without deopt
    assert_eq!(
        clean_prog.call_with_arena(
            &[Value::NIL, Value::from_fixnum(-5)],
            nursery,
            old,
            total,
            &[]
        ),
        Some(Value::from_fixnum(0))
    );
}

#[cfg(target_arch = "aarch64")]
#[test]
fn jit_supports_single_float_arith_cmp_and_nan_deopt() {
    use rucl_jit::{JitCmp, JitOp, JitProgram, compile_jit};

    let arith = compile_jit(&JitProgram {
        arity: 3,
        ops: vec![
            // ((x + y) - 1.25) * z
            JitOp::GetLocal(0),
            JitOp::GetLocal(1),
            JitOp::Add2,
            JitOp::Const(Value::from_f32(1.25)),
            JitOp::Sub2,
            JitOp::GetLocal(2),
            JitOp::Mul2,
            JitOp::Return,
        ],
    })
    .expect("compile single-float arith");

    let mut scratch = Vec::new();
    let mut total = 0_u64;
    let res = arith
        .call_with_arena(
            &[
                Value::from_f32(2.0),
                Value::from_f32(3.25),
                Value::from_f32(2.0),
            ],
            &mut scratch,
            &[],
            &mut total,
            &[],
        )
        .expect("single float arith result");
    assert_eq!(res.as_f32(), Some(8.0_f32));

    // Mixed float + fixnum promotes cleanly in native ARM64; non-numbers deopt!
    let mixed = arith
        .call_with_arena(
            &[
                Value::from_f32(2.0),
                Value::from_fixnum(3),
                Value::from_f32(2.0),
            ],
            &mut scratch,
            &[],
            &mut total,
            &[],
        )
        .expect("mixed single float + fixnum result");
    assert_eq!(mixed.as_f32(), Some(7.5_f32));
    assert_eq!(
        arith.call_with_arena(
            &[Value::from_f32(2.0), Value::NIL, Value::from_f32(2.0)],
            &mut scratch,
            &[],
            &mut total,
            &[],
        ),
        None
    );

    // Check all 5 comparisons including NaN behavior
    for (cmp, expect_1_2, expect_2_2) in [
        (JitCmp::Lt, true, false),
        (JitCmp::Le, true, true),
        (JitCmp::Gt, false, false),
        (JitCmp::Ge, false, true),
        (JitCmp::NumEq, false, true),
    ] {
        let p = compile_jit(&JitProgram {
            arity: 2,
            ops: vec![
                JitOp::GetLocal(0),
                JitOp::GetLocal(1),
                JitOp::Cmp2(cmp),
                JitOp::Return,
            ],
        })
        .expect("compile float cmp");
        assert_eq!(
            p.call_with_arena(
                &[Value::from_f32(1.0), Value::from_f32(2.0)],
                &mut scratch,
                &[],
                &mut total,
                &[]
            ),
            Some(if expect_1_2 { Value::T } else { Value::NIL }),
            "1.0 vs 2.0 for {cmp:?}"
        );
        assert_eq!(
            p.call_with_arena(
                &[Value::from_f32(2.0), Value::from_f32(2.0)],
                &mut scratch,
                &[],
                &mut total,
                &[]
            ),
            Some(if expect_2_2 { Value::T } else { Value::NIL }),
            "2.0 vs 2.0 for {cmp:?}"
        );
        assert_eq!(
            p.call_with_arena(
                &[Value::from_f32(f32::NAN), Value::from_f32(1.0)],
                &mut scratch,
                &[],
                &mut total,
                &[],
            ),
            Some(Value::NIL),
            "NaN must compare false for {cmp:?}"
        );
        // Mixed fixnum + float in Cmp2 compares natively; non-numbers deopt cleanly!
        assert_eq!(
            p.call_with_arena(
                &[Value::from_fixnum(1), Value::from_f32(2.0)],
                &mut scratch,
                &[],
                &mut total,
                &[]
            ),
            Some(if expect_1_2 { Value::T } else { Value::NIL }),
            "1 vs 2.0 for {cmp:?}"
        );
        assert_eq!(
            p.call_with_arena(
                &[Value::from_fixnum(1), Value::NIL],
                &mut scratch,
                &[],
                &mut total,
                &[]
            ),
            None
        );
    }

    // Also test JumpIfNotCmpLocal on floats and NaN (NaN must jump!)
    let branch_prog = compile_jit(&JitProgram {
        arity: 2,
        ops: vec![
            JitOp::JumpIfNotCmpLocal {
                cmp: JitCmp::Lt,
                lhs: 0,
                rhs: 1,
                target: 3,
            },
            JitOp::Const(Value::from_fixnum(11)),
            JitOp::Return,
            JitOp::Const(Value::from_fixnum(22)),
            JitOp::Return,
        ],
    })
    .expect("compile float branch");
    assert_eq!(
        branch_prog.call_with_arena(
            &[Value::from_f32(1.0), Value::from_f32(2.0)],
            &mut scratch,
            &[],
            &mut total,
            &[]
        ),
        Some(Value::from_fixnum(11))
    );
    assert_eq!(
        branch_prog.call_with_arena(
            &[Value::from_f32(f32::NAN), Value::from_f32(2.0)],
            &mut scratch,
            &[],
            &mut total,
            &[]
        ),
        Some(Value::from_fixnum(22))
    );
}

#[test]
fn jit_eql2_schar_length_inline_and_host_fallback() {
    use rucl_jit::{JitHost, JitHostCallResult, JitRuntimeCtx, host_op};

    struct MockHost {
        schar_calls: u32,
        len_calls: u32,
        eql_calls: u32,
        fail_on_error: bool,
    }
    impl JitHost for MockHost {
        fn host_call(
            &mut self,
            _ctx: &mut JitRuntimeCtx,
            op_kind: u32,
            _op_arg: u64,
            args: &[Value],
        ) -> Option<Value> {
            if self.fail_on_error {
                return None;
            }
            match op_kind {
                host_op::FALLBACK_SCHAR => {
                    self.schar_calls += 1;
                    Some(Value::from_char('Z'))
                }
                host_op::FALLBACK_LENGTH => {
                    self.len_calls += 1;
                    Some(Value::from_fixnum(99))
                }
                host_op::FALLBACK_EQL2 => {
                    self.eql_calls += 1;
                    Some(if args[0] != Value::NIL && args[1] != Value::NIL {
                        Value::T
                    } else {
                        Value::NIL
                    })
                }
                _ => None,
            }
        }
    }

    let schar_fn = compile_jit(&JitProgram {
        arity: 2,
        ops: vec![
            JitOp::GetLocal(0),
            JitOp::GetLocal(1),
            JitOp::Schar,
            JitOp::Return,
        ],
    })
    .expect("compile Schar");

    let len_fn = compile_jit(&JitProgram {
        arity: 1,
        ops: vec![JitOp::GetLocal(0), JitOp::Length, JitOp::Return],
    })
    .expect("compile Length");

    let eql_fn = compile_jit(&JitProgram {
        arity: 2,
        ops: vec![
            JitOp::GetLocal(0),
            JitOp::GetLocal(1),
            JitOp::Eql2,
            JitOp::Return,
        ],
    })
    .expect("compile Eql2");

    let mut host = MockHost {
        schar_calls: 0,
        len_calls: 0,
        eql_calls: 0,
        fail_on_error: false,
    };
    let mut nursery = Vec::new();
    let mut floats = Vec::new();
    let mut total = 0_u64;
    let short = Value::from_short_str("Abc9").unwrap();

    // ShortStr inline Schar must execute with 0 host calls!
    assert_eq!(
        schar_fn.call_with_host(
            &[short, Value::from_fixnum(2)],
            &mut nursery,
            &[],
            &mut total,
            &mut floats,
            &[],
            &mut host,
        ),
        JitHostCallResult::Value(Value::from_char('c'))
    );
    assert_eq!(host.schar_calls, 0);

    // Non-ShortStr falls back to host_op::FALLBACK_SCHAR!
    let heap_vec_str = Value::from_vector(1, 0);
    assert_eq!(
        schar_fn.call_with_host(
            &[heap_vec_str, Value::from_fixnum(0)],
            &mut nursery,
            &[],
            &mut total,
            &mut floats,
            &[],
            &mut host,
        ),
        JitHostCallResult::Value(Value::from_char('Z'))
    );
    assert_eq!(host.schar_calls, 1);

    // Inline NIL / ShortStr ASCII Length vs heap vector fallback
    assert_eq!(
        len_fn.call_with_host(
            &[Value::NIL],
            &mut nursery,
            &[],
            &mut total,
            &mut floats,
            &[],
            &mut host,
        ),
        JitHostCallResult::Value(Value::from_fixnum(0))
    );
    assert_eq!(
        len_fn.call_with_host(
            &[short],
            &mut nursery,
            &[],
            &mut total,
            &mut floats,
            &[],
            &mut host,
        ),
        JitHostCallResult::Value(Value::from_fixnum(4))
    );
    assert_eq!(host.len_calls, 0);
    assert_eq!(
        len_fn.call_with_host(
            &[heap_vec_str],
            &mut nursery,
            &[],
            &mut total,
            &mut floats,
            &[],
            &mut host,
        ),
        JitHostCallResult::Value(Value::from_fixnum(99))
    );
    assert_eq!(host.len_calls, 1);

    // Inline Eql2 for immediates vs host fallback for distinct heap-number handles
    assert_eq!(
        eql_fn.call_with_host(
            &[Value::from_fixnum(42), Value::from_fixnum(42)],
            &mut nursery,
            &[],
            &mut total,
            &mut floats,
            &[],
            &mut host,
        ),
        JitHostCallResult::Value(Value::T)
    );
    assert_eq!(
        eql_fn.call_with_host(
            &[Value::from_fixnum(42), Value::from_char('a')],
            &mut nursery,
            &[],
            &mut total,
            &mut floats,
            &[],
            &mut host,
        ),
        JitHostCallResult::Value(Value::NIL)
    );
    assert_eq!(host.eql_calls, 0);
    assert_eq!(
        eql_fn.call_with_host(
            &[Value::from_heap_number(0, 1), Value::from_heap_number(0, 2)],
            &mut nursery,
            &[],
            &mut total,
            &mut floats,
            &[],
            &mut host,
        ),
        JitHostCallResult::Value(Value::T)
    );
    assert_eq!(host.eql_calls, 1);
}

#[test]
fn jit_host_call_with_side_effects_no_replay_and_error_unwind() {
    use rucl_jit::{JitHost, JitHostCallResult, JitRuntimeCtx, host_op};

    struct SideEffectHost {
        side_effects: Vec<i64>,
        fallback_divs: u32,
        fail_next: bool,
    }
    impl JitHost for SideEffectHost {
        fn host_call(
            &mut self,
            _ctx: &mut JitRuntimeCtx,
            op_kind: u32,
            op_arg: u64,
            args: &[Value],
        ) -> Option<Value> {
            match op_kind {
                100 => {
                    if self.fail_next {
                        return None;
                    }
                    self.side_effects.push(args[0].as_fixnum().unwrap());
                    Some(Value::from_fixnum(op_arg as i64))
                }
                host_op::FALLBACK_DIV2 => {
                    self.fallback_divs += 1;
                    // Exact 3/2 placeholder value (e.g. encoded ratio/float or fixnum marker)
                    Some(Value::from_fixnum(777))
                }
                _ => None,
            }
        }
    }

    // Program runs side-effect HostCall(kind=100) THEN non-exact Div2 (3 / 2),
    // which MUST invoke FALLBACK_DIV2 via host without replaying HostCall(100)!
    let prog = compile_jit(&JitProgram {
        arity: 2,
        ops: vec![
            JitOp::GetLocal(0),
            JitOp::HostCall {
                kind: 100,
                argc: 1,
                pushes: 1,
                arg: 10,
            },
            JitOp::Pop,
            JitOp::GetLocal(0),
            JitOp::GetLocal(1),
            JitOp::Div2,
            JitOp::Return,
        ],
    })
    .expect("compile HostCall + Div2");

    let mut host = SideEffectHost {
        side_effects: Vec::new(),
        fallback_divs: 0,
        fail_next: false,
    };
    let mut nursery = Vec::new();
    let mut floats = Vec::new();
    let mut total = 0_u64;

    assert_eq!(
        prog.call_with_host(
            &[Value::from_fixnum(3), Value::from_fixnum(2)],
            &mut nursery,
            &[],
            &mut total,
            &mut floats,
            &[],
            &mut host,
        ),
        JitHostCallResult::Value(Value::from_fixnum(777))
    );
    assert_eq!(host.side_effects, vec![3]);
    assert_eq!(host.fallback_divs, 1);

    // Host signal/error unwind must stop immediately and return HostError!
    host.fail_next = true;
    assert_eq!(
        prog.call_with_host(
            &[Value::from_fixnum(9), Value::from_fixnum(2)],
            &mut nursery,
            &[],
            &mut total,
            &mut floats,
            &[],
            &mut host,
        ),
        JitHostCallResult::HostError
    );
}

#[test]
fn jit_large_frame_over_60_slots() {
    let mut ops = Vec::new();
    for i in 0..70_i64 {
        ops.push(JitOp::Const(Value::from_fixnum(i)));
    }
    // Slot 0 = arg0 (`5`), slots 1..=70 = `0..=69`.
    ops.push(JitOp::GetLocal(70));
    ops.push(JitOp::GetLocal(1));
    ops.push(JitOp::Add2);
    ops.push(JitOp::Return);
    let large = compile_jit(&JitProgram { arity: 1, ops }).expect("compile >60 slots");
    assert_eq!(
        large.call(&[Value::from_fixnum(5)]),
        Some(Value::from_fixnum(69))
    );
}

#[test]
fn jit_inline_aref_schar_length_and_set_elem_fast_paths() {
use rucl_core::Value;
    use rucl_jit::{JitHost, JitHostCallResult, JitRuntimeCtx, JitVecDesc, host_op};

    struct CountedHost {
        fallbacks: Vec<u32>,
    }
    impl JitHost for CountedHost {
        fn host_call(
            &mut self,
            _ctx: &mut JitRuntimeCtx,
            op_kind: u32,
            _op_arg: u64,
            _args: &[Value],
        ) -> Option<Value> {
            self.fallbacks.push(op_kind);
            match op_kind {
                host_op::FALLBACK_SCHAR => Some(Value::from_char('?')),
                host_op::FALLBACK_LENGTH => Some(Value::from_fixnum(999)),
                host_op::AREF => Some(Value::from_fixnum(-1)),
                host_op::SET_ELEM => Some(Value::T),
                _ => None,
            }
        }
    }

    let get_aref = compile_jit(&JitProgram {
        arity: 2,
        ops: vec![
            JitOp::GetLocal(0),
            JitOp::GetLocal(1),
            JitOp::Aref,
            JitOp::Return,
        ],
    })
    .expect("compile Aref");
    let get_schar = compile_jit(&JitProgram {
        arity: 2,
        ops: vec![
            JitOp::GetLocal(0),
            JitOp::GetLocal(1),
            JitOp::Schar,
            JitOp::Return,
        ],
    })
    .expect("compile Schar");
    let get_len = compile_jit(&JitProgram {
        arity: 1,
        ops: vec![JitOp::GetLocal(0), JitOp::Length, JitOp::Return],
    })
    .expect("compile Length");
    let set_elem_arr = compile_jit(&JitProgram {
        arity: 3,
        ops: vec![
            JitOp::GetLocal(0),
            JitOp::GetLocal(1),
            JitOp::GetLocal(2),
            JitOp::SetElem(0),
            JitOp::Return,
        ],
    })
    .expect("compile SetElem(0)");
    let set_elem_char = compile_jit(&JitProgram {
        arity: 3,
        ops: vec![
            JitOp::GetLocal(0),
            JitOp::GetLocal(1),
            JitOp::GetLocal(2),
            JitOp::SetElem(1),
            JitOp::Return,
        ],
    })
    .expect("compile SetElem(1)");

    let mut vec_elems = vec![
        Value::from_fixnum(10),
        Value::from_fixnum(20),
        Value::from_fixnum(30),
    ];
    let mut ascii_bytes = *b"hello-world";
    let descs = [
        JitVecDesc {
            ptr: vec_elems.as_mut_ptr().cast::<u8>(),
            len: vec_elems.len() as u32,
            kind: JitVecDesc::KIND_GENERAL,
        },
        JitVecDesc {
            ptr: ascii_bytes.as_mut_ptr(),
            len: ascii_bytes.len() as u32,
            kind: JitVecDesc::KIND_ASCII_STR,
        },
        JitVecDesc {
            ptr: std::ptr::null_mut(),
            len: 4,
            kind: JitVecDesc::KIND_INELIGIBLE,
        },
    ];

    let v_gen = Value::from_vector(0, 0);
    let v_str = Value::from_vector(1, 1);
    let v_inelig = Value::from_vector(1, 2);

    let mut nursery = Vec::new();
    let mut floats = Vec::new();
    let mut host = CountedHost { fallbacks: vec![] };
    let mut ctx = JitRuntimeCtx::new_empty(None);
    ctx.refresh_from_vecs(&mut nursery, &[], &mut floats, &[]);
    ctx.set_vec_descs(&descs);

    // Fast path: 0 fallbacks for in-bounds General, heap ASCII String, Length!
    assert_eq!(
        get_aref.call_with_ctx(&[v_gen, Value::from_fixnum(2)], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::from_fixnum(30))
    );
    assert_eq!(
        get_aref.call_with_ctx(&[v_str, Value::from_fixnum(6)], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::from_char('w'))
    );
    assert_eq!(
        get_schar.call_with_ctx(&[v_str, Value::from_fixnum(1)], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::from_char('e'))
    );
    assert_eq!(
        get_len.call_with_ctx(&[v_gen], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::from_fixnum(3))
    );
    assert_eq!(
        get_len.call_with_ctx(&[v_str], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::from_fixnum(11))
    );
    assert_eq!(
        set_elem_arr.call_with_ctx(
            &[v_gen, Value::from_fixnum(1), Value::from_fixnum(77)],
            &mut ctx,
            &mut host,
        ),
        JitHostCallResult::Value(Value::from_fixnum(77))
    );
    assert_eq!(
        set_elem_char.call_with_ctx(
            &[v_str, Value::from_fixnum(0), Value::from_char('H')],
            &mut ctx,
            &mut host,
        ),
        JitHostCallResult::Value(Value::from_char('H'))
    );
    assert_eq!(vec_elems[1], Value::from_fixnum(77));
    assert_eq!(&ascii_bytes, b"Hello-world");
    assert!(
        host.fallbacks.is_empty(),
        "fast paths must trigger zero host fallbacks, got {:?}",
        host.fallbacks
    );

    // Fallback paths: out-of-bounds, negative index, ineligible vector (kind=0), non-ASCII char!
    assert_eq!(
        get_aref.call_with_ctx(&[v_gen, Value::from_fixnum(99)], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::from_fixnum(-1))
    );
    assert_eq!(
        get_schar.call_with_ctx(&[v_inelig, Value::from_fixnum(0)], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::from_char('?'))
    );
    assert_eq!(
        get_len.call_with_ctx(&[v_inelig], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::from_fixnum(999))
    );
    assert_eq!(
        set_elem_char.call_with_ctx(
            &[v_str, Value::from_fixnum(0), Value::from_char('λ')],
            &mut ctx,
            &mut host,
        ),
        JitHostCallResult::Value(Value::T)
    );
    assert_eq!(
        host.fallbacks,
        vec![
            host_op::AREF,
            host_op::FALLBACK_SCHAR,
            host_op::FALLBACK_LENGTH,
            host_op::SET_ELEM,
        ]
    );
}

#[test]
fn jit_inline_instance_slot_and_predicate() {
    use rucl_core::{ClassId, Value};
    use rucl_jit::{
        JitHost, JitHostCallResult, JitInstDesc, JitOp, JitProgram, JitRuntimeCtx, compile_jit,
        host_op, sync_jit_inst_descs,
    };

    struct InstFallbackHost {
        fallbacks: Vec<(u32, u64)>,
    }
    impl JitHost for InstFallbackHost {
        fn host_call(
            &mut self,
            _ctx: &mut JitRuntimeCtx,
            op_kind: u32,
            op_arg: u64,
            args: &[Value],
        ) -> Option<Value> {
            self.fallbacks.push((op_kind, op_arg));
            match op_kind {
                host_op::SLOT_SET => Some(args[1]),
                host_op::RUCL_INSTANCE_OF_P => Some(Value::T),
                _ => None,
            }
        }
    }

    let get_slot1 = compile_jit(&JitProgram {
        arity: 1,
        ops: vec![JitOp::GetLocal(0), JitOp::InstanceSlotGet(1), JitOp::Return],
    })
    .unwrap();
    let get_slot9 = compile_jit(&JitProgram {
        arity: 1,
        ops: vec![JitOp::GetLocal(0), JitOp::InstanceSlotGet(9), JitOp::Return],
    })
    .unwrap();
    let set_slot2 = compile_jit(&JitProgram {
        arity: 2,
        ops: vec![
            JitOp::GetLocal(0),
            JitOp::GetLocal(1),
            JitOp::InstanceSlotSet {
                slot_idx: 2,
                expected_cid: 42,
                slot_sym_raw: 77,
            },
            JitOp::Return,
        ],
    })
    .unwrap();
    let pred = compile_jit(&JitProgram {
        arity: 1,
        ops: vec![JitOp::GetLocal(0), JitOp::InstanceOfP(42), JitOp::Return],
    })
    .unwrap();

    let mut instances = rucl_core::InstanceSlab::default();
    instances.push(&[
        Value::from_fixnum(10),
        Value::from_fixnum(20),
        Value::from_fixnum(30),
    ]);
    instances.push(&[
        Value::from_fixnum(1),
        Value::from_fixnum(2),
        Value::from_fixnum(3),
    ]);
    let mut descs: Vec<JitInstDesc> = Vec::new();
    sync_jit_inst_descs(&mut descs, &mut instances, &mut Vec::new());

    let mut ctx = JitRuntimeCtx::new_empty(None);
    ctx.set_inst_descs(&descs);
    let mut host = InstFallbackHost {
        fallbacks: Vec::new(),
    };

    let inst0 = Value::from_instance(ClassId(42), 0);
    let sub_inst1 = Value::from_instance(ClassId(99), 1);

    // Fast paths: ZERO host fallbacks!
    assert_eq!(
        get_slot1.call_with_ctx(&[inst0], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::from_fixnum(20))
    );
    assert_eq!(
        get_slot9.call_with_ctx(&[inst0], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::NIL)
    );
    assert_eq!(
        get_slot1.call_with_ctx(&[Value::from_fixnum(7)], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::NIL)
    );
    assert_eq!(
        set_slot2.call_with_ctx(&[inst0, Value::from_fixnum(333)], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::from_fixnum(333))
    );
    assert_eq!(instances[0][2], Value::from_fixnum(333));
    assert_eq!(
        pred.call_with_ctx(&[inst0], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::T)
    );
    assert_eq!(
        pred.call_with_ctx(&[Value::from_fixnum(5)], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::NIL)
    );
    assert!(
        host.fallbacks.is_empty(),
        "expected zero fallbacks on fast paths, got {:?}",
        host.fallbacks
    );

    // Subclass / mismatch fallbacks: must trigger cold host fallback!
    assert_eq!(
        set_slot2.call_with_ctx(&[sub_inst1, Value::from_fixnum(888)], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::from_fixnum(888))
    );
    assert_eq!(
        pred.call_with_ctx(&[sub_inst1], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::T)
    );
    assert_eq!(
        host.fallbacks,
        vec![(host_op::SLOT_SET, 77), (host_op::RUCL_INSTANCE_OF_P, 42)]
    );
}

#[test]
fn jit_inline_char_case_and_ascii_position() {
    use rucl_core::{SpecializedVector, Value, VectorMeta};
    use rucl_jit::{
        JitHost, JitHostCallResult, JitRuntimeCtx, JitVecDesc, host_op, sync_jit_vec_descs,
    };
    use std::collections::HashMap;

    struct CasePosHost {
        fallbacks: Vec<(u32, u64)>,
    }
    impl JitHost for CasePosHost {
        fn host_call(
            &mut self,
            _ctx: &mut JitRuntimeCtx,
            op_kind: u32,
            op_arg: u64,
            _args: &[Value],
        ) -> Option<Value> {
            self.fallbacks.push((op_kind, op_arg));
            match op_kind {
                host_op::FALLBACK_CHAR_DOWNCASE | host_op::FALLBACK_CHAR_UPCASE => {
                    Some(Value::from_char('!'))
                }
                host_op::FALLBACK_POSITION2 => Some(Value::from_fixnum(-42)),
                _ => None,
            }
        }
    }

    let down = compile_jit(&JitProgram {
        arity: 1,
        ops: vec![
            JitOp::GetLocal(0),
            JitOp::CharCase { up: false },
            JitOp::Return,
        ],
    })
    .unwrap();
    let up = compile_jit(&JitProgram {
        arity: 1,
        ops: vec![
            JitOp::GetLocal(0),
            JitOp::CharCase { up: true },
            JitOp::Return,
        ],
    })
    .unwrap();
    let pos = compile_jit(&JitProgram {
        arity: 2,
        ops: vec![
            JitOp::GetLocal(0),
            JitOp::GetLocal(1),
            JitOp::Position2,
            JitOp::Return,
        ],
    })
    .unwrap();

    let mut vectors = vec![
        SpecializedVector::String("0123456789bcdefghjkmnpqrstuvwxyz".to_string()),
        SpecializedVector::String(String::new()),
    ];
    let mut dirty = vec![0, 1];
    let mut descs: Vec<JitVecDesc> = Vec::new();
    let mut fps: Vec<i32> = Vec::new();
    let meta: HashMap<u32, VectorMeta> = HashMap::new();
    sync_jit_vec_descs(&mut descs, &mut fps, &mut vectors, &mut dirty, &meta);

    let mut ctx = JitRuntimeCtx::new_empty(None);
    ctx.set_vec_descs(&descs);
    ctx.set_vec_fps(&fps);
    let mut host = CasePosHost {
        fallbacks: Vec::new(),
    };

    // CharCase fast paths: zero fallbacks on all valid characters!
    for (ch, exp_down, exp_up) in [
        ('A', 'a', 'A'),
        ('Z', 'z', 'Z'),
        ('m', 'm', 'M'),
        ('z', 'z', 'Z'),
        ('5', '5', '5'),
        (' ', ' ', ' '),
        ('\u{03A3}', '\u{03A3}', '\u{03A3}'),
    ] {
        assert_eq!(
            down.call_with_ctx(&[Value::from_char(ch)], &mut ctx, &mut host),
            JitHostCallResult::Value(Value::from_char(exp_down))
        );
        assert_eq!(
            up.call_with_ctx(&[Value::from_char(ch)], &mut ctx, &mut host),
            JitHostCallResult::Value(Value::from_char(exp_up))
        );
    }

    // Position2 fast paths on heap ASCII string and empty string: zero fallbacks!
    let base32 = Value::from_vector(1, 0);
    let empty_s = Value::from_vector(1, 1);
    let short_s = Value::from_short_str("abc").unwrap();
    assert_eq!(
        pos.call_with_ctx(&[Value::from_char('0'), base32], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::from_fixnum(0))
    );
    assert_eq!(
        pos.call_with_ctx(&[Value::from_char('g'), base32], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::from_fixnum(15))
    );
    assert_eq!(
        pos.call_with_ctx(&[Value::from_char('z'), base32], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::from_fixnum(31))
    );
    assert_eq!(
        pos.call_with_ctx(&[Value::from_char('a'), base32], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::NIL)
    );
    assert_eq!(
        pos.call_with_ctx(&[Value::from_char('0'), empty_s], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::NIL)
    );
    assert_eq!(
        pos.call_with_ctx(&[Value::from_char('c'), short_s], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::from_fixnum(2))
    );
    assert_eq!(
        pos.call_with_ctx(&[Value::from_char('x'), short_s], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::NIL)
    );
    assert!(
        host.fallbacks.is_empty(),
        "expected zero fallbacks on fast paths, got {:?}",
        host.fallbacks
    );

    // Non-char / non-ASCII / list arguments trigger cold fallback cleanly.
    assert_eq!(
        down.call_with_ctx(&[Value::from_fixnum(5)], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::from_char('!'))
    );
    assert_eq!(
        pos.call_with_ctx(&[Value::from_fixnum(5), base32], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::from_fixnum(-42))
    );
    assert_eq!(
        pos.call_with_ctx(&[Value::from_char('\u{03A3}'), base32], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::from_fixnum(-42))
    );
    assert_eq!(
        pos.call_with_ctx(&[Value::from_char('a'), Value::NIL], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::from_fixnum(-42))
    );
    assert_eq!(
        host.fallbacks,
        vec![
            (host_op::FALLBACK_CHAR_DOWNCASE, 0),
            (host_op::FALLBACK_POSITION2, 0),
            (host_op::FALLBACK_POSITION2, 0),
            (host_op::FALLBACK_POSITION2, 0),
        ]
    );
}

#[test]
fn jit_inline_i32_aref_and_set_elem() {
    use rucl_core::{SpecializedVector, Value, VectorMeta};
    use rucl_jit::{
        JitHost, JitHostCallResult, JitRuntimeCtx, JitVecDesc, host_op, sync_jit_vec_descs,
    };
    use std::collections::HashMap;

    struct I32Host {
        fallbacks: Vec<(u32, u64)>,
    }
    impl JitHost for I32Host {
        fn host_call(
            &mut self,
            _ctx: &mut JitRuntimeCtx,
            op_kind: u32,
            op_arg: u64,
            _args: &[Value],
        ) -> Option<Value> {
            self.fallbacks.push((op_kind, op_arg));
            match op_kind {
                host_op::AREF => Some(Value::from_fixnum(-999)),
                host_op::SET_ELEM => Some(Value::from_fixnum(777)),
                _ => None,
            }
        }
    }

    let get_fn = compile_jit(&JitProgram {
        arity: 2,
        ops: vec![
            JitOp::GetLocal(0),
            JitOp::GetLocal(1),
            JitOp::Aref,
            JitOp::Return,
        ],
    })
    .unwrap();
    let set_fn = compile_jit(&JitProgram {
        arity: 3,
        ops: vec![
            JitOp::GetLocal(0),
            JitOp::GetLocal(1),
            JitOp::GetLocal(2),
            JitOp::SetElem(0),
            JitOp::Return,
        ],
    })
    .unwrap();

    let mut vectors = vec![SpecializedVector::I32(vec![
        -1,
        -2,
        -128,
        0,
        63,
        i32::MIN,
        i32::MAX,
    ])];
    let mut dirty = vec![0];
    let mut descs: Vec<JitVecDesc> = Vec::new();
    let mut fps: Vec<i32> = Vec::new();
    let meta: HashMap<u32, VectorMeta> = HashMap::new();
    sync_jit_vec_descs(&mut descs, &mut fps, &mut vectors, &mut dirty, &meta);

    let mut ctx = JitRuntimeCtx::new_empty(None);
    ctx.set_vec_descs(&descs);
    ctx.set_vec_fps(&fps);
    let mut host = I32Host {
        fallbacks: Vec::new(),
    };
    let vec_val = Value::from_vector(3, 0);

    for (idx, expected) in [
        -1_i64,
        -2,
        -128,
        0,
        63,
        i64::from(i32::MIN),
        i64::from(i32::MAX),
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(
            get_fn.call_with_ctx(
                &[vec_val, Value::from_fixnum(idx as i64)],
                &mut ctx,
                &mut host
            ),
            JitHostCallResult::Value(Value::from_fixnum(expected))
        );
    }

    // Mutate inline and read back without host fallbacks.
    assert_eq!(
        set_fn.call_with_ctx(
            &[vec_val, Value::from_fixnum(2), Value::from_fixnum(-42)],
            &mut ctx,
            &mut host
        ),
        JitHostCallResult::Value(Value::from_fixnum(-42))
    );
    assert_eq!(
        get_fn.call_with_ctx(&[vec_val, Value::from_fixnum(2)], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::from_fixnum(-42))
    );
    assert!(
        host.fallbacks.is_empty(),
        "expected zero fallbacks on KIND_I32 fast paths, got {:?}",
        host.fallbacks
    );

    // Out-of-i32-range fixnum and OOB index must trigger cold fallback cleanly.
    assert_eq!(
        set_fn.call_with_ctx(
            &[
                vec_val,
                Value::from_fixnum(2),
                Value::from_fixnum(1_i64 << 40)
            ],
            &mut ctx,
            &mut host
        ),
        JitHostCallResult::Value(Value::from_fixnum(777))
    );
    assert_eq!(
        get_fn.call_with_ctx(&[vec_val, Value::from_fixnum(99)], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::from_fixnum(-999))
    );
    assert_eq!(
        host.fallbacks,
        vec![(host_op::SET_ELEM, 0), (host_op::AREF, 0)]
    );
}

#[test]
fn jit_inline_fill_pointer() {
    use rucl_core::{SpecializedVector, Value, VectorMeta};
    use rucl_jit::{
        JitHost, JitHostCallResult, JitRuntimeCtx, JitVecDesc, host_op, sync_jit_vec_descs,
    };
    use std::collections::HashMap;

    struct FpHost {
        fallbacks: Vec<(u32, u64)>,
    }
    impl JitHost for FpHost {
        fn host_call(
            &mut self,
            _ctx: &mut JitRuntimeCtx,
            op_kind: u32,
            op_arg: u64,
            _args: &[Value],
        ) -> Option<Value> {
            self.fallbacks.push((op_kind, op_arg));
            Some(Value::from_fixnum(-123))
        }
    }

    let fp_fn = compile_jit(&JitProgram {
        arity: 1,
        ops: vec![JitOp::GetLocal(0), JitOp::FillPointer, JitOp::Return],
    })
    .unwrap();

    let mut vectors = vec![
        SpecializedVector::String("hello".to_string()),
        SpecializedVector::General(vec![Value::NIL; 10]),
    ];
    let mut dirty = vec![0, 1];
    let mut descs: Vec<JitVecDesc> = Vec::new();
    let mut fps: Vec<i32> = Vec::new();
    let mut meta: HashMap<u32, VectorMeta> = HashMap::new();
    meta.insert(
        0,
        VectorMeta {
            total_size: 16,
            fill_pointer: Some(5),
            ..VectorMeta::default()
        },
    );
    sync_jit_vec_descs(&mut descs, &mut fps, &mut vectors, &mut dirty, &meta);

    let mut ctx = JitRuntimeCtx::new_empty(None);
    ctx.set_vec_descs(&descs);
    ctx.set_vec_fps(&fps);
    let mut host = FpHost {
        fallbacks: Vec::new(),
    };

    assert_eq!(
        fp_fn.call_with_ctx(&[Value::from_vector(1, 0)], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::from_fixnum(5))
    );
    assert_eq!(host.fallbacks, []);

    // No fill pointer & non-vector fall back cleanly to host_op::FILL_POINTER.
    assert_eq!(
        fp_fn.call_with_ctx(&[Value::from_vector(0, 1)], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::from_fixnum(-123))
    );
    assert_eq!(
        fp_fn.call_with_ctx(&[Value::NIL], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::from_fixnum(-123))
    );
    assert_eq!(
        host.fallbacks,
        vec![(host_op::FILL_POINTER, 0), (host_op::FILL_POINTER, 0)]
    );
}

#[cfg(target_arch = "aarch64")]
#[test]
fn jit_call_indirect_and_generic1_fast_and_miss_paths() {
    use rucl_core::{ClassId, Value};
    use rucl_jit::{
        JitHost, JitHostCallResult, JitOp, JitProgram, JitRuntimeCtx, compile_jit,
        compile_jit_with_min_arity, host_op,
    };

    struct DispatchHost {
        calls: Vec<(u32, u64, Vec<Value>)>,
    }
    impl JitHost for DispatchHost {
        fn host_call(
            &mut self,
            _ctx: &mut JitRuntimeCtx,
            op_kind: u32,
            op_arg: u64,
            args: &[Value],
        ) -> Option<Value> {
            self.calls.push((op_kind, op_arg, args.to_vec()));
            Some(Value::from_fixnum(-77))
        }
    }

    // Callee 0: (lambda (x &optional (y 10)) (+ x (if (unboundp y) 10 y)))
    // Wait: use min_arity=1, max_arity=2 where omitted optional is Value::UNBOUND!
    let opt_callee = compile_jit_with_min_arity(
        &JitProgram {
            arity: 2,
            ops: vec![
                JitOp::JumpIfBound { slot: 1, target: 4 },
                JitOp::Const(Value::from_fixnum(10)),
                JitOp::PopSetLocal(1),
                JitOp::Jump(4),
                JitOp::GetLocal(0),
                JitOp::GetLocal(1),
                JitOp::Add2,
                JitOp::Return,
            ],
        },
        1,
    )
    .expect("compile opt_callee");

    // Callee 1: exact 1-arg method target (returns 900 + (if fixnum arg then arg else 1))
    let gf_method = compile_jit(&JitProgram {
        arity: 1,
        ops: vec![
            JitOp::Pop,
            JitOp::Const(Value::from_fixnum(900)),
            JitOp::Return,
        ],
    })
    .expect("compile gf_method");

    // Caller for CallIndirect(1)
    let caller_ind1 = compile_jit(&JitProgram {
        arity: 2,
        ops: vec![
            JitOp::GetLocal(0),
            JitOp::GetLocal(1),
            JitOp::CallIndirect(1),
            JitOp::Return,
        ],
    })
    .expect("compile caller_ind1");

    // Caller for CallIndirect(2)
    let caller_ind2 = compile_jit(&JitProgram {
        arity: 3,
        ops: vec![
            JitOp::GetLocal(0),
            JitOp::GetLocal(1),
            JitOp::GetLocal(2),
            JitOp::CallIndirect(2),
            JitOp::Return,
        ],
    })
    .expect("compile caller_ind2");

    let gf_method2_a = compile_jit(&JitProgram {
        arity: 2,
        ops: vec![
            JitOp::GetLocal(1),
            JitOp::Const(Value::from_fixnum(500)),
            JitOp::Add2,
            JitOp::Return,
        ],
    })
    .expect("compile gf_method2_a");
    let gf_method2_b = compile_jit(&JitProgram {
        arity: 2,
        ops: vec![
            JitOp::GetLocal(1),
            JitOp::Const(Value::from_fixnum(700)),
            JitOp::Add2,
            JitOp::Return,
        ],
    })
    .expect("compile gf_method2_b");

    // Caller for CallGeneric { argc: 1, expected_cid0: 42, callee_bc0: 1, ... }
    let caller_gf1 = compile_jit(&JitProgram {
        arity: 1,
        ops: vec![
            JitOp::GetLocal(0),
            JitOp::CallGeneric {
                argc: 1,
                expected_cid0: 42,
                callee_bc0: 1,
                expected_cid1: u32::MAX,
                callee_bc1: 0,
                sym_raw: 777,
            },
            JitOp::Return,
        ],
    })
    .expect("compile caller_gf1");

    // 2-arg bimorphic generic caller (cid 42 -> bc 2 (500+y), cid 43 -> bc 3 (700+y))
    let caller_gf2 = compile_jit(&JitProgram {
        arity: 2,
        ops: vec![
            JitOp::GetLocal(0),
            JitOp::GetLocal(1),
            JitOp::CallGeneric {
                argc: 2,
                expected_cid0: 42,
                callee_bc0: 2,
                expected_cid1: 43,
                callee_bc1: 3,
                sym_raw: 778,
            },
            JitOp::Return,
        ],
    })
    .expect("compile caller_gf2");

    let entries = vec![
        opt_callee.internal_entry_addr(),
        gf_method.internal_entry_addr(),
        gf_method2_a.internal_entry_addr(),
        gf_method2_b.internal_entry_addr(),
    ];
    let arities = vec![
        1_u32 | (2_u32 << 16), // bc 0: min=1, max=2
        1_u32 | (1_u32 << 16), // bc 1: min=1, max=1
        2_u32 | (2_u32 << 16), // bc 2: min=2, max=2
        2_u32 | (2_u32 << 16), // bc 3: min=2, max=2
    ];
    let mut nursery = Vec::new();
    let mut floats = Vec::new();
    let mut ctx = JitRuntimeCtx::new_empty(None);
    ctx.refresh_from_vecs(&mut nursery, &[], &mut floats, &entries);
    ctx.set_jit_arities(&arities);
    let mut host = DispatchHost { calls: Vec::new() };

    let fn0 = Value::from_function(2, 0);
    let fn1 = Value::from_function(2, 1);

    // CallIndirect fast path with 1 arg (default y=10) & 2 args -> ZERO host fallbacks!
    assert_eq!(
        caller_ind1.call_with_ctx(&[fn0, Value::from_fixnum(5)], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::from_fixnum(15))
    );
    assert_eq!(
        caller_ind2.call_with_ctx(
            &[fn0, Value::from_fixnum(5), Value::from_fixnum(20)],
            &mut ctx,
            &mut host
        ),
        JitHostCallResult::Value(Value::from_fixnum(25))
    );
    assert_eq!(host.calls, Vec::new());

    // CallIndirect arity miss (passing 2 args to 1-arg fn1) & non-kind-2 miss fall back cleanly!
    assert_eq!(
        caller_ind2.call_with_ctx(
            &[fn1, Value::from_fixnum(1), Value::from_fixnum(2)],
            &mut ctx,
            &mut host
        ),
        JitHostCallResult::Value(Value::from_fixnum(-77))
    );
    assert_eq!(
        caller_ind1.call_with_ctx(&[Value::NIL, Value::from_fixnum(5)], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::from_fixnum(-77))
    );
    assert_eq!(host.calls.len(), 2);
    assert_eq!(host.calls[0].0, host_op::CALL_INDIRECT);
    assert_eq!(host.calls[1].0, host_op::CALL_INDIRECT);
    host.calls.clear();

    // CallGeneric1 ClassId match -> direct native BLR (0 host calls); mismatch -> CALL_GLOBAL fallback
    let match_inst = Value::from_instance(ClassId(42), 0);
    let other_inst = Value::from_instance(ClassId(99), 0);
    assert_eq!(
        caller_gf1.call_with_ctx(&[match_inst], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::from_fixnum(900))
    );
    assert_eq!(host.calls, Vec::new());

    assert_eq!(
        caller_gf1.call_with_ctx(&[other_inst], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::from_fixnum(-77))
    );
    assert_eq!(
        host.calls,
        vec![(host_op::CALL_GLOBAL, 777, vec![other_inst])]
    );
    host.calls.clear();

    // Bimorphic 2-arg CallGeneric: cid 42 -> 500+y, cid 43 -> 700+y, cid 99 -> fallback
    let match_inst2 = Value::from_instance(ClassId(43), 0);
    assert_eq!(
        caller_gf2.call_with_ctx(&[match_inst, Value::from_fixnum(19)], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::from_fixnum(519))
    );
    assert_eq!(
        caller_gf2.call_with_ctx(&[match_inst2, Value::from_fixnum(23)], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::from_fixnum(723))
    );
    assert_eq!(host.calls, Vec::new());

    assert_eq!(
        caller_gf2.call_with_ctx(&[other_inst, Value::from_fixnum(5)], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::from_fixnum(-77))
    );
    assert_eq!(
        host.calls,
        vec![(host_op::CALL_GLOBAL, 778, vec![other_inst, Value::from_fixnum(5)])]
    );
}

#[test]
fn jit_inline_proper_list_length_and_fallbacks() {
    use rucl_core::{ConsArena, Value};
    use rucl_jit::{JitHost, JitHostCallResult, JitRuntimeCtx, host_op};

    struct LengthHost {
        fallbacks: Vec<(u32, Value)>,
    }
    impl JitHost for LengthHost {
        fn host_call(
            &mut self,
            _ctx: &mut JitRuntimeCtx,
            op_kind: u32,
            _op_arg: u64,
            args: &[Value],
        ) -> Option<Value> {
            self.fallbacks.push((op_kind, args[0]));
            Some(Value::from_fixnum(-42))
        }
    }

    let len_fn = compile_jit(&JitProgram {
        arity: 1,
        ops: vec![JitOp::GetLocal(0), JitOp::Length, JitOp::Return],
    })
    .expect("compile length");

    let mut arena = ConsArena::with_nursery_capacity(1024);
    // Mixed nursery + old proper list of length 5
    let old_tail = arena.cons_old(Value::from_fixnum(5), Value::NIL);
    let old_pair = arena.cons_old(Value::from_fixnum(4), old_tail);
    let n3 = arena.cons(Value::from_fixnum(3), old_pair);
    let n2 = arena.cons(Value::from_fixnum(2), n3);
    let n1 = arena.cons(Value::from_fixnum(1), n2);

    // Dotted list: must fall back cleanly to FALLBACK_LENGTH (error path)
    let dotted = arena.cons(Value::from_fixnum(1), Value::from_fixnum(2));

    // >64 elements list: must fall back cleanly to FALLBACK_LENGTH (bounded loop)
    let mut long_list = Value::NIL;
    for i in 0..70 {
        long_list = arena.cons_old(Value::from_fixnum(i), long_list);
    }

    let (nursery, old, _) = arena.jit_buffers_mut(0);
    let mut floats = Vec::new();
    let entries = Vec::new();
    let mut ctx = JitRuntimeCtx::new_empty(None);
    ctx.refresh_from_vecs(nursery, old, &mut floats, &entries);
    let mut host = LengthHost {
        fallbacks: Vec::new(),
    };

    assert_eq!(
        len_fn.call_with_ctx(&[Value::NIL], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::from_fixnum(0))
    );
    assert_eq!(
        len_fn.call_with_ctx(&[n1], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::from_fixnum(5))
    );
    assert_eq!(host.fallbacks, Vec::new());

    assert_eq!(
        len_fn.call_with_ctx(&[dotted], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::from_fixnum(-42))
    );
    assert_eq!(
        len_fn.call_with_ctx(&[long_list], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::from_fixnum(-42))
    );
    assert_eq!(
        host.fallbacks,
        vec![
            (host_op::FALLBACK_LENGTH, dotted),
            (host_op::FALLBACK_LENGTH, long_list),
        ]
    );
}

#[test]
fn jit_fused_boolean_predicate_branches() {
    use rucl_core::{ConsArena, Value};
    use rucl_jit::{JitCmp, JitHost, JitHostCallResult, JitRuntimeCtx, host_op};

    struct FusedHost {
        calls: Vec<(u32, Value, Value)>,
    }
    impl JitHost for FusedHost {
        fn host_call(
            &mut self,
            _ctx: &mut JitRuntimeCtx,
            op_kind: u32,
            _op_arg: u64,
            args: &[Value],
        ) -> Option<Value> {
            self.calls.push((op_kind, args[0], args[1]));
            if op_kind == host_op::FALLBACK_CMP_LT {
                // Float 1.5 < 2.5 -> T
                let a = args[0].as_f32().unwrap_or(0.0);
                let b = args[1].as_f32().unwrap_or(0.0);
                Some(if a < b { Value::T } else { Value::NIL })
            } else {
                Some(Value::NIL)
            }
        }
    }

    // Fused Consp + JumpIfNil and JumpIfTruthy
    let consp_br = compile_jit(&JitProgram {
        arity: 1,
        ops: vec![
            JitOp::GetLocal(0),
            JitOp::Consp,
            JitOp::JumpIfNil(5),
            JitOp::Const(Value::from_fixnum(100)),
            JitOp::Return,
            JitOp::GetLocal(0),
            JitOp::Listp,
            JitOp::JumpIfTruthy(10),
            JitOp::Const(Value::from_fixnum(300)),
            JitOp::Return,
            JitOp::Const(Value::from_fixnum(200)),
            JitOp::Return,
        ],
    })
    .expect("compile consp/listp fused");

    // Fused Not + JumpIfNil, Eq2 + JumpIfTruthy, CharEq2 + JumpIfNil, Cmp2(Lt) + JumpIfNil
    let multi_br = compile_jit(&JitProgram {
        arity: 4,
        ops: vec![
            JitOp::GetLocal(0),
            JitOp::Not,
            JitOp::JumpIfNil(5),
            JitOp::Const(Value::from_fixnum(1)),
            JitOp::Return,
            JitOp::GetLocal(0),
            JitOp::GetLocal(1),
            JitOp::Eq2,
            JitOp::JumpIfTruthy(11),
            JitOp::Const(Value::from_fixnum(2)),
            JitOp::Return,
            JitOp::GetLocal(2),
            JitOp::Const(Value::from_char('a')),
            JitOp::CharEq2,
            JitOp::JumpIfNil(17),
            JitOp::Const(Value::from_fixnum(3)),
            JitOp::Return,
            JitOp::GetLocal(0),
            JitOp::GetLocal(1),
            JitOp::Cmp2(JitCmp::Lt),
            JitOp::JumpIfNil(23),
            JitOp::Const(Value::from_fixnum(4)),
            JitOp::Return,
            JitOp::Const(Value::from_fixnum(5)),
            JitOp::Return,
        ],
    })
    .expect("compile multi fused");

    let mut arena = ConsArena::with_nursery_capacity(128);
    let cell = arena.cons(Value::from_fixnum(1), Value::NIL);
    let (nursery, old, _) = arena.jit_buffers_mut(0);
    let mut floats = Vec::new();
    let entries = Vec::new();
    let mut ctx = JitRuntimeCtx::new_empty(None);
    ctx.refresh_from_vecs(nursery, old, &mut floats, &entries);
    let mut host = FusedHost { calls: Vec::new() };

    assert_eq!(
        consp_br.call_with_ctx(&[cell], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::from_fixnum(100))
    );
    assert_eq!(
        consp_br.call_with_ctx(&[Value::NIL], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::from_fixnum(200))
    );
    assert_eq!(
        consp_br.call_with_ctx(&[Value::from_fixnum(7)], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::from_fixnum(300))
    );
    assert_eq!(host.calls, Vec::new());

    assert_eq!(
        multi_br.call_with_ctx(
            &[
                Value::NIL,
                Value::from_fixnum(0),
                Value::from_char('b'),
                Value::NIL
            ],
            &mut ctx,
            &mut host
        ),
        JitHostCallResult::Value(Value::from_fixnum(1))
    );
    assert_eq!(
        multi_br.call_with_ctx(
            &[
                Value::from_fixnum(5),
                Value::from_fixnum(6),
                Value::from_char('b'),
                Value::NIL
            ],
            &mut ctx,
            &mut host
        ),
        JitHostCallResult::Value(Value::from_fixnum(2))
    );
    assert_eq!(
        multi_br.call_with_ctx(
            &[
                Value::from_fixnum(5),
                Value::from_fixnum(5),
                Value::from_char('a'),
                Value::NIL
            ],
            &mut ctx,
            &mut host
        ),
        JitHostCallResult::Value(Value::from_fixnum(3))
    );
    assert_eq!(
        multi_br.call_with_ctx(
            &[
                Value::from_fixnum(5),
                Value::from_fixnum(5),
                Value::from_char('z'),
                Value::NIL
            ],
            &mut ctx,
            &mut host
        ),
        JitHostCallResult::Value(Value::from_fixnum(5))
    );
    assert_eq!(host.calls, Vec::new());

    let cmp_br = compile_jit(&JitProgram {
        arity: 2,
        ops: vec![
            JitOp::GetLocal(0),
            JitOp::GetLocal(1),
            JitOp::Cmp2(JitCmp::Lt),
            JitOp::JumpIfNil(6),
            JitOp::Const(Value::from_fixnum(4)),
            JitOp::Return,
            JitOp::Const(Value::from_fixnum(5)),
            JitOp::Return,
        ],
    })
    .expect("compile cmp_br fused");

    // Float fallback through fused Cmp2(Lt) + JumpIfNil
    assert_eq!(
        cmp_br.call_with_ctx(
            &[Value::from_f32(1.5), Value::from_f32(2.5)],
            &mut ctx,
            &mut host
        ),
        JitHostCallResult::Value(Value::from_fixnum(4))
    );
    assert_eq!(
        cmp_br.call_with_ctx(
            &[Value::from_f32(3.5), Value::from_f32(2.5)],
            &mut ctx,
            &mut host
        ),
        JitHostCallResult::Value(Value::from_fixnum(5))
    );
    assert_eq!(host.calls, Vec::new());

    let sym = Value::from_symbol_raw(7);
    assert_eq!(
        cmp_br.call_with_ctx(&[sym, Value::from_fixnum(1)], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::from_fixnum(5))
    );
    assert_eq!(host.calls.len(), 1);
    assert_eq!(host.calls[0].0, host_op::FALLBACK_CMP_LT);
}

#[test]
fn inline_clear_mv_bind_mv_1_and_nursery_set_car_cdr() {
    use rucl_core::{ConsArena, Value};
    use rucl_jit::{JitHost, JitHostCallResult, JitRuntimeCtx, host_op};

    struct MvSetHost {
        calls: Vec<u32>,
        mv_override: Option<Value>,
    }

    impl JitHost for MvSetHost {
        fn host_call(
            &mut self,
            ctx: &mut JitRuntimeCtx,
            op_kind: u32,
            _op_arg: u64,
            args: &[Value],
        ) -> Option<Value> {
            self.calls.push(op_kind);
            match op_kind {
                host_op::BIND_MV_1 => {
                    ctx.mv_active = 0;
                    Some(self.mv_override.take().unwrap_or(args[0]))
                }
                host_op::SET_CAR | host_op::SET_CDR => {
                    if args[0].as_cons().is_none() {
                        None
                    } else {
                        Some(args[1])
                    }
                }
                _ => Some(Value::NIL),
            }
        }
    }

    // 1. ClearMV zeroes ctx.mv_active directly with zero host calls.
    let clear_prog = compile_jit(&JitProgram {
        arity: 1,
        ops: vec![JitOp::ClearMV, JitOp::GetLocal(0), JitOp::Return],
    })
    .expect("compile ClearMV");

    // 2. BindMV1 skips BIND_MV_1 when mv_active == 0 and takes host fallback when mv_active != 0.
    let bind1_prog = compile_jit(&JitProgram {
        arity: 1,
        ops: vec![JitOp::GetLocal(0), JitOp::BindMV1, JitOp::Return],
    })
    .expect("compile BindMV1");

    // 3. SetCar / SetCdr mutate nursery conses inline and fall back on non-cons/old-gen.
    let set_car_cdr_prog = compile_jit(&JitProgram {
        arity: 3,
        ops: vec![
            JitOp::GetLocal(0),
            JitOp::GetLocal(1),
            JitOp::SetCar,
            JitOp::Pop,
            JitOp::GetLocal(0),
            JitOp::GetLocal(2),
            JitOp::SetCdr,
            JitOp::Return,
        ],
    })
    .expect("compile SetCar/SetCdr");

    let mut arena = ConsArena::with_nursery_capacity(64);
    let cell = arena.cons(Value::from_fixnum(1), Value::from_fixnum(2));
    let (nursery, old, _) = arena.jit_buffers_mut(0);
    let mut floats = Vec::new();
    let entries = Vec::new();
    let mut ctx = JitRuntimeCtx::new_empty(None);
    ctx.refresh_from_vecs(nursery, old, &mut floats, &entries);
    let mut host = MvSetHost {
        calls: Vec::new(),
        mv_override: None,
    };

    ctx.mv_active = 1;
    assert_eq!(
        clear_prog.call_with_ctx(&[Value::from_fixnum(42)], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::from_fixnum(42))
    );
    assert_eq!(ctx.mv_active, 0);
    assert_eq!(host.calls, Vec::new());

    // BindMV1 fast path (mv_active == 0): zero host calls.
    assert_eq!(
        bind1_prog.call_with_ctx(&[Value::from_fixnum(7)], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::from_fixnum(7))
    );
    assert_eq!(host.calls, Vec::new());

    // BindMV1 slow path (mv_active != 0): invokes BIND_MV_1 and clears mv_active.
    ctx.mv_active = 1;
    host.mv_override = Some(Value::from_fixnum(99));
    assert_eq!(
        bind1_prog.call_with_ctx(&[Value::from_fixnum(7)], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::from_fixnum(99))
    );
    assert_eq!(ctx.mv_active, 0);
    assert_eq!(host.calls, vec![host_op::BIND_MV_1]);
    host.calls.clear();

    // SetCar + SetCdr inline nursery mutation: zero host calls.
    assert_eq!(
        set_car_cdr_prog.call_with_ctx(
            &[cell, Value::from_fixnum(10), Value::from_fixnum(20)],
            &mut ctx,
            &mut host
        ),
        JitHostCallResult::Value(Value::from_fixnum(20))
    );
    assert_eq!(host.calls, Vec::new());
    let mut total = 0;
    let (nursery_mut, _, _) = arena.jit_buffers_mut(0);
    ctx.sync_to_vecs(nursery_mut, &mut total, &mut floats);
    let cid = cell.as_cons().expect("cell is cons");
    assert_eq!(arena.car(cid), Value::from_fixnum(10));
    assert_eq!(arena.cdr(cid), Value::from_fixnum(20));

    // SetCar fallback on non-cons triggers host error via SET_CAR.
    let (nursery_ref, old_ref, _) = arena.jit_buffers_mut(0);
    ctx.refresh_from_vecs(nursery_ref, old_ref, &mut floats, &entries);
    assert_eq!(
        set_car_cdr_prog.call_with_ctx(
            &[Value::NIL, Value::from_fixnum(10), Value::from_fixnum(20)],
            &mut ctx,
            &mut host
        ),
        JitHostCallResult::HostError
    );
    assert_eq!(host.calls, vec![host_op::SET_CAR]);
}

#[test]
fn jit_indirect_closure_dispatch_and_ctx_save_restore() {
use rucl_core::Value;
    use rucl_jit::{JitHost, JitHostCallResult, JitRuntimeCtx, host_op};

    struct ClosureHost {
        calls: Vec<(u32, u32)>, // (op_kind, ctx.cur_closure_idx seen during host call)
    }
    impl JitHost for ClosureHost {
        fn host_call(
            &mut self,
            ctx: &mut JitRuntimeCtx,
            op_kind: u32,
            op_arg: u64,
            args: &[Value],
        ) -> Option<Value> {
            self.calls.push((op_kind, ctx.cur_closure_idx));
            match op_kind {
                host_op::GET_UPVAL => {
                    // closure 0 -> upval 100, closure 2 -> upval 200
                    let base = match (ctx.cur_closure_idx, op_arg) {
                        (0, 0) => 100,
                        (2, 0) => 200,
                        _ => -1,
                    };
                    Some(Value::from_fixnum(base))
                }
                host_op::RAISE_TYPE_ERROR => None,
                host_op::CALL_INDIRECT => Some(Value::from_fixnum(-77 + args.len() as i64)),
                _ => Some(Value::NIL),
            }
        }
    }

    // bc 0: callee closure (x) -> (+ (GET_UPVAL 0) x)
    let callee_closure = compile_jit(&JitProgram {
        arity: 1,
        ops: vec![
            JitOp::HostCall {
                kind: host_op::GET_UPVAL as u16,
                argc: 0,
                pushes: 1,
                arg: 0,
            },
            JitOp::GetLocal(0),
            JitOp::Add2,
            JitOp::Return,
        ],
    })
    .expect("compile callee closure");

    // Wait: make clean deopt-or-error test:
    // bc 1: (fn arg) -> if arg == 'b -> HostError; else call (funcall fn arg) + (GET_UPVAL 0)
    let outer_closure = compile_jit(&JitProgram {
        arity: 2,
        ops: vec![
            JitOp::GetLocal(0),
            JitOp::GetLocal(1),
            JitOp::CallIndirect(1),
            JitOp::HostCall {
                kind: host_op::GET_UPVAL as u16,
                argc: 0,
                pushes: 1,
                arg: 0,
            },
            JitOp::Add2,
            JitOp::Return,
        ],
    })
    .expect("compile outer closure");

    // bc 2: closure that raises HostError via RAISE_TYPE_ERROR
    let err_callee = compile_jit(&JitProgram {
        arity: 1,
        ops: vec![
            JitOp::GetLocal(0),
            JitOp::HostCall {
                kind: host_op::RAISE_TYPE_ERROR as u16,
                argc: 1,
                pushes: 0,
                arg: 0,
            },
            JitOp::Nil,
            JitOp::Return,
        ],
    })
    .expect("compile err callee");

    // closure 0 -> bc 0, closure 1 -> u32::MAX (interpreted/uncompiled), closure 2 -> bc 1, closure 3 -> bc 2
    let closure_bcs = vec![0_u32, u32::MAX, 1_u32, 2_u32];
    let entries = vec![
        callee_closure.internal_entry_addr(),
        outer_closure.internal_entry_addr(),
        err_callee.internal_entry_addr(),
    ];
    let arities = vec![
        1_u32 | (1_u32 << 16),
        2_u32 | (2_u32 << 16),
        1_u32 | (1_u32 << 16),
    ];
    let mut nursery = Vec::new();
    let mut floats = Vec::new();
    let mut ctx = JitRuntimeCtx::new_empty(Some(2));
    ctx.refresh_from_vecs(&mut nursery, &[], &mut floats, &entries);
    ctx.set_jit_arities(&arities);
    ctx.set_closure_bcs(&closure_bcs);
    let descs: Vec<rucl_jit::JitClosureDesc> = closure_bcs
        .iter()
        .map(|&bc| {
            if bc == u32::MAX {
                rucl_jit::JitClosureDesc::default()
            } else {
                rucl_jit::JitClosureDesc {
                    entry_addr: entries[bc as usize],
                    upvals_ptr: std::ptr::null(),
                    arity_packed: arities[bc as usize],
                    upvals_len: 0,
                    pad: 0,
                }
            }
        })
        .collect();
    ctx.set_closure_descs(&descs);

    let mut host = ClosureHost { calls: Vec::new() };
    let clo0 = Value::from_function(0, 0);
    let clo1 = Value::from_function(0, 1);
    let clo3 = Value::from_function(0, 3);

    // Outer closure 2 calls closure 0: callee sees cur_closure_idx == 0, caller restores 2 before its own GET_UPVAL!
    assert_eq!(
        outer_closure.call_with_ctx(&[clo0, Value::from_fixnum(5)], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::from_fixnum(305))
    );
    assert_eq!(ctx.cur_closure_idx, 2);
    // Notice: ZERO host CALL_INDIRECT calls! Only GET_UPVAL inside clo0 (cur=0) then outer (cur=2).
    assert_eq!(
        host.calls,
        vec![(host_op::GET_UPVAL, 0), (host_op::GET_UPVAL, 2)]
    );
    host.calls.clear();

    // Closure 1 has bc_idx == u32::MAX -> misses to CALL_INDIRECT preserving caller's cur_closure_idx == 2.
    assert_eq!(
        outer_closure.call_with_ctx(&[clo1, Value::from_fixnum(5)], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::from_fixnum(125)) // (-77 + 2 args [clo1, 5]) + 200
    );
    assert_eq!(ctx.cur_closure_idx, 2);
    assert_eq!(
        host.calls,
        vec![(host_op::CALL_INDIRECT, 2), (host_op::GET_UPVAL, 2)]
    );
    host.calls.clear();

    // Callee HostError restores caller's cur_closure_idx == 2 before unwinding HostError.
    assert_eq!(
        outer_closure.call_with_ctx(&[clo3, Value::from_fixnum(5)], &mut ctx, &mut host),
        JitHostCallResult::HostError
    );
    assert_eq!(ctx.cur_closure_idx, 2);
    assert_eq!(host.calls, vec![(host_op::RAISE_TYPE_ERROR, 3)]);
}

#[test]
fn inline_lexical_cells_and_upvals() {
use rucl_core::Value;
    use rucl_jit::{JitHost, JitHostCallResult, JitRuntimeCtx, host_op};

    struct UpvalHost {
        calls: Vec<(u32, u64)>,
        bridge_val: Value,
    }
    impl JitHost for UpvalHost {
        fn host_call(
            &mut self,
            _ctx: &mut JitRuntimeCtx,
            op_kind: u32,
            op_arg: u64,
            args: &[Value],
        ) -> Option<Value> {
            self.calls.push((op_kind, op_arg));
            match op_kind {
                host_op::GET_UPVAL => Some(self.bridge_val),
                host_op::SET_UPVAL => {
                    self.bridge_val = args[0];
                    Some(args[0])
                }
                host_op::GET_CELL => Some(Value::from_fixnum(555)),
                host_op::SET_CELL => Some(args[0]),
                _ => Some(Value::NIL),
            }
        }
    }

    // Read & mutate boxed local cell directly (`cell_id` fixnum in local 0)
    let cell_prog = compile_jit(&JitProgram {
        arity: 2,
        ops: vec![
            JitOp::GetCellLocal(0), // old val
            JitOp::GetLocal(1),     // delta
            JitOp::Add2,
            JitOp::SetCellLocal(0), // stores new val, leaves it on stack
            JitOp::Return,
        ],
    })
    .expect("compile cell_prog");

    // Read upval 0, add arg0, store into upval 1, return sum
    let upval_prog = compile_jit(&JitProgram {
        arity: 1,
        ops: vec![
            JitOp::GetUpval(0),
            JitOp::GetLocal(0),
            JitOp::Add2,
            JitOp::SetUpval(1),
            JitOp::Return,
        ],
    })
    .expect("compile upval_prog");

    let mut cells = vec![
        Value::from_fixnum(10),
        Value::from_fixnum(100),
        Value::from_fixnum(0),
    ];
    let upval_meta = vec![2_u64]; // closure 0 -> span [0..2)
    let upval_data = vec![1_u32, 2_u32]; // closure 0 upval[0]=cell 1, upval[1]=cell 2

    let mut nursery = Vec::new();
    let mut floats = Vec::new();
    let mut ctx = JitRuntimeCtx::new_empty(Some(0));
    ctx.refresh_from_vecs(&mut nursery, &[], &mut floats, &[]);
    ctx.set_lexical_cells(&mut cells);
    ctx.set_closure_upvals(&upval_meta, &upval_data);

    let mut host = UpvalHost {
        calls: Vec::new(),
        bridge_val: Value::from_fixnum(900),
    };

    // Fast path: GetCellLocal + SetCellLocal with 0 host calls!
    assert_eq!(
        cell_prog.call_with_ctx(
            &[Value::from_fixnum(0), Value::from_fixnum(7)],
            &mut ctx,
            &mut host
        ),
        JitHostCallResult::Value(Value::from_fixnum(17))
    );
    assert_eq!(host.calls, Vec::new());

    // Fast path: GetUpval + SetUpval with 0 host calls!
    assert_eq!(
        upval_prog.call_with_ctx(&[Value::from_fixnum(23)], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::from_fixnum(123))
    );
    assert_eq!(host.calls, Vec::new());
    assert_eq!(cells[0], Value::from_fixnum(17));
    assert_eq!(cells[2], Value::from_fixnum(123));

    // When lexical_cells_len == 0 (e.g., bridged AST env active), cleanly hits host fallback.
    ctx.set_lexical_cells(&mut []);
    assert_eq!(
        upval_prog.call_with_ctx(&[Value::from_fixnum(5)], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::from_fixnum(905))
    );
    assert_eq!(
        host.calls,
        vec![(host_op::GET_UPVAL, 0), (host_op::SET_UPVAL, 1)]
    );
    assert_eq!(host.bridge_val, Value::from_fixnum(905));
}

#[test]
fn jit_2arg_batch_and_inline_str_eq2() {
use rucl_core::Value;
    use rucl_jit::{JitHost, JitHostCallResult, JitRuntimeCtx, host_op};

    struct StrBatchHost {
        calls: Vec<u32>,
    }
    impl JitHost for StrBatchHost {
        fn host_call(
            &mut self,
            _ctx: &mut JitRuntimeCtx,
            op_kind: u32,
            _op_arg: u64,
            args: &[Value],
        ) -> Option<Value> {
            self.calls.push(op_kind);
            if op_kind == host_op::FALLBACK_STR_EQ2 {
                // Distinct heap string / symbol fallback returns NIL in mock unless equal raw
                Some(if args[0] == args[1] {
                    Value::T
                } else {
                    Value::NIL
                })
            } else {
                None
            }
        }
    }

    let str_eq_prog = compile_jit(&JitProgram {
        arity: 2,
        ops: vec![
            JitOp::GetLocal(0),
            JitOp::GetLocal(1),
            JitOp::StrEq2,
            JitOp::Return,
        ],
    })
    .expect("compile StrEq2");

    let mut nursery = Vec::new();
    let mut floats = Vec::new();
    let mut ctx = JitRuntimeCtx::new_empty(None);
    ctx.refresh_from_vecs(&mut nursery, &[], &mut floats, &[]);
    let mut host = StrBatchHost { calls: Vec::new() };

    let s_beta1 = Value::from_short_str("beta").unwrap();
    let s_beta2 = Value::from_short_str("beta").unwrap();
    let s_alph = Value::from_short_str("alph").unwrap();
    let heap_a = Value::from_vector(1, 0);
    let heap_b = Value::from_vector(1, 1);

    // Inline ShortStr equality/inequality & identical heap-string check: 0 host calls!
    assert_eq!(
        str_eq_prog.call_with_ctx(&[s_beta1, s_beta2], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::T)
    );
    assert_eq!(
        str_eq_prog.call_with_ctx(&[s_beta1, s_alph], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::NIL)
    );
    assert_eq!(
        str_eq_prog.call_with_ctx(&[heap_a, heap_a], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::T)
    );
    assert_eq!(host.calls, Vec::new());

    // Distinct heap strings fall back to FALLBACK_STR_EQ2 cleanly.
    assert_eq!(
        str_eq_prog.call_with_ctx(&[heap_a, heap_b], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::NIL)
    );
    assert_eq!(host.calls, vec![host_op::FALLBACK_STR_EQ2]);
    host.calls.clear();

    // Fused StrEq2 + JumpIfNil works for ShortStr, identical heap strings, and fallback.
    let fused_str_eq_prog = compile_jit(&JitProgram {
        arity: 2,
        ops: vec![
            JitOp::GetLocal(0),
            JitOp::GetLocal(1),
            JitOp::StrEq2,
            JitOp::JumpIfNil(6),
            JitOp::Const(Value::from_fixnum(111)),
            JitOp::Return,
            JitOp::Const(Value::from_fixnum(222)),
            JitOp::Return,
        ],
    })
    .expect("compile fused StrEq2");
    assert_eq!(
        fused_str_eq_prog.call_with_ctx(&[s_beta1, s_beta2], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::from_fixnum(111))
    );
    assert_eq!(
        fused_str_eq_prog.call_with_ctx(&[s_beta1, s_alph], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::from_fixnum(222))
    );
    assert_eq!(
        fused_str_eq_prog.call_with_ctx(&[heap_a, heap_a], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::from_fixnum(111))
    );
    assert_eq!(host.calls, Vec::new());
    assert_eq!(
        fused_str_eq_prog.call_with_ctx(&[heap_a, heap_b], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::from_fixnum(222))
    );
    assert_eq!(host.calls, vec![host_op::FALLBACK_STR_EQ2]);
    host.calls.clear();

    // call_2arg_batch runs fixnum 2-arg function cleanly and stops on HostError index.
    let add_prog = compile_jit(&JitProgram {
        arity: 2,
        ops: vec![
            JitOp::GetLocal(0),
            JitOp::GetLocal(1),
            JitOp::Add2,
            JitOp::Return,
        ],
    })
    .expect("compile Add2");
    let ok_pairs: Vec<(Value, Value)> = (0..10)
        .map(|i| (Value::from_fixnum(i), Value::from_fixnum(i * 2)))
        .collect();
    assert_eq!(
        add_prog.call_2arg_batch(&ok_pairs, &mut ctx, &mut host),
        Ok(())
    );

    let mut mixed_pairs = ok_pairs;
    mixed_pairs.push((Value::NIL, Value::from_fixnum(1)));
    assert_eq!(
        add_prog.call_2arg_batch(&mixed_pairs, &mut ctx, &mut host),
        Err((10, JitHostCallResult::HostError))
    );
}

#[test]
fn jit_nth_and_last1_fast_path() {
    use rucl_core::{ConsArena, Value};
    use rucl_jit::{JitHost, JitHostCallResult, JitRuntimeCtx, host_op};

    struct NthLastHost {
        fallbacks: Vec<u32>,
    }
    impl JitHost for NthLastHost {
        fn host_call(
            &mut self,
            _ctx: &mut JitRuntimeCtx,
            op_kind: u32,
            _op_arg: u64,
            _args: &[Value],
        ) -> Option<Value> {
            self.fallbacks.push(op_kind);
            if matches!(op_kind, host_op::FALLBACK_NTH | host_op::FALLBACK_LAST1) {
                Some(Value::from_fixnum(-99))
            } else {
                None
            }
        }
    }

    let nth_fn = compile_jit(&JitProgram {
        arity: 2,
        ops: vec![
            JitOp::GetLocal(0),
            JitOp::GetLocal(1),
            JitOp::Nth,
            JitOp::Return,
        ],
    })
    .expect("compile Nth");
    let last_fn = compile_jit(&JitProgram {
        arity: 1,
        ops: vec![JitOp::GetLocal(0), JitOp::Last1, JitOp::Return],
    })
    .expect("compile Last1");

    let mut arena = ConsArena::with_nursery_capacity(64);
    // Mixed nursery + old-gen 5-element list (10 20 30 40 50)
    let c5 = arena.cons_old(Value::from_fixnum(50), Value::NIL);
    let c4 = arena.cons_old(Value::from_fixnum(40), c5);
    let c3 = arena.cons(Value::from_fixnum(30), c4);
    let c2 = arena.cons(Value::from_fixnum(20), c3);
    let c1 = arena.cons(Value::from_fixnum(10), c2);
    // Dotted list (10 . 99)
    let dotted = arena.cons(Value::from_fixnum(10), Value::from_fixnum(99));

    let (nursery, old, _) = arena.jit_buffers_mut(0);
    let mut floats = Vec::new();
    let entries = Vec::new();
    let mut ctx = JitRuntimeCtx::new_empty(None);
    ctx.refresh_from_vecs(nursery, old, &mut floats, &entries);
    let mut host = NthLastHost {
        fallbacks: Vec::new(),
    };

    assert_eq!(
        nth_fn.call_with_ctx(&[Value::from_fixnum(0), c1], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::from_fixnum(10))
    );
    assert_eq!(
        nth_fn.call_with_ctx(&[Value::from_fixnum(4), c1], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::from_fixnum(50))
    );
    assert_eq!(
        nth_fn.call_with_ctx(&[Value::from_fixnum(9), c1], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::NIL)
    );
    assert_eq!(
        nth_fn.call_with_ctx(&[Value::from_fixnum(0), Value::NIL], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::NIL)
    );
    assert_eq!(
        last_fn.call_with_ctx(&[c1], &mut ctx, &mut host),
        JitHostCallResult::Value(c5)
    );
    assert_eq!(
        last_fn.call_with_ctx(&[Value::NIL], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::NIL)
    );
    assert_eq!(
        last_fn.call_with_ctx(&[dotted], &mut ctx, &mut host),
        JitHostCallResult::Value(dotted)
    );
    assert_eq!(host.fallbacks, Vec::new());

    // Negative index and dotted-tail NTH fall back cleanly
    assert_eq!(
        nth_fn.call_with_ctx(&[Value::from_fixnum(-1), c1], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::from_fixnum(-99))
    );
    assert_eq!(
        nth_fn.call_with_ctx(&[Value::from_fixnum(1), dotted], &mut ctx, &mut host),
        JitHostCallResult::Value(Value::from_fixnum(-99))
    );
    assert_eq!(
        host.fallbacks,
        vec![host_op::FALLBACK_NTH, host_op::FALLBACK_NTH]
    );
}

#[test]
fn jit_safety_zero_elides_fixnum_tag_checks() {
use rucl_core::Value;
    use rucl_jit::{JitHostCallResult, JitRuntimeCtx, compile_jit_with_opts};

    struct NoHost;
    impl rucl_jit::JitHost for NoHost {
        fn host_call(
            &mut self,
            _ctx: &mut JitRuntimeCtx,
            _op_kind: u32,
            _op_arg: u64,
            _args: &[Value],
        ) -> Option<Value> {
            None
        }
    }

    let prog = JitProgram {
        arity: 2,
        ops: vec![
            JitOp::GetLocal(0),
            JitOp::GetLocal(1),
            JitOp::Add2,
            JitOp::Return,
        ],
    };
    let safe_fn = compile_jit(&prog).expect("compile safe");
    let fast_fn = compile_jit_with_opts(&prog, 2, true).expect("compile safety 0");

    let mut ctx = JitRuntimeCtx::new_empty(None);
    let mut host = NoHost;
    assert_eq!(
        fast_fn.call_with_ctx(
            &[Value::from_fixnum(19), Value::from_fixnum(23)],
            &mut ctx,
            &mut host
        ),
        JitHostCallResult::Value(Value::from_fixnum(42))
    );
    assert!(
        fast_fn.code_len() < safe_fn.code_len(),
        "expected safety_zero code ({}) to be shorter than checked code ({})",
        fast_fn.code_len(),
        safe_fn.code_len()
    );
}

#[test]
fn jit_return_type_derivation_known_host_ops() {
use rucl_core::Value;
    use rucl_jit::{host_op, verify_layout};

    let prog = JitProgram {
        arity: 2,
        ops: vec![
            JitOp::GetLocal(0),
            JitOp::GetLocal(1),
            JitOp::HostCall {
                kind: host_op::VECTOR_PUSH_EXTEND as u16,
                argc: 2,
                pushes: 1,
                arg: 0,
            },
            JitOp::Const(Value::from_fixnum(1)),
            JitOp::Add2,
            JitOp::Return,
        ],
    };
    let layout = verify_layout(&prog).expect("verify layout");
    // At Add2 (pc = 4), params are slots 0..2 and stack operands are slots 2..4 (push_res, 1).
    assert_eq!(layout.fixnum_masks[4] & 0b1100, 0b1100);
    assert_eq!(layout.non_nil_masks[4] & 0b1100, 0b1100);
}

#[test]
fn jit_unboxed_scalar_f64_loop_zero_heap_allocations() {
    // Mirrors SS-DOUBLE-FLOAT-LOOP:
    // (defun dfl (n)
    //   (let ((acc 0.0d0) (step 0.000125d0))
    //     (dotimes (i n acc)
    //       (let ((d (if (zerop (logand i 1)) step (- 0 step))))
    //         (setq acc (+ acc (+ 1.0d0 d)))))))
    // Floats table has ONLY 3 constants (indices 0, 1, 2) and capacity 4 (room for 1 return box!).
    let c_zero = Value::from_heap_number(0, 0);
    let c_step = Value::from_heap_number(0, 1);
    let c_one = Value::from_heap_number(0, 2);
    let prog = JitProgram {
        arity: 1,
        ops: vec![
            JitOp::Const(c_zero),               // 0: slot 1 = acc = 0.0d0
            JitOp::Const(c_step),               // 1: slot 2 = step = 0.000125d0
            JitOp::GetLocal(0),                 // 2: slot 3 = n
            JitOp::Const(Value::from_fixnum(0)), // 3: slot 4 = i = 0
            JitOp::JumpIfNotCmpLocal {
                cmp: JitCmp::Ge,
                lhs: 4,
                rhs: 3,
                target: 6,
            },                                  // 4: loop head
            JitOp::Jump(26),                    // 5: exit
            JitOp::GetLocal(4),                 // 6: i
            JitOp::Const(Value::from_fixnum(1)), // 7: 1
            JitOp::Logand2,                     // 8: (logand i 1)
            JitOp::Zerop,                       // 9: (zerop ...)
            JitOp::JumpIfNil(13),               // 10
            JitOp::GetLocal(2),                 // 11: d = step
            JitOp::Jump(16),                    // 12
            JitOp::Const(Value::from_fixnum(0)), // 13: 0
            JitOp::GetLocal(2),                 // 14: step
            JitOp::Sub2,                        // 15: d = (- 0 step)
            JitOp::GetLocal(1),                 // 16: acc
            JitOp::Const(c_one),                // 17: 1.0d0
            JitOp::GetLocal(5),                 // 18: d
            JitOp::Add2,                        // 19: (+ 1.0d0 d)
            JitOp::Add2,                        // 20: (+ acc ...)
            JitOp::SetLocal(1),                 // 21: acc = ...
            JitOp::TrimLocals(5),               // 22
            JitOp::Pop,                         // 23
            JitOp::AddConstAssignLocal {
                dst: 4,
                imm: Value::from_fixnum(1),
            },                                  // 24: i += 1
            JitOp::Jump(4),                     // 25
            JitOp::GetLocal(1),                 // 26: return acc
            JitOp::TrimLocals(1),               // 27
            JitOp::Return,                      // 28
        ],
    };

    let code = compile_jit(&prog).expect("aarch64 should compile unboxed f64 loop");
    let mut nursery = Vec::new();
    let old = Vec::new();
    let mut total_cons = 0_u64;
    let mut floats = Vec::with_capacity(4);
    floats.push(0.0_f64);
    floats.push(0.000_125_f64);
    floats.push(1.0_f64);

    let res = code
        .call_with_heaps(
            &[Value::from_fixnum(10_000)],
            &mut nursery,
            &old,
            &mut total_cons,
            &mut floats,
            &[],
        )
        .expect("unboxed f64 loop must execute without deopt or float-heap overflow");
    let (kind, idx) = res.as_heap_number().expect("expected boxed DoubleFloat return");
    assert_eq!(kind, 0);
    let val = floats[idx as usize];
    assert!((val - 10_000.0_f64).abs() < 1e-6, "got {val}");
    // Zero allocations inside the 10,000-iteration loop (only 3 constants + 1 return box)!
    assert!(
        floats.len() <= 4,
        "expected <= 4 heap floats (zero loop boxing), got {}",
        floats.len()
    );
}

#[test]
fn jit_sbcl_arm64_fcsel_fneg_fmov_imm_literal_pool_and_tbnz() {
    use rucl_jit::{FastBuiltinIds, compile_jit_with_declared_and_floats};

    // 1. Branchless TST + FNEG + FCSEL + FMOV Dd, XZR (+0.0) + FMOV Dd, #1.0 + PC-relative literal pool (0.000125)
    let c_zero = Value::from_heap_number(0, 0);
    let c_step = Value::from_heap_number(0, 1);
    let c_one = Value::from_heap_number(0, 2);
    let prog = JitProgram {
        arity: 1,
        ops: vec![
            JitOp::Const(c_zero),               // 0: acc = 0.0d0 -> FMOV Dd, XZR
            JitOp::Const(c_step),               // 1: step = 0.000125d0 -> LDR Dd, [PC, #off]
            JitOp::GetLocal(0),                 // 2: n
            JitOp::Const(Value::from_fixnum(0)), // 3: i = 0
            JitOp::JumpIfNotCmpLocal {
                cmp: JitCmp::Ge,
                lhs: 4,
                rhs: 3,
                target: 6,
            },                                  // 4
            JitOp::Jump(23),                    // 5
            JitOp::GetLocal(1),                 // 6: acc
            JitOp::Const(c_one),                // 7: 1.0d0 -> FMOV Dd, #1.0
            JitOp::GetLocal(4),                 // 8: i
            JitOp::Const(Value::from_fixnum(1)), // 9: 1
            JitOp::Logand2,                     // 10
            JitOp::Zerop,                       // 11
            JitOp::JumpIfNil(15),               // 12 -> fused into TST + FNEG + FCSEL!
            JitOp::GetLocal(2),                 // 13: step
            JitOp::Jump(18),                    // 14
            JitOp::Const(Value::from_fixnum(0)), // 15: 0
            JitOp::GetLocal(2),                 // 16: step
            JitOp::Sub2,                        // 17: (- 0 step)
            JitOp::Add2,                        // 18: (+ 1.0d0 (+/- step))
            JitOp::Add2,                        // 19: (+ acc ...)
            JitOp::PopSetLocal(1),              // 20
            JitOp::AddConstAssignLocal {
                dst: 4,
                imm: Value::from_fixnum(1),
            },                                  // 21
            JitOp::Jump(4),                     // 22
            JitOp::GetLocal(1),                 // 23
            JitOp::TrimLocals(1),               // 24
            JitOp::Return,                      // 25
        ],
    };

    let init_floats = vec![0.0_f64, 0.000_125_f64, 1.0_f64];
    let code = compile_jit_with_declared_and_floats(
        &prog,
        1,
        false,
        &FastBuiltinIds::default(),
        0,
        &init_floats,
    )
    .expect("compile branchless FCSEL + literal pool loop");

    let mut nursery = Vec::new();
    let old = Vec::new();
    let mut total_cons = 0_u64;
    let mut floats = Vec::with_capacity(8);
    floats.extend_from_slice(&init_floats);

    // Even iteration count (10_000): +step and -step cancel -> 10000.0
    let res_even = code
        .call_with_heaps(
            &[Value::from_fixnum(10_000)],
            &mut nursery,
            &old,
            &mut total_cons,
            &mut floats,
            &[],
        )
        .expect("even count");
    let (_, idx_even) = res_even.as_heap_number().unwrap();
    assert!((floats[idx_even as usize] - 10_000.0).abs() < 1e-6);

    // Odd iteration count (10_001): one extra +step -> 10001.000125
    let res_odd = code
        .call_with_heaps(
            &[Value::from_fixnum(10_001)],
            &mut nursery,
            &old,
            &mut total_cons,
            &mut floats,
            &[],
        )
        .expect("odd count");
    let (_, idx_odd) = res_odd.as_heap_number().unwrap();
    assert!(
        (floats[idx_odd as usize] - 10_001.000_125).abs() < 1e-6,
        "got {}",
        floats[idx_odd as usize]
    );

    // 2. General TBNZ bit-test branch: (if (zerop (logand x 4)) 11 22)
    let tbnz_prog = JitProgram {
        arity: 1,
        ops: vec![
            JitOp::GetLocal(0),
            JitOp::Const(Value::from_fixnum(4)),
            JitOp::Logand2,
            JitOp::Zerop,
            JitOp::JumpIfNil(7),
            JitOp::Const(Value::from_fixnum(11)),
            JitOp::Return,
            JitOp::Const(Value::from_fixnum(22)),
            JitOp::Return,
        ],
    };
    let tbnz_code = compile_jit_with_declared_and_floats(
        &tbnz_prog,
        1,
        false,
        &FastBuiltinIds::default(),
        1, // param 0 declared fixnum
        &[],
    )
    .expect("compile TBNZ bit test");
    assert_eq!(
        tbnz_code.call_with_heaps(
            &[Value::from_fixnum(3)],
            &mut nursery,
            &old,
            &mut total_cons,
            &mut floats,
            &[],
        ),
        Some(Value::from_fixnum(11))
    );
    assert_eq!(
        tbnz_code.call_with_heaps(
            &[Value::from_fixnum(4)],
            &mut nursery,
            &old,
            &mut total_cons,
            &mut floats,
            &[],
        ),
        Some(Value::from_fixnum(22))
    );
    assert_eq!(
        tbnz_code.call_with_heaps(
            &[Value::from_fixnum(12)],
            &mut nursery,
            &old,
            &mut total_cons,
            &mut floats,
            &[],
        ),
        Some(Value::from_fixnum(22))
    );

    // 3. Exact-dyadic NEON FADD.2D vs non-dyadic sequential fallback bit-exactness check
    // Program matching SS-DOUBLE-FLOAT-LOOP (`SetLocal(1); TrimLocals(5); Pop`)
    let alt_prog = JitProgram {
        arity: 1,
        ops: vec![
            JitOp::Const(c_zero),               // 0: acc = 0.0
            JitOp::Const(c_step),               // 1: step
            JitOp::GetLocal(0),                 // 2: n
            JitOp::Const(Value::from_fixnum(0)), // 3: i = 0
            JitOp::JumpIfNotCmpLocal {
                cmp: JitCmp::Ge,
                lhs: 4,
                rhs: 3,
                target: 6,
            },                                  // 4
            JitOp::Jump(26),                    // 5
            JitOp::GetLocal(4),                 // 6: i
            JitOp::Const(Value::from_fixnum(1)), // 7: 1
            JitOp::Logand2,                     // 8
            JitOp::Zerop,                       // 9
            JitOp::JumpIfNil(13),               // 10
            JitOp::GetLocal(2),                 // 11: step
            JitOp::Jump(16),                    // 12
            JitOp::Const(Value::from_fixnum(0)), // 13: 0
            JitOp::GetLocal(2),                 // 14: step
            JitOp::Sub2,                        // 15: (- 0 step)
            JitOp::GetLocal(1),                 // 16: acc
            JitOp::Const(c_one),                // 17: 1.0
            JitOp::GetLocal(5),                 // 18: d
            JitOp::Add2,                        // 19
            JitOp::Add2,                        // 20
            JitOp::SetLocal(1),                 // 21
            JitOp::TrimLocals(5),               // 22
            JitOp::Pop,                         // 23
            JitOp::AddConstAssignLocal {
                dst: 4,
                imm: Value::from_fixnum(1),
            },                                  // 24
            JitOp::Jump(4),                     // 25
            JitOp::GetLocal(1),                 // 26
            JitOp::TrimLocals(1),               // 27
            JitOp::Return,                      // 28
        ],
    };

    for (step_val, n) in [(0.125_f64, 1001_i64), (0.000_125_f64, 1001_i64), (0.1_f64, 1001_i64)] {
        let mut f_pool = vec![0.0_f64, step_val, 1.0_f64];
        let c = compile_jit_with_declared_and_floats(
            &alt_prog,
            1,
            false,
            &FastBuiltinIds::default(),
            1,
            &f_pool,
        )
        .expect("compile alt_prog");
        f_pool.reserve(4);
        let res = c
            .call_with_heaps(
                &[Value::from_fixnum(n)],
                &mut nursery,
                &old,
                &mut total_cons,
                &mut f_pool,
                &[],
            )
            .expect("run alt_prog");
        let (_, idx) = res.as_heap_number().unwrap();
        let got = f_pool[idx as usize];
        let mut expected = 0.0_f64;
        for i in 0..n {
            let d = if (i & 1) == 0 { step_val } else { -step_val };
            expected += 1.0_f64 + d;
        }
        assert_eq!(
            got.to_bits(),
            expected.to_bits(),
            "step={step_val}, n={n}: got={got} ({:#x}) != expected={expected} ({:#x})",
            got.to_bits(),
            expected.to_bits()
        );
    }
}
