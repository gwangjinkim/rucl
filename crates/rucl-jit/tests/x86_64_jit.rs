//! Milestone 5.2 TDD Tests: x86-64 System V Native JIT Backend.
//!
//! Includes cross-platform machine-code emission & offset verification tests (run on
//! ARM64 macOS as well as x86-64) plus `#[cfg(target_arch = "x86_64")]` live execution tests.

use rucl_core::Value;
use rucl_jit::{
    FastBuiltinIds, JitCmp, JitOp, JitProgram, JitRuntimeCtx, verify_layout_with_declared,
    x86_64::emit_x86_64_bytes,
};

#[test]
fn x86_64_emits_valid_machine_code_for_arith_and_tak() {
    // Simple fixnum arithmetic: (+ arg0 arg1)
    let add_prog = JitProgram {
        arity: 2,
        ops: vec![
            JitOp::GetLocal(0),
            JitOp::GetLocal(1),
            JitOp::Add2,
            JitOp::Return,
        ],
    };
    let add_layout = verify_layout_with_declared(&add_prog, 2, 0b11).unwrap();
    let add_buf = emit_x86_64_bytes(
        &add_prog,
        &add_layout,
        2,
        true,
        &FastBuiltinIds::default(),
    )
    .expect("x86_64 encoder should compile (+ a b)");

    assert!(add_buf.bytes.len() > 24);
    // System V prologue starts with `push rbp; mov rbp, rsp` -> `[0x55, 0x48, 0x89, 0xE5]`.
    assert_eq!(&add_buf.bytes[0..4], &[0x55, 0x48, 0x89, 0xE5]);
    assert!(add_buf.internal_entry_offset > 0);
    assert!(add_buf.internal_entry_offset < add_buf.bytes.len());
    assert!(add_buf.bytes.contains(&0xC3));

    // Recursive TAK(x, y, z)
    let tak_prog = JitProgram {
        arity: 3,
        ops: vec![
            JitOp::JumpIfNotCmpLocal {
                cmp: JitCmp::Lt,
                lhs: 1,
                rhs: 0,
                target: 4,
            },
            JitOp::Jump(6),
            JitOp::Nil,
            JitOp::Pop,
            JitOp::GetLocal(2),
            JitOp::Return,
            JitOp::GetLocal(0),
            JitOp::Const(Value::from_fixnum(1)),
            JitOp::Sub2,
            JitOp::GetLocal(1),
            JitOp::GetLocal(2),
            JitOp::CallSelf(3),
            JitOp::GetLocal(1),
            JitOp::Const(Value::from_fixnum(1)),
            JitOp::Sub2,
            JitOp::GetLocal(2),
            JitOp::GetLocal(0),
            JitOp::CallSelf(3),
            JitOp::GetLocal(2),
            JitOp::Const(Value::from_fixnum(1)),
            JitOp::Sub2,
            JitOp::GetLocal(0),
            JitOp::GetLocal(1),
            JitOp::CallSelf(3),
            JitOp::TailCallSelf(3),
        ],
    };
    let tak_layout = verify_layout_with_declared(&tak_prog, 3, 0b111).unwrap();
    let tak_buf = emit_x86_64_bytes(
        &tak_prog,
        &tak_layout,
        3,
        false,
        &FastBuiltinIds::default(),
    )
    .expect("x86_64 encoder should compile recursive TAK");
    assert!(tak_buf.bytes.len() > 64);
    assert!(tak_buf.internal_entry_offset > 0);
    assert!(tak_buf.internal_entry_offset < tak_buf.bytes.len());
    assert!(tak_buf.bytes.contains(&0xC3));

    // Countdown loop using fused `AddConstAssignLocal` and `JumpIfNotCmpLocalConst`
    let loop_prog = JitProgram {
        arity: 2, // (i, limit)
        ops: vec![
            JitOp::JumpIfNotCmpLocalConst {
                cmp: JitCmp::Lt,
                lhs: 0,
                imm: Value::from_fixnum(100),
                target: 3,
            },
            JitOp::AddConstAssignLocal {
                dst: 0,
                imm: Value::from_fixnum(1),
            },
            JitOp::Jump(0),
            JitOp::GetLocal(0),
            JitOp::Return,
        ],
    };
    let loop_layout = verify_layout_with_declared(&loop_prog, 2, 0b11).unwrap();
    let loop_buf = emit_x86_64_bytes(
        &loop_prog,
        &loop_layout,
        2,
        false,
        &FastBuiltinIds::default(),
    )
    .expect("x86_64 encoder should compile fused countdown loop");
    assert!(loop_buf.bytes.len() > 32);
}

#[test]
fn x86_64_emits_cons_car_cdr_and_host_call_bridge() {
    let prog = JitProgram {
        arity: 2,
        ops: vec![
            JitOp::GetLocal(0),
            JitOp::Consp,
            JitOp::JumpIfNil(6),
            JitOp::GetLocal(0),
            JitOp::Car,
            JitOp::Return,
            JitOp::GetLocal(0),
            JitOp::GetLocal(1),
            JitOp::Cons,
            JitOp::Dup,
            JitOp::Cdr,
            JitOp::Pop,
            JitOp::HostCall {
                kind: rucl_jit::host_op::GET_GLOBAL as u16,
                argc: 0,
                pushes: 1,
                arg: 0,
            },
            JitOp::Return,
        ],
    };
    let layout = verify_layout_with_declared(&prog, 2, 0).unwrap();
    let buf = emit_x86_64_bytes(&prog, &layout, 2, false, &FastBuiltinIds::default())
        .expect("x86_64 encoder should compile Cons/Car/Cdr/Consp/HostCall");
    assert_eq!(&buf.bytes[0..4], &[0x55, 0x48, 0x89, 0xE5]);
    assert!(buf.bytes.contains(&0xC3));
}

#[test]
fn x86_64_ctx_offsets_match_runtime_ctx() {
    assert_eq!(rucl_jit::x86_64::CTX_OFF_NURSERY_PTR, std::mem::offset_of!(JitRuntimeCtx, nursery_ptr) as i32);
    assert_eq!(rucl_jit::x86_64::CTX_OFF_NURSERY_LEN, std::mem::offset_of!(JitRuntimeCtx, nursery_len) as i32);
    assert_eq!(rucl_jit::x86_64::CTX_OFF_NURSERY_CAP, std::mem::offset_of!(JitRuntimeCtx, nursery_cap) as i32);
    assert_eq!(rucl_jit::x86_64::CTX_OFF_OLD_PTR, std::mem::offset_of!(JitRuntimeCtx, old_ptr) as i32);
    assert_eq!(rucl_jit::x86_64::CTX_OFF_OLD_LEN, std::mem::offset_of!(JitRuntimeCtx, old_len) as i32);
    assert_eq!(rucl_jit::x86_64::CTX_OFF_JIT_ENTRIES_LEN, std::mem::offset_of!(JitRuntimeCtx, jit_entries_len) as i32);
    assert_eq!(rucl_jit::x86_64::CTX_OFF_JIT_ENTRIES_PTR, std::mem::offset_of!(JitRuntimeCtx, jit_entries_ptr) as i32);
    assert_eq!(rucl_jit::x86_64::CTX_OFF_HOST_FN, std::mem::offset_of!(JitRuntimeCtx, host_fn) as i32);
    assert_eq!(rucl_jit::x86_64::CTX_OFF_HOST_STATUS, std::mem::offset_of!(JitRuntimeCtx, host_status) as i32);
    assert_eq!(rucl_jit::x86_64::CTX_OFF_JIT_ARITIES_PTR, std::mem::offset_of!(JitRuntimeCtx, jit_arities_ptr) as i32);
    assert_eq!(rucl_jit::x86_64::CTX_OFF_JIT_ARITIES_LEN, std::mem::offset_of!(JitRuntimeCtx, jit_arities_len) as i32);
}

#[cfg(target_arch = "x86_64")]
#[test]
fn x86_64_native_exec_arith_loops_tak_cons_and_host() {
    use rucl_core::{Cons, ConsArena};
    use rucl_jit::{JitHost, JitHostCallResult, compile_jit_with_declared};

    struct DummyHost;
    impl JitHost for DummyHost {
        fn host_call(
            &mut self,
            _ctx: &mut JitRuntimeCtx,
            op_kind: u32,
            op_arg: u64,
            args: &[Value],
        ) -> Option<Value> {
            let sum: i64 = args.iter().filter_map(|v| v.as_fixnum()).sum();
            Some(Value::from_fixnum(sum + i64::from(op_kind) + op_arg as i64))
        }
    }

    // 1. Arithmetic & comparisons & overflow deopt
    let arith_prog = JitProgram {
        arity: 2,
        ops: vec![
            JitOp::GetLocal(0),
            JitOp::GetLocal(1),
            JitOp::Add2,
            JitOp::Return,
        ],
    };
    let arith_jit = compile_jit_with_declared(&arith_prog, 2, false, &FastBuiltinIds::default(), 0).unwrap();
    assert_eq!(
        arith_jit.call(&[Value::from_fixnum(19), Value::from_fixnum(23)]),
        Some(Value::from_fixnum(42))
    );
    // Overflow triggers clean deopt (`None`)
    assert_eq!(
        arith_jit.call(&[
            Value::from_fixnum(Value::MOST_POSITIVE_FIXNUM),
            Value::from_fixnum(1)
        ]),
        None
    );

    // 2. Recursive TAK(18, 12, 6) == 7
    let tak_prog = JitProgram {
        arity: 3,
        ops: vec![
            JitOp::JumpIfNotCmpLocal {
                cmp: JitCmp::Lt,
                lhs: 1,
                rhs: 0,
                target: 2,
            },
            JitOp::Jump(4),
            JitOp::GetLocal(2),
            JitOp::Return,
            JitOp::GetLocal(0),
            JitOp::Const(Value::from_fixnum(1)),
            JitOp::Sub2,
            JitOp::GetLocal(1),
            JitOp::GetLocal(2),
            JitOp::CallSelf(3),
            JitOp::GetLocal(1),
            JitOp::Const(Value::from_fixnum(1)),
            JitOp::Sub2,
            JitOp::GetLocal(2),
            JitOp::GetLocal(0),
            JitOp::CallSelf(3),
            JitOp::GetLocal(2),
            JitOp::Const(Value::from_fixnum(1)),
            JitOp::Sub2,
            JitOp::GetLocal(0),
            JitOp::GetLocal(1),
            JitOp::CallSelf(3),
            JitOp::TailCallSelf(3),
        ],
    };
    let tak_jit = compile_jit_with_declared(&tak_prog, 3, true, &FastBuiltinIds::default(), 0b111).unwrap();
    assert_eq!(
        tak_jit.call(&[
            Value::from_fixnum(18),
            Value::from_fixnum(12),
            Value::from_fixnum(6),
        ]),
        Some(Value::from_fixnum(7))
    );

    // 3. Nursery Cons / Car / Cdr & HostCall
    let cons_prog = JitProgram {
        arity: 2,
        ops: vec![
            JitOp::GetLocal(0),
            JitOp::GetLocal(1),
            JitOp::Cons,
            JitOp::Dup,
            JitOp::Car,
            JitOp::PopSetLocal(0),
            JitOp::Cdr,
            JitOp::GetLocal(0),
            JitOp::HostCall {
                kind: rucl_jit::host_op::GET_GLOBAL as u16,
                argc: 2,
                pushes: 1,
                arg: 10,
            },
            JitOp::Return,
        ],
    };
    let cons_jit = compile_jit_with_declared(&cons_prog, 2, false, &FastBuiltinIds::default(), 0).unwrap();
    let mut nursery: Vec<Cons> = Vec::with_capacity(64);
    let old: Vec<Cons> = Vec::new();
    let mut total_cons = 0_u64;
    let mut floats = Vec::new();
    let mut host = DummyHost;
    let res = cons_jit.call_with_host(
        &[Value::from_fixnum(10), Value::from_fixnum(20)],
        &mut nursery,
        &old,
        &mut total_cons,
        &mut floats,
        &[],
        &mut host,
    );
    assert_eq!(res, JitHostCallResult::Value(Value::from_fixnum(41)));
    assert_eq!(total_cons, 1);
    let _ = ConsArena::default();
}
