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
    assert_eq!(
        tak_code.call(&[
            Value::from_fixnum(10),
            Value::from_fixnum(5),
            Value::from_f32(1.0),
        ]),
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
