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
