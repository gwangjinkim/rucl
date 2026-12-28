//! Opt-in Tier-3 SSA optimizing compiler backed by Cranelift (`--features tier3-cranelift`).
//!
//! Designed strictly as a hot-function promotion tier alongside the hand-rolled ARM64 Tier-2 JIT:
//! - Default builds have zero Cranelift dependency, preserving 19x–49x faster cold ASDF compile+load.
//! - Any `JitOp` not yet lowered returns `None`, falling back seamlessly to Tier-2 ARM64.

use crate::native::{JitCmp, JitOp, JitProgram, verify_layout};
use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{AbiParam, InstBuilder, types};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{Linkage, Module};
use rucl_core::Value;

/// Compiled Tier-3 Cranelift machine code for a `JitProgram`.
///
/// Owns the underlying `JITModule` so executable memory stays valid for the lifetime of this value.
pub struct Tier3Code {
    _module: JITModule,
    code_ptr: *const u8,
    arity: u16,
}

// SAFETY: Compiled Cranelift code is immutable once finalized and performs no unsynchronized
// interior mutation of module state.
unsafe impl Send for Tier3Code {}
unsafe impl Sync for Tier3Code {}

impl Tier3Code {
    /// Invoke the compiled function with up to 4 tagged `Value` arguments.
    #[must_use]
    pub fn call(&self, args: &[Value]) -> Option<Value> {
        if args.len() != usize::from(self.arity) {
            return None;
        }
        let raw = unsafe {
            match self.arity {
                0 => {
                    let f: extern "C" fn() -> u64 = std::mem::transmute(self.code_ptr);
                    f()
                }
                1 => {
                    let f: extern "C" fn(u64) -> u64 = std::mem::transmute(self.code_ptr);
                    f(args[0].0)
                }
                2 => {
                    let f: extern "C" fn(u64, u64) -> u64 = std::mem::transmute(self.code_ptr);
                    f(args[0].0, args[1].0)
                }
                3 => {
                    let f: extern "C" fn(u64, u64, u64) -> u64 = std::mem::transmute(self.code_ptr);
                    f(args[0].0, args[1].0, args[2].0)
                }
                4 => {
                    let f: extern "C" fn(u64, u64, u64, u64) -> u64 =
                        std::mem::transmute(self.code_ptr);
                    f(args[0].0, args[1].0, args[2].0, args[3].0)
                }
                _ => return None,
            }
        };
        Some(Value(raw))
    }
}

/// Compile a pure fixnum/control-flow `JitProgram` via Cranelift SSA (`opt_level = "speed"`).
///
/// Returns `None` if the program contains any opcode not yet lowered by Tier-3 or if target setup
/// fails.
#[must_use]
pub fn compile_tier3_cranelift(program: &JitProgram) -> Option<Tier3Code> {
    if program.arity > 4 || program.ops.is_empty() {
        return None;
    }
    // Pre-check that every reachable opcode is supported before initializing JITModule.
    let layout = verify_layout(program)?;
    for (pc, &op) in program.ops.iter().enumerate() {
        if layout.depths[pc].is_none() {
            continue;
        }
        if !is_supported_tier3_op(op) {
            return None;
        }
    }

    let mut flag_builder = settings::builder();
    flag_builder.set("opt_level", "speed").ok()?;
    flag_builder.set("use_colocated_libcalls", "false").ok()?;
    let isa_builder = cranelift_native::builder().ok()?;
    let isa = isa_builder
        .finish(settings::Flags::new(flag_builder))
        .ok()?;
    let builder = JITBuilder::with_isa(isa, cranelift_module::default_libcall_names());
    let mut module = JITModule::new(builder);
    let mut ctx = module.make_context();

    for _ in 0..program.arity {
        ctx.func.signature.params.push(AbiParam::new(types::I64));
    }
    ctx.func.signature.returns.push(AbiParam::new(types::I64));

    let func_id = module
        .declare_function("rucl_tier3_fn", Linkage::Export, &ctx.func.signature)
        .ok()?;

    let mut fbx = FunctionBuilderContext::new();
    let mut fb = FunctionBuilder::new(&mut ctx.func, &mut fbx);

    // One Cranelift Variable per stack/local slot so SSA construction handles loops & merges.
    let num_slots = usize::from(layout.max_slots);
    let mut vars = Vec::with_capacity(num_slots);
    for s in 0..num_slots {
        let v = Variable::from_u32(s as u32);
        fb.declare_var(v, types::I64);
        vars.push(v);
    }

    // Collect basic-block leader PCs: pc 0 and every branch target (plus fallthrough after jumps).
    let n = program.ops.len();
    let mut is_leader = vec![false; n];
    is_leader[0] = true;
    for (pc, &op) in program.ops.iter().enumerate() {
        if layout.depths[pc].is_none() {
            continue;
        }
        if let Some(t) = op.branch_target() {
            let tu = t as usize;
            if tu >= n {
                return None;
            }
            is_leader[tu] = true;
            if pc + 1 < n {
                is_leader[pc + 1] = true;
            }
        } else if matches!(op, JitOp::Return) && pc + 1 < n {
            is_leader[pc + 1] = true;
        }
    }

    let mut blocks = vec![None; n];
    for (pc, &leader) in is_leader.iter().enumerate() {
        if leader && layout.depths[pc].is_some() {
            blocks[pc] = Some(fb.create_block());
        }
    }

    let entry = blocks[0]?;
    fb.append_block_params_for_function_params(entry);
    fb.switch_to_block(entry);

    let nil_val = fb.ins().iconst(types::I64, Value::NIL.0 as i64);
    let true_val = fb.ins().iconst(types::I64, Value::T.0 as i64);
    for (i, &var) in vars.iter().enumerate() {
        let init = if i < usize::from(program.arity) {
            fb.block_params(entry)[i]
        } else {
            nil_val
        };
        fb.def_var(var, init);
    }

    let mut cur_terminated = false;
    for (pc, &op) in program.ops.iter().enumerate() {
        if layout.depths[pc].is_none() {
            continue;
        }
        if pc > 0
            && let Some(blk) = blocks[pc]
        {
            if !cur_terminated {
                fb.ins().jump(blk, &[]);
            }
            fb.switch_to_block(blk);
            cur_terminated = false;
        }
        if cur_terminated {
            continue;
        }
        let d = usize::from(layout.depths[pc]?);
        match op {
            JitOp::Const(v) => {
                let cv = fb.ins().iconst(types::I64, v.0 as i64);
                fb.def_var(vars[d], cv);
            }
            JitOp::Nil => fb.def_var(vars[d], nil_val),
            JitOp::True => fb.def_var(vars[d], true_val),
            JitOp::Dup => {
                let v = fb.use_var(vars[d - 1]);
                fb.def_var(vars[d], v);
            }
            JitOp::Pop => {}
            JitOp::GetLocal(s) => {
                let v = fb.use_var(vars[usize::from(s)]);
                fb.def_var(vars[d], v);
            }
            JitOp::SetLocal(s) => {
                let v = fb.use_var(vars[d - 1]);
                fb.def_var(vars[usize::from(s)], v);
            }
            JitOp::PopSetLocal(s) => {
                let v = fb.use_var(vars[d - 1]);
                fb.def_var(vars[usize::from(s)], v);
            }
            JitOp::Add2 => {
                let a = fb.use_var(vars[d - 2]);
                let b = fb.use_var(vars[d - 1]);
                let r = fb.ins().iadd(a, b);
                fb.def_var(vars[d - 2], r);
            }
            JitOp::Sub2 => {
                let a = fb.use_var(vars[d - 2]);
                let b = fb.use_var(vars[d - 1]);
                let r = fb.ins().isub(a, b);
                fb.def_var(vars[d - 2], r);
            }
            JitOp::Mul2 => {
                let a = fb.use_var(vars[d - 2]);
                let b = fb.use_var(vars[d - 1]);
                let ua = fb.ins().sshr_imm(a, 3);
                let ub = fb.ins().sshr_imm(b, 3);
                let prod = fb.ins().imul(ua, ub);
                let r = fb.ins().ishl_imm(prod, 3);
                fb.def_var(vars[d - 2], r);
            }
            JitOp::AddLocalConst { slot, imm } => {
                let a = fb.use_var(vars[usize::from(slot)]);
                let c = fb.ins().iconst(types::I64, imm.0 as i64);
                let r = fb.ins().iadd(a, c);
                fb.def_var(vars[d], r);
            }
            JitOp::SubLocalConst { slot, imm } => {
                let a = fb.use_var(vars[usize::from(slot)]);
                let c = fb.ins().iconst(types::I64, imm.0 as i64);
                let r = fb.ins().isub(a, c);
                fb.def_var(vars[d], r);
            }
            JitOp::AddLocalLocal { lhs, rhs } => {
                let a = fb.use_var(vars[usize::from(lhs)]);
                let b = fb.use_var(vars[usize::from(rhs)]);
                let r = fb.ins().iadd(a, b);
                fb.def_var(vars[d], r);
            }
            JitOp::SubLocalLocal { lhs, rhs } => {
                let a = fb.use_var(vars[usize::from(lhs)]);
                let b = fb.use_var(vars[usize::from(rhs)]);
                let r = fb.ins().isub(a, b);
                fb.def_var(vars[d], r);
            }
            JitOp::AddConstAssignLocal { dst, imm } => {
                let a = fb.use_var(vars[usize::from(dst)]);
                let c = fb.ins().iconst(types::I64, imm.0 as i64);
                let r = fb.ins().iadd(a, c);
                fb.def_var(vars[usize::from(dst)], r);
            }
            JitOp::SubConstAssignLocal { dst, imm } => {
                let a = fb.use_var(vars[usize::from(dst)]);
                let c = fb.ins().iconst(types::I64, imm.0 as i64);
                let r = fb.ins().isub(a, c);
                fb.def_var(vars[usize::from(dst)], r);
            }
            JitOp::AddAssignLocal { dst, rhs } => {
                let a = fb.use_var(vars[usize::from(dst)]);
                let b = fb.use_var(vars[usize::from(rhs)]);
                let r = fb.ins().iadd(a, b);
                fb.def_var(vars[usize::from(dst)], r);
            }
            JitOp::Cmp2(cmp_kind) => {
                let a = fb.use_var(vars[d - 2]);
                let b = fb.use_var(vars[d - 1]);
                let cc = match cmp_kind {
                    JitCmp::NumEq => IntCC::Equal,
                    JitCmp::Lt => IntCC::SignedLessThan,
                    JitCmp::Le => IntCC::SignedLessThanOrEqual,
                    JitCmp::Gt => IntCC::SignedGreaterThan,
                    JitCmp::Ge => IntCC::SignedGreaterThanOrEqual,
                };
                let cmp = fb.ins().icmp(cc, a, b);
                let r = fb.ins().select(cmp, true_val, nil_val);
                fb.def_var(vars[d - 2], r);
            }
            JitOp::Eq2 => {
                let a = fb.use_var(vars[d - 2]);
                let b = fb.use_var(vars[d - 1]);
                let cmp = fb.ins().icmp(IntCC::Equal, a, b);
                let r = fb.ins().select(cmp, true_val, nil_val);
                fb.def_var(vars[d - 2], r);
            }
            JitOp::Not => {
                let a = fb.use_var(vars[d - 1]);
                let cmp = fb.ins().icmp(IntCC::Equal, a, nil_val);
                let r = fb.ins().select(cmp, true_val, nil_val);
                fb.def_var(vars[d - 1], r);
            }
            JitOp::Jump(target) => {
                let blk = blocks[target as usize]?;
                fb.ins().jump(blk, &[]);
                cur_terminated = true;
            }
            JitOp::JumpIfNil(target) => {
                let cond = fb.use_var(vars[d - 1]);
                let is_nil = fb.ins().icmp(IntCC::Equal, cond, nil_val);
                let t_blk = blocks[target as usize]?;
                let f_blk = blocks.get(pc + 1).copied().flatten()?;
                fb.ins().brif(is_nil, t_blk, &[], f_blk, &[]);
                cur_terminated = true;
            }
            JitOp::JumpIfTruthy(target) => {
                let cond = fb.use_var(vars[d - 1]);
                let is_truthy = fb.ins().icmp(IntCC::NotEqual, cond, nil_val);
                let t_blk = blocks[target as usize]?;
                let f_blk = blocks.get(pc + 1).copied().flatten()?;
                fb.ins().brif(is_truthy, t_blk, &[], f_blk, &[]);
                cur_terminated = true;
            }
            JitOp::JumpIfNotCmpLocal {
                cmp,
                lhs,
                rhs,
                target,
            } => {
                let a = fb.use_var(vars[usize::from(lhs)]);
                let b = fb.use_var(vars[usize::from(rhs)]);
                let cc = match cmp {
                    JitCmp::NumEq => IntCC::NotEqual,
                    JitCmp::Lt => IntCC::SignedGreaterThanOrEqual,
                    JitCmp::Le => IntCC::SignedGreaterThan,
                    JitCmp::Gt => IntCC::SignedLessThanOrEqual,
                    JitCmp::Ge => IntCC::SignedLessThan,
                };
                let cond = fb.ins().icmp(cc, a, b);
                let t_blk = blocks[target as usize]?;
                let f_blk = blocks.get(pc + 1).copied().flatten()?;
                fb.ins().brif(cond, t_blk, &[], f_blk, &[]);
                cur_terminated = true;
            }
            JitOp::JumpIfNotCmpLocalConst {
                cmp,
                lhs,
                imm,
                target,
            } => {
                let a = fb.use_var(vars[usize::from(lhs)]);
                let b = fb.ins().iconst(types::I64, imm.0 as i64);
                let cc = match cmp {
                    JitCmp::NumEq => IntCC::NotEqual,
                    JitCmp::Lt => IntCC::SignedGreaterThanOrEqual,
                    JitCmp::Le => IntCC::SignedGreaterThan,
                    JitCmp::Gt => IntCC::SignedLessThanOrEqual,
                    JitCmp::Ge => IntCC::SignedLessThan,
                };
                let cond = fb.ins().icmp(cc, a, b);
                let t_blk = blocks[target as usize]?;
                let f_blk = blocks.get(pc + 1).copied().flatten()?;
                fb.ins().brif(cond, t_blk, &[], f_blk, &[]);
                cur_terminated = true;
            }
            JitOp::Return => {
                let rv = fb.use_var(vars[d - 1]);
                fb.ins().return_(&[rv]);
                cur_terminated = true;
            }
            _ => return None,
        }
    }

    fb.seal_all_blocks();
    fb.finalize();

    module.define_function(func_id, &mut ctx).ok()?;
    module.clear_context(&mut ctx);
    module.finalize_definitions().ok()?;
    let code_ptr = module.get_finalized_function(func_id);
    Some(Tier3Code {
        _module: module,
        code_ptr,
        arity: program.arity,
    })
}

const fn is_supported_tier3_op(op: JitOp) -> bool {
    matches!(
        op,
        JitOp::Const(_)
            | JitOp::Nil
            | JitOp::True
            | JitOp::Dup
            | JitOp::Pop
            | JitOp::GetLocal(_)
            | JitOp::SetLocal(_)
            | JitOp::PopSetLocal(_)
            | JitOp::Add2
            | JitOp::Sub2
            | JitOp::Mul2
            | JitOp::AddLocalConst { .. }
            | JitOp::SubLocalConst { .. }
            | JitOp::AddLocalLocal { .. }
            | JitOp::SubLocalLocal { .. }
            | JitOp::AddConstAssignLocal { .. }
            | JitOp::SubConstAssignLocal { .. }
            | JitOp::AddAssignLocal { .. }
            | JitOp::Cmp2(_)
            | JitOp::Eq2
            | JitOp::Not
            | JitOp::Jump(_)
            | JitOp::JumpIfNil(_)
            | JitOp::JumpIfTruthy(_)
            | JitOp::JumpIfNotCmpLocal { .. }
            | JitOp::JumpIfNotCmpLocalConst { .. }
            | JitOp::Return
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::compile_jit;

    #[test]
    fn tier3_cranelift_matches_tier2_sum_loop() {
        // (defun sum-to (n) (let ((i 0) (acc 0)) (loop while (<= i n) do (incf acc i) (incf i)) acc))
        let prog = JitProgram {
            arity: 1,
            ops: vec![
                JitOp::Const(Value::from_fixnum(0)), // slot 1: i = 0
                JitOp::Const(Value::from_fixnum(0)), // slot 2: acc = 0
                // pc 2: header
                JitOp::JumpIfNotCmpLocal {
                    cmp: JitCmp::Le,
                    lhs: 1,
                    rhs: 0,
                    target: 6,
                },
                JitOp::AddAssignLocal { dst: 2, rhs: 1 },
                JitOp::AddConstAssignLocal {
                    dst: 1,
                    imm: Value::from_fixnum(1),
                },
                JitOp::Jump(2),
                // pc 6: exit
                JitOp::GetLocal(2),
                JitOp::Return,
            ],
        };
        let t2 = compile_jit(&prog).expect("tier-2 arm64");
        let t3 = compile_tier3_cranelift(&prog).expect("tier-3 cranelift");
        for &n in &[0_i64, 1, 10, 100, 1000] {
            let arg = Value::from_fixnum(n);
            let r2 = t2.call(&[arg]).unwrap();
            let r3 = t3.call(&[arg]).unwrap();
            assert_eq!(r2, r3, "mismatch for n={n}");
            assert_eq!(r3.as_fixnum(), Some(n * (n + 1) / 2));
        }
    }
}
