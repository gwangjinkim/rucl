//! Opt-in Tier-3 SSA optimizing compiler backed by Cranelift (`--features tier3-cranelift`).
//!
//! Shares Tier-2's exact C-ABI entry signature:
//!   `extern "C" fn(args_ptr: *const u64, ctx: *mut JitRuntimeCtx) -> u64`
//! returning `Value::UNBOUND` on deopt, so Tier-3 functions can be invoked transparently from the
//! VM with the same `JitRuntimeCtx` and `JitHost` trampoline while keeping default builds 100%
//! Cranelift-free (preserving 19x–49x faster cold ASDF compile+load).

use crate::native::{
    JitCmp, JitHost, JitHostCallResult, JitOp, JitProgram, JitRuntimeCtx, JitVecDesc, host_op,
    jit_host_trampoline, verify_layout,
};
use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{AbiParam, InstBuilder, MemFlags, StackSlotData, StackSlotKind, types};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{Linkage, Module};
use rucl_core::Value;
use std::ffi::c_void;

const OFF_HOST_FN: i32 = std::mem::offset_of!(JitRuntimeCtx, host_fn) as i32;
const OFF_VEC_DESCS_LEN: i32 = std::mem::offset_of!(JitRuntimeCtx, vec_descs_len) as i32;
const OFF_VEC_DESCS_PTR: i32 = std::mem::offset_of!(JitRuntimeCtx, vec_descs_ptr) as i32;
const OFF_SYMBOLS_LEN: i32 = std::mem::offset_of!(JitRuntimeCtx, symbols_len) as i32;
const OFF_SYMBOLS_PTR: i32 = std::mem::offset_of!(JitRuntimeCtx, symbols_ptr) as i32;
const OFF_CUR_UPVALS_PTR: i32 = std::mem::offset_of!(JitRuntimeCtx, cur_upvals_ptr) as i32;

const _: () = {
    assert!(std::mem::size_of::<JitVecDesc>() == 16);
    assert!(std::mem::offset_of!(JitVecDesc, ptr) == 0);
    assert!(std::mem::offset_of!(JitVecDesc, len) == 8);
    assert!(std::mem::offset_of!(JitVecDesc, kind) == 12);
};

/// Compiled Tier-3 Cranelift machine code sharing Tier-2's `JitCode::entry` C-ABI.
pub struct Tier3Code {
    _module: JITModule,
    entry: unsafe extern "C" fn(*const u64, *mut JitRuntimeCtx) -> u64,
    min_arity: u16,
    max_arity: u16,
}

// SAFETY: Compiled Cranelift code is immutable once finalized and stateless across invocations.
unsafe impl Send for Tier3Code {}
unsafe impl Sync for Tier3Code {}

impl Tier3Code {
    /// Execute with an empty `JitRuntimeCtx` (for pure self-contained tests).
    #[must_use]
    pub fn call(&self, args: &[Value]) -> Option<Value> {
        let mut ctx = JitRuntimeCtx::new_empty(None);
        self.call_raw(args, &mut ctx)
    }

    /// Execute with a live `JitRuntimeCtx` and `JitHost` matching `JitCode::call_with_ctx`.
    pub fn call_with_ctx(
        &self,
        args: &[Value],
        ctx: &mut JitRuntimeCtx,
        mut host: &mut dyn JitHost,
    ) -> JitHostCallResult {
        if args.len() < usize::from(self.min_arity) || args.len() > usize::from(self.max_arity) {
            return JitHostCallResult::Deopt;
        }
        let host_fat_ptr: *mut &mut dyn JitHost = &raw mut host;
        ctx.host_ptr = host_fat_ptr.cast::<c_void>();
        ctx.host_fn = jit_host_trampoline as *const () as usize;
        ctx.host_status = 0;
        let res = self.call_raw(args, ctx);
        ctx.host_ptr = std::ptr::null_mut();
        if ctx.host_status != 0 {
            JitHostCallResult::HostError
        } else if let Some(val) = res {
            JitHostCallResult::Value(val)
        } else {
            JitHostCallResult::Deopt
        }
    }

    #[inline(always)]
    fn call_raw(&self, args: &[Value], ctx: &mut JitRuntimeCtx) -> Option<Value> {
        if args.len() < usize::from(self.min_arity) || args.len() > usize::from(self.max_arity) {
            return None;
        }
        let mut padded = [Value::UNBOUND; 8];
        let args_ptr = if args.len() == usize::from(self.max_arity) {
            args.as_ptr()
        } else {
            padded[..args.len()].copy_from_slice(args);
            padded.as_ptr()
        };
        let raw = unsafe { (self.entry)(args_ptr.cast::<u64>(), ctx) };
        let val = Value(raw);
        if val == Value::UNBOUND {
            None
        } else {
            Some(val)
        }
    }
}

/// Compile a `JitProgram` via Cranelift SSA (`opt_level = "speed"`).
///
/// Supports fixnum/char/logic/control-flow ops plus `GetFlatUpval`, `GetGlobal`, `SetGlobal`,
/// `Schar`, `Aref`, `CallIndirect`, and `HostCall`. Returns `None` on any unsupported opcode so
/// callers fall back cleanly to Tier-2 ARM64.
#[must_use]
pub fn compile_tier3_cranelift(program: &JitProgram) -> Option<Tier3Code> {
    compile_tier3_cranelift_with_min_arity(program, program.arity)
}

/// Compile a `JitProgram` with an explicit `min_arity` via Cranelift SSA.
#[must_use]
pub fn compile_tier3_cranelift_with_min_arity(
    program: &JitProgram,
    min_arity: u16,
) -> Option<Tier3Code> {
    if program.arity > 64 || min_arity > program.arity || program.ops.is_empty() {
        return None;
    }
    let layout = verify_layout(program)?;
    let mut max_host_argc: usize = 2;
    for (pc, &op) in program.ops.iter().enumerate() {
        if layout.depths[pc].is_none() {
            continue;
        }
        if !is_supported_tier3_op(op) {
            return None;
        }
        match op {
            JitOp::HostCall { argc, .. } => {
                max_host_argc = max_host_argc.max(usize::from(argc));
            }
            JitOp::CallIndirect(argc) => {
                max_host_argc = max_host_argc.max(usize::from(argc) + 1);
            }
            _ => {}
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

    // Signature: extern "C" fn(args_ptr: *const u64, ctx: *mut JitRuntimeCtx) -> u64
    ctx.func.signature.params.push(AbiParam::new(types::I64));
    ctx.func.signature.params.push(AbiParam::new(types::I64));
    ctx.func.signature.returns.push(AbiParam::new(types::I64));

    // Signature for `jit_host_trampoline(ctx, op_kind, op_arg, args_ptr, argc, out_val) -> u32`.
    let mut host_sig = module.make_signature();
    host_sig.params.push(AbiParam::new(types::I64)); // ctx
    host_sig.params.push(AbiParam::new(types::I32)); // op_kind
    host_sig.params.push(AbiParam::new(types::I64)); // op_arg
    host_sig.params.push(AbiParam::new(types::I64)); // args_ptr
    host_sig.params.push(AbiParam::new(types::I32)); // argc
    host_sig.params.push(AbiParam::new(types::I64)); // out_val
    host_sig.returns.push(AbiParam::new(types::I32));

    let func_id = module
        .declare_function("rucl_tier3_entry", Linkage::Export, &ctx.func.signature)
        .ok()?;

    let mut fbx = FunctionBuilderContext::new();
    let mut fb = FunctionBuilder::new(&mut ctx.func, &mut fbx);
    let host_sig_ref = fb.import_signature(host_sig);

    let args_slot = fb.create_sized_stack_slot(StackSlotData::new(
        StackSlotKind::ExplicitSlot,
        (max_host_argc * 8) as u32,
        3,
    ));
    let out_slot = fb.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 8, 3));

    let num_slots = usize::from(layout.max_slots);
    let mut vars = Vec::with_capacity(num_slots);
    for s in 0..num_slots {
        let v = Variable::from_u32(s as u32);
        fb.declare_var(v, types::I64);
        vars.push(v);
    }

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

    let deopt_block = fb.create_block();
    let entry = blocks[0]?;
    fb.append_block_params_for_function_params(entry);
    fb.switch_to_block(entry);

    let args_ptr = fb.block_params(entry)[0];
    let rt_ctx = fb.block_params(entry)[1];
    let nil_val = fb.ins().iconst(types::I64, Value::NIL.0 as i64);
    let true_val = fb.ins().iconst(types::I64, Value::T.0 as i64);
    let unbound_val = fb.ins().iconst(types::I64, Value::UNBOUND.0 as i64);

    for (i, &var) in vars.iter().enumerate() {
        let init = if i < usize::from(program.arity) {
            fb.ins()
                .load(types::I64, MemFlags::trusted(), args_ptr, (i * 8) as i32)
        } else {
            nil_val
        };
        fb.def_var(var, init);
    }

    let emit_host_call = |fb: &mut FunctionBuilder<'_>,
                          vars: &[Variable],
                          op_kind: u32,
                          op_arg: u64,
                          arg_base: usize,
                          argc: usize,
                          deopt_blk: cranelift_codegen::ir::Block,
                          cont_blk: cranelift_codegen::ir::Block|
     -> cranelift_codegen::ir::Value {
        for a in 0..argc {
            let av = fb.use_var(vars[arg_base + a]);
            fb.ins().stack_store(av, args_slot, (a * 8) as i32);
        }
        let host_fn = fb
            .ins()
            .load(types::I64, MemFlags::trusted(), rt_ctx, OFF_HOST_FN);
        let zero64 = fb.ins().iconst(types::I64, 0);
        let has_host = fb.ins().icmp(IntCC::NotEqual, host_fn, zero64);
        let call_blk = fb.create_block();
        fb.ins().brif(has_host, call_blk, &[], deopt_blk, &[]);
        fb.switch_to_block(call_blk);
        let k = fb.ins().iconst(types::I32, op_kind as i64);
        let oa = fb.ins().iconst(types::I64, op_arg as i64);
        let ap = fb.ins().stack_addr(types::I64, args_slot, 0);
        let ac = fb.ins().iconst(types::I32, argc as i64);
        let op_ptr = fb.ins().stack_addr(types::I64, out_slot, 0);
        let rc = fb
            .ins()
            .call_indirect(host_sig_ref, host_fn, &[rt_ctx, k, oa, ap, ac, op_ptr]);
        let status = fb.inst_results(rc)[0];
        let zero32 = fb.ins().iconst(types::I32, 0);
        let ok = fb.ins().icmp(IntCC::Equal, status, zero32);
        fb.ins().brif(ok, cont_blk, &[], deopt_blk, &[]);
        fb.switch_to_block(cont_blk);
        fb.ins().stack_load(types::I64, out_slot, 0)
    };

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
            JitOp::Pop | JitOp::ClearMV => {}
            JitOp::TrimLocals(keep) => {
                let top = fb.use_var(vars[d - 1]);
                fb.def_var(vars[usize::from(keep)], top);
            }
            JitOp::GetLocal(s) => {
                let v = fb.use_var(vars[usize::from(s)]);
                fb.def_var(vars[d], v);
            }
            JitOp::SetLocal(s) | JitOp::PopSetLocal(s) => {
                let v = fb.use_var(vars[d - 1]);
                fb.def_var(vars[usize::from(s)], v);
            }
            JitOp::GetFlatUpval(up_idx) => {
                let up_ptr =
                    fb.ins()
                        .load(types::I64, MemFlags::trusted(), rt_ctx, OFF_CUR_UPVALS_PTR);
                let val = fb.ins().load(
                    types::I64,
                    MemFlags::trusted(),
                    up_ptr,
                    i32::from(up_idx) * 8,
                );
                fb.def_var(vars[d], val);
            }
            JitOp::GetGlobal(sym_raw) => {
                let sym_len =
                    fb.ins()
                        .load(types::I32, MemFlags::trusted(), rt_ctx, OFF_SYMBOLS_LEN);
                let sym_id = fb.ins().iconst(types::I32, i64::from(sym_raw));
                let in_bounds = fb.ins().icmp(IntCC::UnsignedLessThan, sym_id, sym_len);
                let load_blk = fb.create_block();
                let cont_blk = fb.create_block();
                fb.ins().brif(in_bounds, load_blk, &[], deopt_block, &[]);
                fb.switch_to_block(load_blk);
                let syms_ptr =
                    fb.ins()
                        .load(types::I64, MemFlags::trusted(), rt_ctx, OFF_SYMBOLS_PTR);
                let val = fb.ins().load(
                    types::I64,
                    MemFlags::trusted(),
                    syms_ptr,
                    (u64::from(sym_raw) * 64) as i32,
                );
                let is_bound = fb.ins().icmp(IntCC::NotEqual, val, unbound_val);
                fb.ins().brif(is_bound, cont_blk, &[], deopt_block, &[]);
                fb.switch_to_block(cont_blk);
                fb.def_var(vars[d], val);
            }
            JitOp::SetGlobal(sym_raw) => {
                let val = fb.use_var(vars[d - 1]);
                let syms_ptr =
                    fb.ins()
                        .load(types::I64, MemFlags::trusted(), rt_ctx, OFF_SYMBOLS_PTR);
                fb.ins().store(
                    MemFlags::trusted(),
                    val,
                    syms_ptr,
                    (u64::from(sym_raw) * 64) as i32,
                );
            }
            JitOp::Schar | JitOp::Aref => {
                let is_aref = op == JitOp::Aref;
                let kind_op = if is_aref {
                    host_op::AREF
                } else {
                    host_op::FALLBACK_SCHAR
                };
                let seq = fb.use_var(vars[d - 2]);
                let idx = fb.use_var(vars[d - 1]);

                let fb_blk = fb.create_block();
                let desc_blk = fb.create_block();
                let bounds_blk = fb.create_block();
                let load_blk = fb.create_block();
                let cont_blk = fb.create_block();
                fb.append_block_param(cont_blk, types::I64);

                // Check heap vector tag (`(seq & 0xF) == 4`) and fixnum index (`(idx & 7) == 0`).
                let tag = fb.ins().band_imm(seq, 0xF);
                let is_vec = fb.ins().icmp_imm(IntCC::Equal, tag, 4);
                let itag = fb.ins().band_imm(idx, 7);
                let is_fix = fb.ins().icmp_imm(IntCC::Equal, itag, 0);
                let ok_tags = fb.ins().band(is_vec, is_fix);
                fb.ins().brif(ok_tags, desc_blk, &[], fb_blk, &[]);

                // Check `v_idx < vec_descs_len` and load `JitVecDesc`.
                fb.switch_to_block(desc_blk);
                let v_idx64 = fb.ins().ushr_imm(seq, 32);
                let v_idx = fb.ins().ireduce(types::I32, v_idx64);
                let descs_len =
                    fb.ins()
                        .load(types::I32, MemFlags::trusted(), rt_ctx, OFF_VEC_DESCS_LEN);
                let v_ok = fb
                    .ins()
                    .icmp(IntCC::UnsignedLessThan, v_idx, descs_len);
                fb.ins().brif(v_ok, bounds_blk, &[], fb_blk, &[]);

                fb.switch_to_block(bounds_blk);
                let descs_ptr =
                    fb.ins()
                        .load(types::I64, MemFlags::trusted(), rt_ctx, OFF_VEC_DESCS_PTR);
                let desc_off = fb.ins().ishl_imm(v_idx64, 4);
                let desc_ptr = fb.ins().iadd(descs_ptr, desc_off);
                let data_ptr = fb.ins().load(types::I64, MemFlags::trusted(), desc_ptr, 0);
                let len32 = fb.ins().load(types::I32, MemFlags::trusted(), desc_ptr, 8);
                let vkind = fb.ins().load(types::I32, MemFlags::trusted(), desc_ptr, 12);
                let u_idx64 = fb.ins().sshr_imm(idx, 3);
                let len64 = fb.ins().uextend(types::I64, len32);
                let in_b = fb.ins().icmp(IntCC::UnsignedLessThan, u_idx64, len64);
                fb.ins().brif(in_b, load_blk, &[], fb_blk, &[]);

                fb.switch_to_block(load_blk);
                if is_aref {
                    let is_gen = fb.ins().icmp_imm(IntCC::Equal, vkind, 1);
                    let gen_blk = fb.create_block();
                    let str_chk_blk = fb.create_block();
                    fb.ins().brif(is_gen, gen_blk, &[], str_chk_blk, &[]);

                    fb.switch_to_block(gen_blk);
                    let eoff = fb.ins().ishl_imm(u_idx64, 3);
                    let eptr = fb.ins().iadd(data_ptr, eoff);
                    let elem = fb.ins().load(types::I64, MemFlags::trusted(), eptr, 0);
                    fb.ins().jump(cont_blk, &[elem]);

                    fb.switch_to_block(str_chk_blk);
                    let is_s2 = fb.ins().icmp_imm(IntCC::Equal, vkind, 2);
                    let is_s6 = fb.ins().icmp_imm(IntCC::Equal, vkind, 6);
                    let is_str = fb.ins().bor(is_s2, is_s6);
                    let str_blk = fb.create_block();
                    fb.ins().brif(is_str, str_blk, &[], fb_blk, &[]);

                    fb.switch_to_block(str_blk);
                    let bptr = fb.ins().iadd(data_ptr, u_idx64);
                    let byte = fb.ins().uload8(types::I64, MemFlags::trusted(), bptr, 0);
                    let sh = fb.ins().ishl_imm(byte, 8);
                    let ch = fb.ins().iadd_imm(sh, 0x03);
                    fb.ins().jump(cont_blk, &[ch]);
                } else {
                    let is_s2 = fb.ins().icmp_imm(IntCC::Equal, vkind, 2);
                    let is_s6 = fb.ins().icmp_imm(IntCC::Equal, vkind, 6);
                    let is_str = fb.ins().bor(is_s2, is_s6);
                    let str_blk = fb.create_block();
                    fb.ins().brif(is_str, str_blk, &[], fb_blk, &[]);

                    fb.switch_to_block(str_blk);
                    let bptr = fb.ins().iadd(data_ptr, u_idx64);
                    let byte = fb.ins().uload8(types::I64, MemFlags::trusted(), bptr, 0);
                    let sh = fb.ins().ishl_imm(byte, 8);
                    let ch = fb.ins().iadd_imm(sh, 0x03);
                    fb.ins().jump(cont_blk, &[ch]);
                }

                // Cold host fallback for ShortStr / non-ASCII / displaced / out-of-bounds.
                fb.switch_to_block(fb_blk);
                let fb_done = fb.create_block();
                let fb_res = emit_host_call(
                    &mut fb,
                    &vars,
                    kind_op,
                    0,
                    d - 2,
                    2,
                    deopt_block,
                    fb_done,
                );
                fb.ins().jump(cont_blk, &[fb_res]);

                fb.switch_to_block(cont_blk);
                let res = fb.block_params(cont_blk)[0];
                fb.def_var(vars[d - 2], res);
            }
            JitOp::CallIndirect(argc) => {
                let au = usize::from(argc);
                let fn_slot = d - 1 - au;
                let cont_blk = fb.create_block();
                let res = emit_host_call(
                    &mut fb,
                    &vars,
                    host_op::CALL_INDIRECT,
                    0,
                    fn_slot,
                    au + 1,
                    deopt_block,
                    cont_blk,
                );
                fb.def_var(vars[fn_slot], res);
            }
            JitOp::HostCall {
                kind,
                argc,
                pushes,
                arg,
            } => {
                let au = usize::from(argc);
                let arg_base = d - au;
                let cont_blk = fb.create_block();
                let res = emit_host_call(
                    &mut fb,
                    &vars,
                    u32::from(kind),
                    arg,
                    arg_base,
                    au,
                    deopt_block,
                    cont_blk,
                );
                if pushes != 0 {
                    fb.def_var(vars[arg_base], res);
                }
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
            JitOp::Logand2 => {
                let a = fb.use_var(vars[d - 2]);
                let b = fb.use_var(vars[d - 1]);
                let r = fb.ins().band(a, b);
                fb.def_var(vars[d - 2], r);
            }
            JitOp::Logior2 => {
                let a = fb.use_var(vars[d - 2]);
                let b = fb.use_var(vars[d - 1]);
                let r = fb.ins().bor(a, b);
                fb.def_var(vars[d - 2], r);
            }
            JitOp::Logxor2 => {
                let a = fb.use_var(vars[d - 2]);
                let b = fb.use_var(vars[d - 1]);
                let r = fb.ins().bxor(a, b);
                fb.def_var(vars[d - 2], r);
            }
            JitOp::CharCode => {
                let a = fb.use_var(vars[d - 1]);
                let code = fb.ins().ushr_imm(a, 8);
                let r = fb.ins().ishl_imm(code, 3);
                fb.def_var(vars[d - 1], r);
            }
            JitOp::CodeChar => {
                let a = fb.use_var(vars[d - 1]);
                let code = fb.ins().ushr_imm(a, 3);
                let shifted = fb.ins().ishl_imm(code, 8);
                let r = fb.ins().iadd_imm(shifted, 0x03);
                fb.def_var(vars[d - 1], r);
            }
            JitOp::CharEq2 => {
                let a = fb.use_var(vars[d - 2]);
                let b = fb.use_var(vars[d - 1]);
                let cmp = fb.ins().icmp(IntCC::Equal, a, b);
                let r = fb.ins().select(cmp, true_val, nil_val);
                fb.def_var(vars[d - 2], r);
            }
            JitOp::Zerop => {
                let a = fb.use_var(vars[d - 1]);
                let zero = fb.ins().iconst(types::I64, 0);
                let cmp = fb.ins().icmp(IntCC::Equal, a, zero);
                let r = fb.ins().select(cmp, true_val, nil_val);
                fb.def_var(vars[d - 1], r);
            }
            JitOp::Minusp => {
                let a = fb.use_var(vars[d - 1]);
                let zero = fb.ins().iconst(types::I64, 0);
                let cmp = fb.ins().icmp(IntCC::SignedLessThan, a, zero);
                let r = fb.ins().select(cmp, true_val, nil_val);
                fb.def_var(vars[d - 1], r);
            }
            JitOp::Plusp => {
                let a = fb.use_var(vars[d - 1]);
                let zero = fb.ins().iconst(types::I64, 0);
                let cmp = fb.ins().icmp(IntCC::SignedGreaterThan, a, zero);
                let r = fb.ins().select(cmp, true_val, nil_val);
                fb.def_var(vars[d - 1], r);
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

    fb.switch_to_block(deopt_block);
    fb.ins().return_(&[unbound_val]);

    fb.seal_all_blocks();
    fb.finalize();

    module.define_function(func_id, &mut ctx).ok()?;
    module.clear_context(&mut ctx);
    module.finalize_definitions().ok()?;
    let code_ptr = module.get_finalized_function(func_id);
    let entry: unsafe extern "C" fn(*const u64, *mut JitRuntimeCtx) -> u64 =
        unsafe { std::mem::transmute(code_ptr) };
    Some(Tier3Code {
        _module: module,
        entry,
        min_arity,
        max_arity: program.arity,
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
            | JitOp::ClearMV
            | JitOp::TrimLocals(_)
            | JitOp::GetLocal(_)
            | JitOp::SetLocal(_)
            | JitOp::PopSetLocal(_)
            | JitOp::GetFlatUpval(_)
            | JitOp::GetGlobal(_)
            | JitOp::SetGlobal(_)
            | JitOp::Schar
            | JitOp::Aref
            | JitOp::CallIndirect(_)
            | JitOp::HostCall { .. }
            | JitOp::Add2
            | JitOp::Sub2
            | JitOp::Mul2
            | JitOp::Logand2
            | JitOp::Logior2
            | JitOp::Logxor2
            | JitOp::CharCode
            | JitOp::CodeChar
            | JitOp::CharEq2
            | JitOp::Zerop
            | JitOp::Minusp
            | JitOp::Plusp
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
        let prog = JitProgram {
            arity: 1,
            ops: vec![
                JitOp::Const(Value::from_fixnum(0)), // slot 1: i = 0
                JitOp::Const(Value::from_fixnum(0)), // slot 2: acc = 0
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

    #[test]
    fn tier3_cranelift_flat_upval_and_global_with_ctx() {
        let mut sym_tab = rucl_core::SymbolTable::new();
        let sym_val = sym_tab.intern("TIER3-TEST-SYM");
        let sym_raw = sym_val.as_symbol_raw().unwrap();
        let sym = rucl_core::SymbolId(sym_raw);
        sym_tab.get_mut(sym).value = Value::from_fixnum(30);
        let prog = JitProgram {
            arity: 1,
            ops: vec![
                JitOp::GetFlatUpval(0),
                JitOp::GetGlobal(sym_raw),
                JitOp::Add2,
                JitOp::Add2,
                JitOp::Return,
            ],
        };
        let t3 = compile_tier3_cranelift(&prog).expect("tier-3 cranelift");
        let upvals = [Value::from_fixnum(10), Value::from_fixnum(99)];
        let mut ctx = JitRuntimeCtx::new_empty(None);
        ctx.cur_upvals_ptr = upvals.as_ptr().cast::<u32>();
        ctx.cur_upvals_len = upvals.len() as u32;
        ctx.set_symbols(sym_tab.entries_slice_mut());

        let r = t3.call_raw(&[Value::from_fixnum(2)], &mut ctx).unwrap();
        assert_eq!(r.as_fixnum(), Some(42));
    }

    #[test]
    fn tier3_cranelift_schar_and_call_indirect_via_host() {
        struct MockHost;
        impl JitHost for MockHost {
            fn host_call(
                &mut self,
                _ctx: &mut JitRuntimeCtx,
                op_kind: u32,
                _op_arg: u64,
                args: &[Value],
            ) -> Option<Value> {
                match op_kind {
                    host_op::FALLBACK_SCHAR => {
                        let idx = args[1].as_fixnum()? as usize;
                        Some(Value::from_char((b'a' + idx as u8) as char))
                    }
                    host_op::CALL_INDIRECT => {
                        // Pretend the callee returns `arg0 + 1`.
                        Some(Value::from_fixnum(args[1].as_fixnum()? + 1))
                    }
                    _ => None,
                }
            }
        }
        let prog = JitProgram {
            arity: 2,
            ops: vec![
                JitOp::GetLocal(0),
                JitOp::GetLocal(0),
                JitOp::GetLocal(1),
                JitOp::Schar,
                JitOp::CharCode,
                JitOp::CallIndirect(1), // calls slot 0 (mock) with char-code
                JitOp::Return,
            ],
        };
        let t3 = compile_tier3_cranelift(&prog).expect("tier-3 cranelift");
        let mut ctx = JitRuntimeCtx::new_empty(None);
        let mut host = MockHost;
        match t3.call_with_ctx(
            &[Value::NIL, Value::from_fixnum(2)],
            &mut ctx,
            &mut host,
        ) {
            JitHostCallResult::Value(v) => assert_eq!(v.as_fixnum(), Some(i64::from(b'c') + 1)),
            other => panic!("unexpected result: {other:?}"),
        }
    }

    #[test]
    fn tier3_cranelift_inline_vec_desc_schar_and_aref() {
        let mut bytes = b"hello world".to_vec();
        let mut elems = [Value::from_fixnum(10), Value::from_fixnum(42)];
        let descs = [
            JitVecDesc {
                ptr: bytes.as_mut_ptr(),
                len: bytes.len() as u32,
                kind: JitVecDesc::KIND_ASCII_STR,
            },
            JitVecDesc {
                ptr: elems.as_mut_ptr().cast::<u8>(),
                len: elems.len() as u32,
                kind: JitVecDesc::KIND_GENERAL,
            },
        ];
        let mut ctx = JitRuntimeCtx::new_empty(None);
        ctx.set_vec_descs(&descs);

        let schar_prog = JitProgram {
            arity: 2,
            ops: vec![JitOp::GetLocal(0), JitOp::GetLocal(1), JitOp::Schar, JitOp::Return],
        };
        let t3_schar = compile_tier3_cranelift(&schar_prog).expect("tier-3 schar");
        let s_val = Value((0_u64 << 32) | 4);
        assert_eq!(
            t3_schar.call_raw(&[s_val, Value::from_fixnum(6)], &mut ctx),
            Some(Value::from_char('w'))
        );

        let aref_prog = JitProgram {
            arity: 2,
            ops: vec![JitOp::GetLocal(0), JitOp::GetLocal(1), JitOp::Aref, JitOp::Return],
        };
        let t3_aref = compile_tier3_cranelift(&aref_prog).expect("tier-3 aref");
        let v_val = Value((1_u64 << 32) | 4);
        assert_eq!(
            t3_aref.call_raw(&[v_val, Value::from_fixnum(1)], &mut ctx),
            Some(Value::from_fixnum(42))
        );
    }

    #[test]
    fn tier3_cranelift_bench_vs_tier2_schar_scan() {
        let mut bytes = b"192.168.1.42 - alice [18/Dec/2026:12:00:01 +0000] GET /api/v1/items?id=42&n=7 HTTP/1.1 200 1024".to_vec();
        let descs = [JitVecDesc {
            ptr: bytes.as_mut_ptr(),
            len: bytes.len() as u32,
            kind: JitVecDesc::KIND_ASCII_STR,
        }];
        let mut ctx = JitRuntimeCtx::new_empty(None);
        ctx.set_vec_descs(&descs);
        let s_val = Value((0_u64 << 32) | 4);
        let n_val = Value::from_fixnum(bytes.len() as i64);

        // Sum char-codes over string `s` for indices `[0, n)`.
        let prog = JitProgram {
            arity: 2,
            ops: vec![
                JitOp::Const(Value::from_fixnum(0)), // slot 2: i
                JitOp::Const(Value::from_fixnum(0)), // slot 3: acc
                // pc 2: header
                JitOp::JumpIfNotCmpLocal {
                    cmp: JitCmp::Lt,
                    lhs: 2,
                    rhs: 1,
                    target: 9,
                },
                JitOp::GetLocal(0),
                JitOp::GetLocal(2),
                JitOp::Schar,
                JitOp::CharCode,
                JitOp::AddAssignLocal { dst: 3, rhs: 4 },
                JitOp::AddConstAssignLocal {
                    dst: 2,
                    imm: Value::from_fixnum(1),
                },
                JitOp::Pop,
                JitOp::Jump(2),
                // exit (wait: jump target 9 -> 11)
                JitOp::GetLocal(3),
                JitOp::Return,
            ],
        };
        let mut prog_fixed = prog;
        prog_fixed.ops[2] = JitOp::JumpIfNotCmpLocal {
            cmp: JitCmp::Lt,
            lhs: 2,
            rhs: 1,
            target: 11,
        };
        // Avoid `AddAssignLocal` reading past stack top: use explicit Add2 + PopSetLocal(3).
        prog_fixed.ops = vec![
            JitOp::Const(Value::from_fixnum(0)), // slot 2: i
            JitOp::Const(Value::from_fixnum(0)), // slot 3: acc
            JitOp::JumpIfNotCmpLocal {
                cmp: JitCmp::Lt,
                lhs: 2,
                rhs: 1,
                target: 10,
            },
            JitOp::GetLocal(3),
            JitOp::GetLocal(0),
            JitOp::GetLocal(2),
            JitOp::Schar,
            JitOp::CharCode,
            JitOp::Add2,
            JitOp::PopSetLocal(3),
            JitOp::AddConstAssignLocal {
                dst: 2,
                imm: Value::from_fixnum(1),
            },
            JitOp::Jump(2),
            JitOp::GetLocal(3),
            JitOp::Return,
        ];
        prog_fixed.ops[2] = JitOp::JumpIfNotCmpLocal {
            cmp: JitCmp::Lt,
            lhs: 2,
            rhs: 1,
            target: 12,
        };

        let t2 = compile_jit(&prog_fixed).expect("tier-2 arm64");
        let t3 = compile_tier3_cranelift(&prog_fixed).expect("tier-3 cranelift");

        let iters = 20_000_usize;
        let t0 = std::time::Instant::now();
        let mut sum2 = 0_i64;
        for _ in 0..iters {
            if let JitHostCallResult::Value(v) =
                t2.call_with_ctx(&[s_val, n_val], &mut ctx, &mut NoopHost)
            {
                sum2 += v.as_fixnum().unwrap();
            } else {
                panic!("tier2 failed");
            }
        }
        let d2 = t0.elapsed();

        let t1 = std::time::Instant::now();
        let mut sum3 = 0_i64;
        for _ in 0..iters {
            if let JitHostCallResult::Value(v) =
                t3.call_with_ctx(&[s_val, n_val], &mut ctx, &mut NoopHost)
            {
                sum3 += v.as_fixnum().unwrap();
            } else {
                panic!("tier3 failed");
            }
        }
        let d3 = t1.elapsed();

        assert_eq!(sum2, sum3);
        eprintln!(
            "[TIER3-BENCH] 20K schar-sum scans: tier2_arm64={:.2} ms  tier3_cranelift={:.2} ms  speedup={:.2}x",
            d2.as_secs_f64() * 1000.0,
            d3.as_secs_f64() * 1000.0,
            d2.as_secs_f64() / d3.as_secs_f64()
        );
    }

    struct NoopHost;
    impl JitHost for NoopHost {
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
}
