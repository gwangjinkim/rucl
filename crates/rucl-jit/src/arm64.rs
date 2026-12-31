use crate::native::{
    CharPredKind, FastBuiltinIds, JitCmp, JitCode, JitOp, JitProgram, JitRuntimeCtx,
    VerifiedLayout, host_op,
};
use rucl_core::Value;
use std::ffi::c_void;
use std::sync::Arc;

const _: () = {
    assert!(std::mem::offset_of!(JitRuntimeCtx, vec_descs_len) == 84);
    assert!(std::mem::offset_of!(JitRuntimeCtx, vec_descs_ptr) == 88);
    assert!(std::mem::offset_of!(JitRuntimeCtx, inst_descs_ptr) == 96);
    assert!(std::mem::offset_of!(JitRuntimeCtx, inst_descs_len) == 104);
    assert!(std::mem::offset_of!(JitRuntimeCtx, vec_fps_len) == 108);
    assert!(std::mem::offset_of!(JitRuntimeCtx, vec_fps_ptr) == 112);
    assert!(std::mem::offset_of!(JitRuntimeCtx, symbols_len) == 180);
    assert!(std::mem::offset_of!(JitRuntimeCtx, symbols_ptr) == 184);
    assert!(std::mem::offset_of!(JitRuntimeCtx, cur_upvals_ptr) == 192);
    assert!(std::mem::offset_of!(JitRuntimeCtx, cur_upvals_len) == 200);
    assert!(std::mem::offset_of!(JitRuntimeCtx, native_closures_ptr) == 208);
    assert!(std::mem::offset_of!(JitRuntimeCtx, native_closures_len) == 216);
    assert!(std::mem::offset_of!(JitRuntimeCtx, mv_val1) == 224);
    assert!(std::mem::offset_of!(JitRuntimeCtx, ht_descs_ptr) == 232);
    assert!(std::mem::offset_of!(JitRuntimeCtx, dyn_saves_ptr) == 248);
    assert!(std::mem::offset_of!(JitRuntimeCtx, dyn_saves_len) == 256);
    assert!(std::mem::offset_of!(JitRuntimeCtx, dyn_saves_cap) == 260);
    assert!(std::mem::offset_of!(JitRuntimeCtx, ht_dirty_buf) == 264);
    assert!(std::mem::offset_of!(JitRuntimeCtx, mv_val2) == 296);
    assert!(std::mem::offset_of!(JitRuntimeCtx, mv_val3) == 304);
    assert!(std::mem::offset_of!(JitRuntimeCtx, closure_descs_ptr) == 312);
    assert!(std::mem::offset_of!(JitRuntimeCtx, closure_descs_len) == 320);
    assert!(std::mem::offset_of!(JitRuntimeCtx, vec_pool_buckets_ptr) == 328);
    assert!(std::mem::offset_of!(JitRuntimeCtx, vec_pool_buckets_len) == 336);
    assert!(std::mem::offset_of!(JitRuntimeCtx, sym_values_ptr) == 344);
    assert!(std::mem::size_of::<crate::native::JitVecPoolSlot>() == 16);
    assert!(std::mem::size_of::<crate::native::JitVecPoolBucket>() == 16);
    assert!(std::mem::offset_of!(JitRuntimeCtx, ht_descs_len) == 240);
    assert!(std::mem::size_of::<crate::native::JitHtDesc>() == 32);
    assert!(std::mem::size_of::<crate::native::JitClosureDesc>() == 32);
};

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[repr(u8)]
enum Cond {
    Eq = 0x0,
    Ne = 0x1,
    Hs = 0x2,
    Lo = 0x3,
    Mi = 0x4,
    Vs = 0x6,
    Hi = 0x8,
    Ls = 0x9,
    Ge = 0xA,
    Lt = 0xB,
    Gt = 0xC,
    Le = 0xD,
}

impl Cond {
    const fn invert(self) -> Self {
        match self {
            Self::Ne => Self::Eq,
            Self::Hs => Self::Lo,
            Self::Lo => Self::Hs,
            Self::Hi => Self::Ls,
            Self::Ls => Self::Hi,
            Self::Ge => Self::Lt,
            Self::Lt => Self::Ge,
            Self::Gt => Self::Le,
            Self::Le => Self::Gt,
            // Mi/Vs are not produced as primary predicate truth conditions
            Self::Eq | Self::Mi | Self::Vs => Self::Ne,
        }
    }
}

fn peek_fused_bool_branch(
    program: &JitProgram,
    branch_targets: &[bool],
    pc: usize,
    true_cond: Cond,
) -> Option<(bool, Cond, u32, usize)> {
    let mut i = pc + 1;
    let mut inverted = false;
    while i < program.ops.len() && !branch_targets[i] {
        match program.ops[i] {
            JitOp::TrimLocals(_) => i += 1,
            JitOp::Not => {
                inverted = !inverted;
                i += 1;
            }
            JitOp::JumpIfNil(target) => {
                let want_true = inverted;
                let cond = if want_true {
                    true_cond
                } else {
                    true_cond.invert()
                };
                return Some((want_true, cond, target, i - pc));
            }
            JitOp::JumpIfTruthy(target) => {
                let want_true = !inverted;
                let cond = if want_true {
                    true_cond
                } else {
                    true_cond.invert()
                };
                return Some((want_true, cond, target, i - pc));
            }
            _ => return None,
        }
    }
    None
}

/// Shared fast-path / fused-branch / host-fallback tail for binary equality predicates (`Cond::Eq`).
#[allow(clippy::too_many_arguments)]
fn emit_bin_eq_with_fallback(
    asm: &mut Arm64Assembler,
    program: &JitProgram,
    branch_targets: &[bool],
    pc: usize,
    d: u16,
    fallback_kind: u32,
    emit_eq_flags: impl FnOnce(&mut Arm64Assembler, BranchTarget),
) -> usize {
    if let Some((is_truthy, br_cond, br_target, skip)) =
        peek_fused_bool_branch(program, branch_targets, pc, Cond::Eq)
    {
        let fb_id = asm.push_cold(ColdStub::HostFallback {
            kind: fallback_kind,
            op_arg: 0,
            arg0: Some(FallbackArg::Slot(d - 2)),
            arg1: Some(FallbackArg::Slot(d - 1)),
            arg_base_range: None,
            dst_slot: None,
            branch_after: Some(if is_truthy {
                FallbackBranch::JumpIfTrue(br_target)
            } else {
                FallbackBranch::JumpIfFalse(br_target)
            }),
            return_pc: (pc + 1 + skip) as u32,
        });
        emit_eq_flags(asm, BranchTarget::Cold(fb_id));
        asm.clear_mv_if_needed();
        asm.emit_branch(BranchKind::Cond(br_cond), BranchTarget::Op(br_target));
        skip
    } else {
        let fallback_target = asm.push_fallback(
            fallback_kind,
            FallbackArg::Slot(d - 2),
            Some(FallbackArg::Slot(d - 1)),
            d - 2,
            (pc + 1) as u32,
        );
        emit_eq_flags(asm, fallback_target);
        asm.emit_select_bool(d - 2, Cond::Eq);
        asm.clear_mv_if_needed();
        0
    }
}

impl JitCmp {
    const fn to_cond(self) -> Cond {
        match self {
            Self::Le => Cond::Le,
            Self::Lt => Cond::Lt,
            Self::Ge => Cond::Ge,
            Self::Gt => Cond::Gt,
            Self::NumEq => Cond::Eq,
        }
    }

    const fn to_inverted_cond(self) -> Cond {
        match self {
            Self::Le => Cond::Gt,
            Self::Lt => Cond::Ge,
            Self::Ge => Cond::Lt,
            Self::Gt => Cond::Le,
            Self::NumEq => Cond::Ne,
        }
    }

    const fn to_float_cond(self) -> Cond {
        match self {
            Self::Le => Cond::Ls,
            Self::Lt => Cond::Mi,
            Self::Ge => Cond::Ge,
            Self::Gt => Cond::Gt,
            Self::NumEq => Cond::Eq,
        }
    }
}

#[derive(Copy, Clone, Debug)]
enum BranchTarget {
    Op(u32),
    Cold(usize),
    Word(usize),
    InternalLoop,
    InternalEntry,
    Deopt,
    Epilogue,
}

#[derive(Copy, Clone, Debug)]
enum FloatArithOp {
    Add,
    Sub,
    Mul,
    Div,
}

#[derive(Copy, Clone, Debug)]
enum FloatRhs {
    Slot(u16),
    ConstVal(Value),
}

#[derive(Copy, Clone, Debug)]
enum FloatBinKind {
    Arith(FloatArithOp),
    Cmp(JitCmp),
    BranchNotCmp { cmp: JitCmp, fail_target: u32 },
    BranchCmpDirect { cmp: JitCmp, true_target: u32 },
}

#[derive(Copy, Clone, Debug)]
enum FallbackArg {
    Slot(u16),
    Const(Value),
}

#[derive(Copy, Clone, Debug)]
enum FallbackBranch {
    JumpIfFalse(u32),
    JumpIfTrue(u32),
}

#[derive(Copy, Clone, Debug)]
enum ColdStub {
    ConsNil {
        val_slot: u16,
        cur_reg: u8,
        fallback_target: BranchTarget,
        return_pc: u32,
    },
    ConsNilOrOld {
        val_slot: u16,
        field_byte_off: u16,
        known_non_nil: bool,
        fallback_target: BranchTarget,
        return_pc: u32,
    },
    FloatBin {
        kind: FloatBinKind,
        dst_slot: u16,
        lhs_slot: u16,
        rhs: FloatRhs,
        fallback_target: BranchTarget,
        return_pc: u32,
    },
    HostFallback {
        kind: u32,
        op_arg: u64,
        arg0: Option<FallbackArg>,
        arg1: Option<FallbackArg>,
        arg_base_range: Option<(u16, u8)>,
        dst_slot: Option<u16>,
        branch_after: Option<FallbackBranch>,
        return_pc: u32,
    },
    ScharEqConst {
        seq_slot: u16,
        idx_slot: u16,
        ch_byte: u8,
        dst_slot: u16,
        branch_after: Option<(Cond, u32)>,
        return_pc: u32,
    },
    ScharEqUpval {
        seq_slot: u16,
        idx_slot: u16,
        up_idx: u16,
        dst_slot: u16,
        branch_after: Option<(Cond, u32)>,
        return_pc: u32,
    },
    ScharPred {
        seq_slot: u16,
        idx_slot: u16,
        pred: CharPredKind,
        dst_slot: u16,
        branch_after: Option<FallbackBranch>,
        return_pc: u32,
    },
    FusedArefMulAdd {
        acc: u16,
        vec_a: u16,
        vec_b: u16,
        idx: u16,
        return_pc: u32,
    },
    BoxF64 {
        d_reg: u8,
        dst_slot: u16,
        resume_word: usize,
    },
}

#[derive(Copy, Clone, Debug)]
enum BranchKind {
    UncondB,
    CallBL,
    Cond(Cond),
    Tbz { rt: u8, bit: u8 },
    Tbnz { rt: u8, bit: u8 },
}

#[derive(Copy, Clone, Debug)]
struct BranchPatch {
    word_idx: usize,
    target: BranchTarget,
    kind: BranchKind,
}

mod enc {
    use super::Cond;

    #[inline]
    pub fn ret() -> u32 {
        0xd65f_03c0
    }

    #[inline]
    pub fn mov_reg(rd: u8, rm: u8) -> u32 {
        0xaa00_03e0 | (u32::from(rm) << 16) | u32::from(rd)
    }

    #[inline]
    pub fn mov_w_reg(wd: u8, wm: u8) -> u32 {
        0x2a00_03e0 | (u32::from(wm) << 16) | u32::from(wd)
    }

    #[inline]
    pub fn movz(rd: u8, imm16: u16, hw: u8) -> u32 {
        0xd280_0000 | (u32::from(hw & 3) << 21) | (u32::from(imm16) << 5) | u32::from(rd)
    }

    #[inline]
    pub fn movn(rd: u8, imm16: u16, hw: u8) -> u32 {
        0x9280_0000 | (u32::from(hw & 3) << 21) | (u32::from(imm16) << 5) | u32::from(rd)
    }

    #[inline]
    pub fn movk(rd: u8, imm16: u16, hw: u8) -> u32 {
        0xf280_0000 | (u32::from(hw & 3) << 21) | (u32::from(imm16) << 5) | u32::from(rd)
    }

    #[inline]
    pub fn orr_reg(rd: u8, rn: u8, rm: u8) -> u32 {
        0xaa00_0000 | (u32::from(rm) << 16) | (u32::from(rn) << 5) | u32::from(rd)
    }

    #[inline]
    pub fn and_reg(rd: u8, rn: u8, rm: u8) -> u32 {
        0x8a00_0000 | (u32::from(rm) << 16) | (u32::from(rn) << 5) | u32::from(rd)
    }

    #[inline]
    pub fn eor_reg(rd: u8, rn: u8, rm: u8) -> u32 {
        0xca00_0000 | (u32::from(rm) << 16) | (u32::from(rn) << 5) | u32::from(rd)
    }

    #[inline]
    pub fn bic_reg(rd: u8, rn: u8, rm: u8) -> u32 {
        0x8a20_0000 | (u32::from(rm) << 16) | (u32::from(rn) << 5) | u32::from(rd)
    }

    #[inline]
    pub fn rbit(rd: u8, rn: u8) -> u32 {
        0xdac0_0000 | (u32::from(rn) << 5) | u32::from(rd)
    }

    #[inline]
    pub fn clz(rd: u8, rn: u8) -> u32 {
        0xdac0_1000 | (u32::from(rn) << 5) | u32::from(rd)
    }

    #[inline]
    pub fn add_reg(rd: u8, rn: u8, rm: u8) -> u32 {
        0x8b00_0000 | (u32::from(rm) << 16) | (u32::from(rn) << 5) | u32::from(rd)
    }

    #[inline]
    pub fn sub_reg(rd: u8, rn: u8, rm: u8) -> u32 {
        0xcb00_0000 | (u32::from(rm) << 16) | (u32::from(rn) << 5) | u32::from(rd)
    }

    #[inline]
    pub fn neg_reg(rd: u8, rm: u8) -> u32 {
        0xcb00_03e0 | (u32::from(rm) << 16) | u32::from(rd)
    }

    #[inline]
    pub fn and_imm_not7(rd: u8, rn: u8) -> u32 {
        // AND Xd, Xn, #0xfffffffffffffff8 (N=1, immr=61, imms=60)
        0x927d_f000 | (u32::from(rn) << 5) | u32::from(rd)
    }

    #[inline]
    pub fn and_w_imm_not4(wd: u8, wn: u8) -> u32 {
        // AND Wd, Wn, #0xfffffffb (sf=0, N=0, immr=29, imms=30)
        0x121d_7800 | (u32::from(wn) << 5) | u32::from(wd)
    }

    #[inline]
    pub fn and_imm_0xffff(rd: u8, rn: u8) -> u32 {
        0x9240_3c00 | (u32::from(rn) << 5) | u32::from(rd)
    }

    #[inline]
    pub fn lsl_imm(rd: u8, rn: u8, shift: u8) -> u32 {
        // UBFM Xd, Xn, #(64 - shift), #(63 - shift) for 1 <= shift < 64
        0xd340_0000
            | (u32::from((64 - shift) & 63) << 16)
            | (u32::from((63 - shift) & 63) << 10)
            | (u32::from(rn) << 5)
            | u32::from(rd)
    }

    #[inline]
    pub fn lsr_imm(rd: u8, rn: u8, shift: u8) -> u32 {
        0xd340_fc00 | (u32::from(shift & 63) << 16) | (u32::from(rn) << 5) | u32::from(rd)
    }

    #[inline]
    pub fn lslv(rd: u8, rn: u8, rm: u8) -> u32 {
        0x9ac0_2000 | (u32::from(rm) << 16) | (u32::from(rn) << 5) | u32::from(rd)
    }

    #[inline]
    pub fn lsrv(rd: u8, rn: u8, rm: u8) -> u32 {
        0x9ac0_2400 | (u32::from(rm) << 16) | (u32::from(rn) << 5) | u32::from(rd)
    }

    #[inline]
    pub fn asrv(rd: u8, rn: u8, rm: u8) -> u32 {
        0x9ac0_2800 | (u32::from(rm) << 16) | (u32::from(rn) << 5) | u32::from(rd)
    }

    #[inline]
    pub fn sdiv(rd: u8, rn: u8, rm: u8) -> u32 {
        0x9ac0_0c00 | (u32::from(rm) << 16) | (u32::from(rn) << 5) | u32::from(rd)
    }

    #[inline]
    pub fn msub(rd: u8, rn: u8, rm: u8, ra: u8) -> u32 {
        0x9b00_8000
            | (u32::from(rm) << 16)
            | (u32::from(ra) << 10)
            | (u32::from(rn) << 5)
            | u32::from(rd)
    }

    #[inline]
    pub fn tst_imm1(rn: u8) -> u32 {
        // ANDS XZR, Rn, #0x1 (N=1, immr=0, imms=0)
        0xf240_001f | (u32::from(rn) << 5)
    }

    #[inline]
    pub fn tst_imm7(rn: u8) -> u32 {
        // ANDS XZR, Rn, #0x7 (N=1, immr=0, imms=2)
        0xf240_081f | (u32::from(rn) << 5)
    }

    #[inline]
    pub fn tst_imm8(rn: u8) -> u32 {
        // ANDS XZR, Rn, #0x8 (N=1, immr=61, imms=0)
        0xf27d_001f | (u32::from(rn) << 5)
    }

    #[inline]
    pub fn adds_reg(rd: u8, rn: u8, rm: u8) -> u32 {
        0xab00_0000 | (u32::from(rm) << 16) | (u32::from(rn) << 5) | u32::from(rd)
    }

    #[inline]
    pub fn subs_reg(rd: u8, rn: u8, rm: u8) -> u32 {
        0xeb00_0000 | (u32::from(rm) << 16) | (u32::from(rn) << 5) | u32::from(rd)
    }

    #[inline]
    pub fn cmp_reg(rn: u8, rm: u8) -> u32 {
        subs_reg(31, rn, rm)
    }

    #[inline]
    pub fn adds_imm12(rd: u8, rn: u8, imm12: u16) -> u32 {
        0xb100_0000 | (u32::from(imm12 & 0xfff) << 10) | (u32::from(rn) << 5) | u32::from(rd)
    }

    #[inline]
    pub fn subs_imm12(rd: u8, rn: u8, imm12: u16) -> u32 {
        0xf100_0000 | (u32::from(imm12 & 0xfff) << 10) | (u32::from(rn) << 5) | u32::from(rd)
    }

    #[inline]
    pub fn cmp_imm12(rn: u8, imm12: u16) -> u32 {
        subs_imm12(31, rn, imm12)
    }

    #[inline]
    pub fn cmp_w_imm12(rn: u8, imm12: u16) -> u32 {
        0x7100_001f | (u32::from(imm12 & 0xfff) << 10) | (u32::from(rn) << 5)
    }

    #[inline]
    pub fn cmn_w_imm1(rn: u8) -> u32 {
        // ADDS WZR, Wn, #1 (sets Z=1 iff Wn == u32::MAX)
        0x3100_041f | (u32::from(rn) << 5)
    }

    #[inline]
    pub fn tst_reg(rn: u8, rm: u8) -> u32 {
        0xea00_001f | (u32::from(rm) << 16) | (u32::from(rn) << 5)
    }

    #[inline]
    pub fn asr_imm(rd: u8, rn: u8, shift: u8) -> u32 {
        // SBFM Xd, Xn, #shift, #63
        0x9340_fc00 | (u32::from(shift & 63) << 16) | (u32::from(rn) << 5) | u32::from(rd)
    }

    #[inline]
    pub fn sxtw(rd: u8, rn: u8) -> u32 {
        // SBFM Xd, Xn, #0, #31
        0x9340_7c00 | (u32::from(rn) << 5) | u32::from(rd)
    }

    #[inline]
    pub fn mul(rd: u8, rn: u8, rm: u8) -> u32 {
        0x9b00_7c00 | (u32::from(rm) << 16) | (u32::from(rn) << 5) | u32::from(rd)
    }

    #[inline]
    pub fn smulh(rd: u8, rn: u8, rm: u8) -> u32 {
        0x9b40_7c00 | (u32::from(rm) << 16) | (u32::from(rn) << 5) | u32::from(rd)
    }

    #[inline]
    pub fn csel(rd: u8, rn: u8, rm: u8, cond: Cond) -> u32 {
        0x9a80_0000
            | (u32::from(rm) << 16)
            | (u32::from(cond as u8) << 12)
            | (u32::from(rn) << 5)
            | u32::from(rd)
    }

    #[inline]
    pub fn stp_pre_sp(rt1: u8, rt2: u8, byte_off: i32) -> u32 {
        let imm7 = ((byte_off >> 3) & 0x7f) as u32;
        0xa980_03e0 | (imm7 << 15) | (u32::from(rt2) << 10) | u32::from(rt1)
    }

    #[inline]
    pub fn ldp_post_sp(rt1: u8, rt2: u8, byte_off: i32) -> u32 {
        let imm7 = ((byte_off >> 3) & 0x7f) as u32;
        0xa8c0_03e0 | (imm7 << 15) | (u32::from(rt2) << 10) | u32::from(rt1)
    }

    #[inline]
    pub fn stp_sp(rt1: u8, rt2: u8, byte_off: u16) -> u32 {
        let imm7 = u32::from((byte_off >> 3) & 0x7f);
        0xa900_03e0 | (imm7 << 15) | (u32::from(rt2) << 10) | u32::from(rt1)
    }

    #[inline]
    pub fn ldp_sp(rt1: u8, rt2: u8, byte_off: u16) -> u32 {
        let imm7 = u32::from((byte_off >> 3) & 0x7f);
        0xa940_03e0 | (imm7 << 15) | (u32::from(rt2) << 10) | u32::from(rt1)
    }

    #[inline]
    pub fn ldr_uimm(rt: u8, rn: u8, byte_off: u16) -> u32 {
        0xf940_0000 | (u32::from(byte_off >> 3) << 10) | (u32::from(rn) << 5) | u32::from(rt)
    }

    #[inline]
    pub fn str_uimm(rt: u8, rn: u8, byte_off: u16) -> u32 {
        0xf900_0000 | (u32::from(byte_off >> 3) << 10) | (u32::from(rn) << 5) | u32::from(rt)
    }

    #[inline]
    pub fn and_imm_0x7(rd: u8, rn: u8) -> u32 {
        0x9240_0800 | (u32::from(rn) << 5) | u32::from(rd)
    }

    #[inline]
    pub fn and_imm_0xf(rd: u8, rn: u8) -> u32 {
        0x9240_0c00 | (u32::from(rn) << 5) | u32::from(rd)
    }

    #[inline]
    pub fn and_imm_0x1f(rd: u8, rn: u8) -> u32 {
        0x9240_1000 | (u32::from(rn) << 5) | u32::from(rd)
    }

    #[inline]
    pub fn and_imm_0xff(rd: u8, rn: u8) -> u32 {
        0x9240_1c00 | (u32::from(rn) << 5) | u32::from(rd)
    }

    #[inline]
    pub fn and_imm_0xfff(rd: u8, rn: u8) -> u32 {
        0x9240_2c00 | (u32::from(rn) << 5) | u32::from(rd)
    }

    #[inline]
    pub fn and_imm_0x7ff(rd: u8, rn: u8) -> u32 {
        0x9240_2800 | (u32::from(rn) << 5) | u32::from(rd)
    }

    #[inline]
    pub fn dup_2d_elem0(vd: u8, vn: u8) -> u32 {
        0x4e08_0400 | (u32::from(vn & 31) << 5) | u32::from(vd & 31)
    }

    #[inline]
    pub fn ccmp_imm5(rn: u8, imm5: u8, nzcv: u8, cond: Cond) -> u32 {
        0xfa40_0800
            | (u32::from(imm5 & 0x1f) << 16)
            | (u32::from(cond as u8) << 12)
            | (u32::from(rn) << 5)
            | u32::from(nzcv & 0xf)
    }

    #[inline]
    pub fn fmov_s_from_w(sd: u8, wn: u8) -> u32 {
        0x1e27_0000 | (u32::from(wn) << 5) | u32::from(sd)
    }

    #[inline]
    pub fn fmov_w_from_s(wd: u8, sn: u8) -> u32 {
        0x1e26_0000 | (u32::from(sn) << 5) | u32::from(wd)
    }

    #[inline]
    pub fn fadd_s(sd: u8, sn: u8, sm: u8) -> u32 {
        0x1e20_2800 | (u32::from(sm) << 16) | (u32::from(sn) << 5) | u32::from(sd)
    }

    #[inline]
    pub fn fsub_s(sd: u8, sn: u8, sm: u8) -> u32 {
        0x1e20_3800 | (u32::from(sm) << 16) | (u32::from(sn) << 5) | u32::from(sd)
    }

    #[inline]
    pub fn fmul_s(sd: u8, sn: u8, sm: u8) -> u32 {
        0x1e20_0800 | (u32::from(sm) << 16) | (u32::from(sn) << 5) | u32::from(sd)
    }

    #[inline]
    pub fn fdiv_s(sd: u8, sn: u8, sm: u8) -> u32 {
        0x1e20_1800 | (u32::from(sm) << 16) | (u32::from(sn) << 5) | u32::from(sd)
    }

    #[inline]
    pub fn fcmp_s(sn: u8, sm: u8) -> u32 {
        0x1e20_2000 | (u32::from(sm) << 16) | (u32::from(sn) << 5)
    }

    #[inline]
    pub fn fcmp_s_zero(sn: u8) -> u32 {
        0x1e20_2008 | (u32::from(sn) << 5)
    }

    #[inline]
    pub fn scvtf_s_from_x(sd: u8, xn: u8) -> u32 {
        0x9e22_0000 | (u32::from(xn) << 5) | u32::from(sd)
    }

    #[inline]
    pub fn fcvt_d_from_s(dd: u8, sn: u8) -> u32 {
        0x1e22_c000 | (u32::from(sn) << 5) | u32::from(dd)
    }

    #[inline]
    pub fn scvtf_d_from_x(dd: u8, xn: u8) -> u32 {
        0x9e62_0000 | (u32::from(xn) << 5) | u32::from(dd)
    }

    #[inline]
    pub fn fadd_d(dd: u8, dn: u8, dm: u8) -> u32 {
        0x1e60_2800 | (u32::from(dm) << 16) | (u32::from(dn) << 5) | u32::from(dd)
    }

    #[inline]
    pub fn fsub_d(dd: u8, dn: u8, dm: u8) -> u32 {
        0x1e60_3800 | (u32::from(dm) << 16) | (u32::from(dn) << 5) | u32::from(dd)
    }

    #[inline]
    pub fn fmul_d(dd: u8, dn: u8, dm: u8) -> u32 {
        0x1e60_0800 | (u32::from(dm) << 16) | (u32::from(dn) << 5) | u32::from(dd)
    }

    #[inline]
    pub fn fdiv_d(dd: u8, dn: u8, dm: u8) -> u32 {
        0x1e60_1800 | (u32::from(dm) << 16) | (u32::from(dn) << 5) | u32::from(dd)
    }

    #[inline]
    pub fn fmadd_d(dd: u8, dn: u8, dm: u8, da: u8) -> u32 {
        0x1f40_0000
            | (u32::from(dm) << 16)
            | (u32::from(da) << 10)
            | (u32::from(dn) << 5)
            | u32::from(dd)
    }

    #[inline]
    pub fn movi_v_zero(vd: u8) -> u32 {
        0x6f00_e400 | u32::from(vd)
    }

    #[inline]
    pub fn fmov_d(dd: u8, dn: u8) -> u32 {
        0x1e60_4000 | (u32::from(dn & 31) << 5) | u32::from(dd & 31)
    }

    #[inline]
    pub fn fneg_d(dd: u8, dn: u8) -> u32 {
        0x1e61_4000 | (u32::from(dn & 31) << 5) | u32::from(dd & 31)
    }

    #[inline]
    pub fn fcsel_d(dd: u8, dn: u8, dm: u8, cond: Cond) -> u32 {
        0x1e60_0c00
            | (u32::from(dm & 31) << 16)
            | (u32::from(cond as u8) << 12)
            | (u32::from(dn & 31) << 5)
            | u32::from(dd & 31)
    }

    #[inline]
    pub fn fmov_d_from_x(dd: u8, xn: u8) -> u32 {
        0x9e67_0000 | (u32::from(xn & 31) << 5) | u32::from(dd & 31)
    }

    /// Encode an IEEE-754 `f64` into ARM64's 8-bit modified FP immediate (`FMOV Dd, #imm8`).
    /// Represents `(-1)^a * (1 + efgh/16) * 2^(exp - 1023)` for `exp in 1020..=1027` (`-3..=4`).
    #[inline]
    pub fn encode_fp_imm8(v: f64) -> Option<u8> {
        let bits = v.to_bits();
        let sign = ((bits >> 63) & 1) as u8;
        let exp = ((bits >> 52) & 0x7ff) as i32;
        let frac = bits & ((1_u64 << 52) - 1);
        if !(1020..=1027).contains(&exp) || (frac & ((1_u64 << 48) - 1)) != 0 {
            return None;
        }
        let b = u8::from(exp < 1024);
        let cd = (exp & 3) as u8;
        let efgh = (frac >> 48) as u8;
        Some((sign << 7) | (b << 6) | (cd << 4) | efgh)
    }

    #[inline]
    pub fn fmov_d_imm8(dd: u8, imm8: u8) -> u32 {
        0x1e60_1000 | (u32::from(imm8) << 13) | u32::from(dd & 31)
    }

    #[inline]
    pub fn ldr_d_literal(dt: u8, word_diff: i32) -> u32 {
        0x5c00_0000 | (((word_diff as u32) & 0x0007_ffff) << 5) | u32::from(dt & 31)
    }

    #[inline]
    pub fn ldr_x_literal(xt: u8, word_diff: i32) -> u32 {
        0x5800_0000 | (((word_diff as u32) & 0x0007_ffff) << 5) | u32::from(xt & 31)
    }

    #[inline]
    pub fn eor_lsr(rd: u8, rn: u8, rm: u8, shift: u8) -> u32 {
        0xca40_0000
            | (u32::from(rm & 31) << 16)
            | (u32::from(shift & 63) << 10)
            | (u32::from(rn & 31) << 5)
            | u32::from(rd & 31)
    }

    #[inline]
    pub fn ldr_w_reg_lsl2(wt: u8, xn: u8, xm: u8) -> u32 {
        0xb860_7800 | (u32::from(xm & 31) << 16) | (u32::from(xn & 31) << 5) | u32::from(wt & 31)
    }

    #[inline]
    pub fn cbz_w(wt: u8, word_diff: i32) -> u32 {
        0x3400_0000 | (((word_diff as u32) & 0x0007_ffff) << 5) | u32::from(wt & 31)
    }

    #[inline]
    pub fn cmn_w_imm12(wn: u8, imm12: u16) -> u32 {
        0x3100_001f | (u32::from(imm12 & 0xfff) << 10) | (u32::from(wn & 31) << 5)
    }

    #[inline]
    pub fn sub_w_imm12(wd: u8, wn: u8, imm12: u16) -> u32 {
        0x5100_0000
            | (u32::from(imm12 & 0xfff) << 10)
            | (u32::from(wn & 31) << 5)
            | u32::from(wd & 31)
    }

    #[inline]
    pub fn and_w_reg(wd: u8, wn: u8, wm: u8) -> u32 {
        0x0a00_0000 | (u32::from(wm & 31) << 16) | (u32::from(wn & 31) << 5) | u32::from(wd & 31)
    }

    #[inline]
    pub fn cset(rd: u8, cond: Cond) -> u32 {
        0x9a9f_07e0 | (u32::from(cond.invert() as u8) << 12) | u32::from(rd & 31)
    }

    #[inline]
    pub fn mul_reg(rd: u8, rn: u8, rm: u8) -> u32 {
        0x9b00_7c00 | (u32::from(rm & 31) << 16) | (u32::from(rn & 31) << 5) | u32::from(rd & 31)
    }

    #[inline]
    pub fn nop() -> u32 {
        0xd503_201f
    }

    #[inline]
    pub fn fmov_x_from_d(xd: u8, dn: u8) -> u32 {
        0x9e66_0000 | (u32::from(dn & 31) << 5) | u32::from(xd & 31)
    }

    #[inline]
    pub fn stp_d_sp(dt1: u8, dt2: u8, byte_off: u16) -> u32 {
        let imm7 = u32::from(byte_off / 8) & 0x7f;
        0x6d00_0000 | (imm7 << 15) | (u32::from(dt2 & 31) << 10) | (31 << 5) | u32::from(dt1 & 31)
    }

    #[inline]
    pub fn ldp_d_sp(dt1: u8, dt2: u8, byte_off: u16) -> u32 {
        let imm7 = u32::from(byte_off / 8) & 0x7f;
        0x6d40_0000 | (imm7 << 15) | (u32::from(dt2 & 31) << 10) | (31 << 5) | u32::from(dt1 & 31)
    }

    #[inline]
    pub fn ldr_q_post(qt: u8, rn: u8, imm9: i16) -> u32 {
        0x3cc0_0400
            | ((u32::from(imm9 as u16) & 0x1ff) << 12)
            | (u32::from(rn) << 5)
            | u32::from(qt)
    }

    #[inline]
    pub fn ldr_d_post(dt: u8, rn: u8, imm9: i16) -> u32 {
        0xfc40_0400
            | ((u32::from(imm9 as u16) & 0x1ff) << 12)
            | (u32::from(rn) << 5)
            | u32::from(dt)
    }

    #[inline]
    pub fn fmla_2d(vd: u8, vn: u8, vm: u8) -> u32 {
        0x4e60_cc00 | (u32::from(vm) << 16) | (u32::from(vn) << 5) | u32::from(vd)
    }

    #[inline]
    pub fn fadd_2d(vd: u8, vn: u8, vm: u8) -> u32 {
        0x4e60_d400 | (u32::from(vm) << 16) | (u32::from(vn) << 5) | u32::from(vd)
    }

    #[inline]
    pub fn faddp_d(dd: u8, vn: u8) -> u32 {
        0x7e70_d800 | (u32::from(vn) << 5) | u32::from(dd)
    }

    #[inline]
    pub fn fcmp_d(dn: u8, dm: u8) -> u32 {
        0x1e60_2000 | (u32::from(dm) << 16) | (u32::from(dn) << 5)
    }

    #[inline]
    pub fn fcmp_d_zero(dn: u8) -> u32 {
        0x1e60_2008 | (u32::from(dn) << 5)
    }

    #[inline]
    pub fn ldr_d_uimm(dt: u8, rn: u8, byte_off: u16) -> u32 {
        0xfd40_0000 | (u32::from(byte_off >> 3) << 10) | (u32::from(rn) << 5) | u32::from(dt)
    }

    #[inline]
    pub fn str_d_uimm(dt: u8, rn: u8, byte_off: u16) -> u32 {
        0xfd00_0000 | (u32::from(byte_off >> 3) << 10) | (u32::from(rn) << 5) | u32::from(dt)
    }

    #[inline]
    pub fn tst_imm16(rn: u8) -> u32 {
        0xf27c_001f | (u32::from(rn) << 5)
    }

    /// 64-bit `TST Xn, #(1 << bit)` for any single bit `0..64`.
    #[inline]
    pub fn tst_imm_bit(rn: u8, bit: u8) -> u32 {
        let immr = u32::from((64 - (bit & 63)) & 63);
        0xf240_001f | (immr << 16) | (u32::from(rn & 31) << 5)
    }

    #[inline]
    pub fn tbz(rt: u8, bit: u8, word_diff: i32) -> u32 {
        let b5 = u32::from((bit >> 5) & 1);
        let b40 = u32::from(bit & 31);
        0x3600_0000
            | (b5 << 31)
            | (b40 << 19)
            | (((word_diff as u32) & 0x3fff) << 5)
            | u32::from(rt & 31)
    }

    #[inline]
    pub fn tbnz(rt: u8, bit: u8, word_diff: i32) -> u32 {
        let b5 = u32::from((bit >> 5) & 1);
        let b40 = u32::from(bit & 31);
        0x3700_0000
            | (b5 << 31)
            | (b40 << 19)
            | (((word_diff as u32) & 0x3fff) << 5)
            | u32::from(rt & 31)
    }

    #[allow(dead_code)]
    #[inline]
    pub fn cbz(rt: u8, word_diff: i32) -> u32 {
        0xb400_0000 | (((word_diff as u32) & 0x0007_ffff) << 5) | u32::from(rt & 31)
    }

    #[allow(dead_code)]
    #[inline]
    pub fn cbnz(rt: u8, word_diff: i32) -> u32 {
        0xb500_0000 | (((word_diff as u32) & 0x0007_ffff) << 5) | u32::from(rt & 31)
    }

    #[inline]
    pub fn lsr_32(rd: u8, rn: u8) -> u32 {
        0xd360_fc00 | (u32::from(rn) << 5) | u32::from(rd)
    }

    #[inline]
    pub fn lsl_32(rd: u8, rn: u8) -> u32 {
        0xd360_7c00 | (u32::from(rn) << 5) | u32::from(rd)
    }

    #[inline]
    pub fn add_lsl(rd: u8, rn: u8, rm: u8, shift: u8) -> u32 {
        0x8b00_0000
            | (u32::from(rm) << 16)
            | (u32::from(shift) << 10)
            | (u32::from(rn) << 5)
            | u32::from(rd)
    }

    #[inline]
    pub fn ldr_w_uimm(rt: u8, rn: u8, byte_off: u16) -> u32 {
        0xb940_0000 | (u32::from(byte_off >> 2) << 10) | (u32::from(rn) << 5) | u32::from(rt)
    }

    #[inline]
    pub fn str_w_uimm(rt: u8, rn: u8, byte_off: u16) -> u32 {
        0xb900_0000 | (u32::from(byte_off >> 2) << 10) | (u32::from(rn) << 5) | u32::from(rt)
    }

    #[inline]
    pub fn stp_base(rt1: u8, rt2: u8, rn: u8, byte_off: u16) -> u32 {
        let imm7 = u32::from((byte_off >> 3) & 0x7f);
        0xa900_0000 | (imm7 << 15) | (u32::from(rt2) << 10) | (u32::from(rn) << 5) | u32::from(rt1)
    }

    #[inline]
    pub fn ldp_base(rt1: u8, rt2: u8, rn: u8, byte_off: u16) -> u32 {
        let imm7 = u32::from((byte_off >> 3) & 0x7f);
        0xa940_0000 | (imm7 << 15) | (u32::from(rt2) << 10) | (u32::from(rn) << 5) | u32::from(rt1)
    }

    #[inline]
    pub fn ldp_base_signed(rt1: u8, rt2: u8, rn: u8, byte_off: i16) -> u32 {
        let imm7 = ((byte_off >> 3) as u32) & 0x7f;
        0xa940_0000 | (imm7 << 15) | (u32::from(rt2) << 10) | (u32::from(rn) << 5) | u32::from(rt1)
    }

    #[inline]
    #[allow(dead_code)]
    pub fn stp_w_base(rt1: u8, rt2: u8, rn: u8, byte_off: u16) -> u32 {
        debug_assert!(byte_off <= 252 && byte_off.is_multiple_of(4));
        let imm7 = u32::from((byte_off >> 2) & 0x3f);
        0x2900_0000 | (imm7 << 15) | (u32::from(rt2) << 10) | (u32::from(rn) << 5) | u32::from(rt1)
    }

    #[inline]
    pub fn ldp_w_base(rt1: u8, rt2: u8, rn: u8, byte_off: u16) -> u32 {
        let imm7 = u32::from((byte_off >> 2) & 0x7f);
        0x2940_0000 | (imm7 << 15) | (u32::from(rt2) << 10) | (u32::from(rn) << 5) | u32::from(rt1)
    }

    #[inline]
    pub fn cmp_w_reg(rn: u8, rm: u8) -> u32 {
        0x6b00_001f | (u32::from(rm) << 16) | (u32::from(rn) << 5)
    }

    #[inline]
    pub fn add_w_imm12(rd: u8, rn: u8, imm12: u16) -> u32 {
        0x1100_0000 | (u32::from(imm12 & 0xfff) << 10) | (u32::from(rn) << 5) | u32::from(rd)
    }

    #[inline]
    pub fn add_x_imm12(rd: u8, rn: u8, imm12: u16) -> u32 {
        0x9100_0000 | (u32::from(imm12 & 0xfff) << 10) | (u32::from(rn) << 5) | u32::from(rd)
    }

    #[inline]
    pub fn sub_x_imm12(rd: u8, rn: u8, imm12: u16) -> u32 {
        0xd100_0000 | (u32::from(imm12 & 0xfff) << 10) | (u32::from(rn) << 5) | u32::from(rd)
    }

    #[inline]
    pub fn subs_x_imm12(rd: u8, rn: u8, imm12: u16) -> u32 {
        0xf100_0000 | (u32::from(imm12 & 0xfff) << 10) | (u32::from(rn) << 5) | u32::from(rd)
    }

    #[inline]
    pub fn blr_reg(rn: u8) -> u32 {
        0xd63f_0000 | (u32::from(rn) << 5)
    }

    #[inline]
    pub fn br_reg(rn: u8) -> u32 {
        0xd61f_0000 | (u32::from(rn) << 5)
    }

    #[inline]
    pub fn b_off(diff: i32) -> u32 {
        0x1400_0000 | ((diff as u32) & 0x03ff_ffff)
    }

    #[inline]
    pub fn bl_off(diff: i32) -> u32 {
        0x9400_0000 | ((diff as u32) & 0x03ff_ffff)
    }

    #[inline]
    pub fn b_cond_off(cond: Cond, diff: i32) -> u32 {
        0x5400_0000 | (((diff as u32) & 0x0007_ffff) << 5) | u32::from(cond as u8)
    }

    #[inline]
    pub fn ldrb_reg(wt: u8, xn: u8, xm: u8) -> u32 {
        0x3860_6800 | (u32::from(xm) << 16) | (u32::from(xn) << 5) | u32::from(wt)
    }

    #[inline]
    pub fn strb_reg(wt: u8, xn: u8, xm: u8) -> u32 {
        0x3820_6800 | (u32::from(xm) << 16) | (u32::from(xn) << 5) | u32::from(wt)
    }

    #[inline]
    pub fn ldr_x_reg(xt: u8, xn: u8, xm: u8) -> u32 {
        0xf860_6800 | (u32::from(xm) << 16) | (u32::from(xn) << 5) | u32::from(xt)
    }

    #[inline]
    pub fn str_x_reg(xt: u8, xn: u8, xm: u8) -> u32 {
        0xf820_6800 | (u32::from(xm) << 16) | (u32::from(xn) << 5) | u32::from(xt)
    }

    #[inline]
    pub fn ldr_x_reg_lsl3(xt: u8, xn: u8, xm: u8) -> u32 {
        0xf860_7800 | (u32::from(xm) << 16) | (u32::from(xn) << 5) | u32::from(xt)
    }

    #[inline]
    pub fn str_x_reg_lsl3(xt: u8, xn: u8, xm: u8) -> u32 {
        0xf820_7800 | (u32::from(xm) << 16) | (u32::from(xn) << 5) | u32::from(xt)
    }

    #[inline]
    pub fn ldrsw_reg_lsl2(xt: u8, xn: u8, xm: u8) -> u32 {
        0xb8a0_7800 | (u32::from(xm) << 16) | (u32::from(xn) << 5) | u32::from(xt)
    }

    #[inline]
    pub fn str_w_reg_lsl2(wt: u8, xn: u8, xm: u8) -> u32 {
        0xb820_7800 | (u32::from(xm) << 16) | (u32::from(xn) << 5) | u32::from(wt)
    }
}

const fn fallback_arith_kind(op: FloatArithOp) -> u32 {
    match op {
        FloatArithOp::Add => host_op::FALLBACK_ADD2,
        FloatArithOp::Sub => host_op::FALLBACK_SUB2,
        FloatArithOp::Mul => host_op::FALLBACK_MUL2,
        FloatArithOp::Div => host_op::FALLBACK_DIV2,
    }
}

const fn fallback_cmp_kind(cmp: JitCmp) -> u32 {
    match cmp {
        JitCmp::Le => host_op::FALLBACK_CMP_LE,
        JitCmp::Lt => host_op::FALLBACK_CMP_LT,
        JitCmp::Ge => host_op::FALLBACK_CMP_GE,
        JitCmp::Gt => host_op::FALLBACK_CMP_GT,
        JitCmp::NumEq => host_op::FALLBACK_CMP_EQ,
    }
}

struct Arm64Assembler {
    code: Vec<u32>,
    patches: Vec<BranchPatch>,
    colds: Vec<ColdStub>,
    f64_literals: Vec<u64>,
    f64_lit_patches: Vec<(usize, u8, usize)>,
    x64_lit_patches: Vec<(usize, u8, usize)>,
    host_args_base: u16,
    host_out_off: u16,
    spill_base: u16,
    clear_mv_on_value_ops: bool,
    slot_to_reg: Vec<Option<u8>>,
    slot_to_spill: Vec<u16>,
}

impl Arm64Assembler {
    fn new(
        host_args_base: u16,
        host_out_off: u16,
        spill_base: u16,
        clear_mv_on_value_ops: bool,
        slot_to_reg: Vec<Option<u8>>,
        slot_to_spill: Vec<u16>,
    ) -> Self {
        Self {
            code: Vec::with_capacity(128),
            patches: Vec::with_capacity(32),
            colds: Vec::with_capacity(16),
            f64_literals: Vec::new(),
            f64_lit_patches: Vec::new(),
            x64_lit_patches: Vec::new(),
            host_args_base,
            host_out_off,
            spill_base,
            clear_mv_on_value_ops,
            slot_to_reg,
            slot_to_spill,
        }
    }

    #[inline]
    fn clear_mv_if_needed(&mut self) {
        if self.clear_mv_on_value_ops {
            self.emit(enc::str_w_uimm(31, 28, 76)); // ctx.mv_active = 0
        }
    }

    #[inline]
    fn push_fallback(
        &mut self,
        kind: u32,
        arg0: FallbackArg,
        arg1: Option<FallbackArg>,
        dst_slot: u16,
        return_pc: u32,
    ) -> BranchTarget {
        let id = self.push_cold(ColdStub::HostFallback {
            kind,
            op_arg: 0,
            arg0: Some(arg0),
            arg1,
            arg_base_range: None,
            dst_slot: Some(dst_slot),
            branch_after: None,
            return_pc,
        });
        BranchTarget::Cold(id)
    }

    fn push_float_bin_fallback(
        &mut self,
        kind: FloatBinKind,
        dst_slot: u16,
        lhs_slot: u16,
        rhs: FloatRhs,
        return_pc: u32,
    ) -> BranchTarget {
        let (fb_kind, fb_dst, fb_br) = match kind {
            FloatBinKind::Arith(op) => (fallback_arith_kind(op), Some(dst_slot), None),
            FloatBinKind::Cmp(cmp) => (fallback_cmp_kind(cmp), Some(dst_slot), None),
            FloatBinKind::BranchNotCmp { cmp, fail_target } => (
                fallback_cmp_kind(cmp),
                None,
                Some(FallbackBranch::JumpIfFalse(fail_target)),
            ),
            FloatBinKind::BranchCmpDirect { cmp, true_target } => (
                fallback_cmp_kind(cmp),
                None,
                Some(FallbackBranch::JumpIfTrue(true_target)),
            ),
        };
        let arg1 = match rhs {
            FloatRhs::Slot(s) => FallbackArg::Slot(s),
            FloatRhs::ConstVal(v) => FallbackArg::Const(v),
        };
        let id = self.push_cold(ColdStub::HostFallback {
            kind: fb_kind,
            op_arg: 0,
            arg0: Some(FallbackArg::Slot(lhs_slot)),
            arg1: Some(arg1),
            arg_base_range: None,
            dst_slot: fb_dst,
            branch_after: fb_br,
            return_pc,
        });
        BranchTarget::Cold(id)
    }

    fn emit_host_call_raw(
        &mut self,
        kind: u32,
        op_arg: u64,
        arg0: Option<FallbackArg>,
        arg1: Option<FallbackArg>,
        arg_base_range: Option<(u16, u8)>,
    ) {
        self.emit(enc::ldr_uimm(15, 28, 64)); // ctx.host_fn
        self.emit(enc::cmp_imm12(15, 0));
        self.emit_branch(BranchKind::Cond(Cond::Eq), BranchTarget::Deopt);

        let argc = if let Some((base, count)) = arg_base_range {
            for i in 0..u16::from(count) {
                let r = self.load_slot(base + i, 9);
                self.emit(enc::str_uimm(r, 31, self.host_args_base + i * 8));
            }
            u16::from(count)
        } else {
            let mut n = 0_u16;
            for arg in [arg0, arg1].into_iter().flatten() {
                let r = match arg {
                    FallbackArg::Slot(slot) => self.load_slot(slot, 9),
                    FallbackArg::Const(val) => {
                        self.emit_mov_imm64(9, val.0);
                        9
                    }
                };
                self.emit(enc::str_uimm(r, 31, self.host_args_base + n * 8));
                n += 1;
            }
            n
        };

        self.emit(enc::mov_reg(0, 28));
        self.emit_mov_imm64(1, u64::from(kind));
        self.emit_mov_imm64(2, op_arg);
        if argc == 0 {
            self.emit(enc::movz(3, 0, 0));
        } else {
            self.emit(enc::add_x_imm12(3, 31, self.host_args_base));
        }
        self.emit(enc::movz(4, argc, 0));
        self.emit(enc::add_x_imm12(5, 31, self.host_out_off));
        self.emit(enc::ldr_uimm(15, 28, 64));
        self.emit(enc::blr_reg(15));
        self.emit(enc::cmp_w_imm12(0, 0));
        self.emit_branch(BranchKind::Cond(Cond::Ne), BranchTarget::Deopt);
        self.emit(enc::ldr_uimm(0, 31, self.host_out_off));
    }

    #[inline]
    fn push_cold(&mut self, stub: ColdStub) -> usize {
        let idx = self.colds.len();
        self.colds.push(stub);
        idx
    }

    #[inline]
    fn emit(&mut self, word: u32) {
        self.code.push(word);
    }

    #[inline]
    fn here(&self) -> usize {
        self.code.len()
    }

    fn emit_mov_imm64(&mut self, rd: u8, val: u64) {
        if val <= 0xffff {
            self.emit(enc::movz(rd, val as u16, 0));
            return;
        }
        if !val <= 0xffff {
            self.emit(enc::movn(rd, (!val) as u16, 0));
            return;
        }
        let mut emitted = false;
        for hw in 0..4_u8 {
            let chunk = ((val >> (hw * 16)) & 0xffff) as u16;
            if chunk != 0 {
                if !emitted {
                    self.emit(enc::movz(rd, chunk, hw));
                    emitted = true;
                } else {
                    self.emit(enc::movk(rd, chunk, hw));
                }
            }
        }
        if !emitted {
            self.emit(enc::movz(rd, 0, 0));
        }
    }

    #[inline]
    fn spill_offset(&self, slot: u16) -> u16 {
        self.spill_base + self.slot_to_spill[slot as usize] * 8
    }

    #[inline]
    fn slot_reg(&self, slot: u16) -> Option<u8> {
        self.slot_to_reg.get(slot as usize).copied().flatten()
    }

    fn load_slot(&mut self, slot: u16, scratch: u8) -> u8 {
        if let Some(r) = self.slot_reg(slot) {
            r
        } else {
            self.emit(enc::ldr_uimm(scratch, 31, self.spill_offset(slot)));
            scratch
        }
    }

    #[inline]
    fn dst_reg(&self, slot: u16, scratch: u8) -> u8 {
        if let Some(r) = self.slot_reg(slot) {
            r
        } else {
            scratch
        }
    }

    fn store_slot(&mut self, slot: u16, src_reg: u8) {
        if let Some(r) = self.slot_reg(slot) {
            if r != src_reg {
                self.emit(enc::mov_reg(r, src_reg));
            }
        } else {
            self.emit(enc::str_uimm(src_reg, 31, self.spill_offset(slot)));
        }
    }

    #[inline]
    fn finish_slot_write(&mut self, slot: u16, rd: u8) {
        if self.slot_reg(slot).is_none() {
            self.emit(enc::str_uimm(rd, 31, self.spill_offset(slot)));
        }
    }

    fn move_slot_to_reg(&mut self, slot: u16, dst_reg: u8) {
        if let Some(r) = self.slot_reg(slot) {
            if r != dst_reg {
                self.emit(enc::mov_reg(dst_reg, r));
            }
        } else {
            self.emit(enc::ldr_uimm(dst_reg, 31, self.spill_offset(slot)));
        }
    }

    fn move_slot_to_slot(&mut self, src_slot: u16, dst_slot: u16) {
        if src_slot == dst_slot {
            return;
        }
        let r = self.load_slot(src_slot, 9);
        self.store_slot(dst_slot, r);
    }

    fn emit_branch(&mut self, kind: BranchKind, target: BranchTarget) {
        let word_idx = self.here();
        self.emit(0);
        self.patches.push(BranchPatch {
            word_idx,
            target,
            kind,
        });
    }

    #[inline]
    const fn is_known(mask: u64, slot: u16) -> bool {
        slot < 64 && (mask & (1_u64 << slot)) != 0
    }

    fn guard_fixnum1(&mut self, reg: u8, fallback_target: BranchTarget) {
        self.emit(enc::tst_imm7(reg));
        self.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
    }

    fn guard_fixnum2_or_target(
        &mut self,
        ra: u8,
        slot_a: u16,
        rb: u8,
        slot_b: u16,
        fixnum_mask: u64,
        cold_target: BranchTarget,
    ) {
        let a_fix = Self::is_known(fixnum_mask, slot_a);
        let b_fix = Self::is_known(fixnum_mask, slot_b);
        if a_fix && b_fix {
            return;
        }
        if a_fix {
            self.emit(enc::tst_imm7(rb));
            self.emit_branch(BranchKind::Cond(Cond::Ne), cold_target);
            return;
        }
        if b_fix {
            self.emit(enc::tst_imm7(ra));
            self.emit_branch(BranchKind::Cond(Cond::Ne), cold_target);
            return;
        }
        self.emit(enc::orr_reg(15, ra, rb));
        self.emit(enc::tst_imm7(15));
        self.emit_branch(BranchKind::Cond(Cond::Ne), cold_target);
    }

    fn emit_arith_regs(
        &mut self,
        op: FloatArithOp,
        dst_slot: u16,
        slot_a: u16,
        slot_b: u16,
        fixnum_mask: u64,
        return_pc: u32,
    ) {
        let ra = self.load_slot(slot_a, 9);
        let rb = self.load_slot(slot_b, 10);
        let fallback_target = self.push_fallback(
            fallback_arith_kind(op),
            FallbackArg::Slot(slot_a),
            Some(FallbackArg::Slot(slot_b)),
            dst_slot,
            return_pc,
        );
        let cold_id = self.push_cold(ColdStub::FloatBin {
            kind: FloatBinKind::Arith(op),
            dst_slot,
            lhs_slot: slot_a,
            rhs: FloatRhs::Slot(slot_b),
            fallback_target,
            return_pc,
        });
        self.guard_fixnum2_or_target(
            ra,
            slot_a,
            rb,
            slot_b,
            fixnum_mask,
            BranchTarget::Cold(cold_id),
        );
        // Write into x11 first so overflow (`Cond::Vs`) preserves `slot_a`/`slot_b` for fallback!
        match op {
            FloatArithOp::Add => self.emit(enc::adds_reg(11, ra, rb)),
            FloatArithOp::Sub => self.emit(enc::subs_reg(11, ra, rb)),
            FloatArithOp::Mul | FloatArithOp::Div => {
                unreachable!("Mul2/Div2 use dedicated integer paths")
            }
        }
        self.emit_branch(BranchKind::Cond(Cond::Vs), fallback_target);
        self.store_slot(dst_slot, 11);
    }

    fn emit_add_imm(
        &mut self,
        dst_slot: u16,
        src_slot: u16,
        imm: Value,
        is_sub: bool,
        fixnum_mask: u64,
        return_pc: u32,
    ) {
        let arith_op = if is_sub {
            FloatArithOp::Sub
        } else {
            FloatArithOp::Add
        };
        let fallback_target = self.push_fallback(
            fallback_arith_kind(arith_op),
            FallbackArg::Slot(src_slot),
            Some(FallbackArg::Const(imm)),
            dst_slot,
            return_pc,
        );
        if imm.as_f32().is_some() || imm.as_heap_number().is_some_and(|(k, _)| k == 0) {
            self.emit_float_bin_body(
                FloatBinKind::Arith(arith_op),
                dst_slot,
                src_slot,
                FloatRhs::ConstVal(imm),
                fallback_target,
            );
            return;
        }
        if imm.as_fixnum().is_none() {
            self.emit_branch(BranchKind::UncondB, fallback_target);
            return;
        }
        let ra = self.load_slot(src_slot, 9);
        if !Self::is_known(fixnum_mask, src_slot) {
            self.emit(enc::tst_imm7(ra));
            let cold_id = self.push_cold(ColdStub::FloatBin {
                kind: FloatBinKind::Arith(arith_op),
                dst_slot,
                lhs_slot: src_slot,
                rhs: FloatRhs::ConstVal(imm),
                fallback_target,
                return_pc,
            });
            self.emit_branch(BranchKind::Cond(Cond::Ne), BranchTarget::Cold(cold_id));
        }
        if imm.0 <= 4095 {
            let imm12 = imm.0 as u16;
            self.emit(if is_sub {
                enc::subs_imm12(11, ra, imm12)
            } else {
                enc::adds_imm12(11, ra, imm12)
            });
        } else {
            self.emit_mov_imm64(10, imm.0);
            self.emit(if is_sub {
                enc::subs_reg(11, ra, 10)
            } else {
                enc::adds_reg(11, ra, 10)
            });
        }
        self.emit_branch(BranchKind::Cond(Cond::Vs), fallback_target);
        self.store_slot(dst_slot, 11);
    }

    fn emit_select_bool_reg(&mut self, dst_reg: u8, cond: Cond) {
        // Condition flags are already set; MOVZ/MOVK do not alter NZCV flags on ARM64.
        self.emit(enc::movz(11, 2, 0));
        self.emit(enc::movk(11, 1, 2)); // x11 = Value::T (0x1_0000_0002)
        self.emit(enc::movz(12, 2, 0)); // x12 = Value::NIL (0x2)
        self.emit(enc::csel(dst_reg, 11, 12, cond));
    }

    fn emit_select_bool(&mut self, dst_slot: u16, cond: Cond) {
        let rd = self.dst_reg(dst_slot, 9);
        self.emit_select_bool_reg(rd, cond);
        self.finish_slot_write(dst_slot, rd);
    }

    /// Unbox `reg` (`Fixnum`, `SingleFloat`, or `DoubleFloat`) into `Dd`, else jump to `fallback_target`. Preserves `x9`/`x10`.
    fn emit_load_reg_as_f64(&mut self, reg: u8, dd: u8, s_tmp: u8, fallback_target: BranchTarget) {
        self.emit(enc::tst_imm7(reg));
        let br_not_fix = self.here();
        self.emit(0);
        self.emit(enc::asr_imm(14, reg, 3));
        self.emit(enc::scvtf_d_from_x(dd, 14));
        let br_done_fix = self.here();
        self.emit(0);

        let chk_sf = self.here();
        self.code[br_not_fix] = enc::b_cond_off(Cond::Ne, (chk_sf - br_not_fix) as i32);
        self.emit(enc::and_imm_0xff(15, reg));
        self.emit(enc::cmp_imm12(15, 0x13));
        let br_not_sf = self.here();
        self.emit(0);
        self.emit(enc::lsr_32(14, reg));
        self.emit(enc::fmov_s_from_w(s_tmp, 14));
        self.emit(enc::fcvt_d_from_s(dd, s_tmp));
        let br_done_sf = self.here();
        self.emit(0);

        let chk_df = self.here();
        self.code[br_not_sf] = enc::b_cond_off(Cond::Ne, (chk_df - br_not_sf) as i32);
        self.emit(enc::and_imm_0xffff(15, reg));
        self.emit(enc::cmp_imm12(15, 0x0007));
        self.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
        self.emit(enc::lsr_32(14, reg));
        self.emit(enc::ldr_w_uimm(15, 28, 48)); // floats_len
        self.emit(enc::cmp_w_reg(14, 15));
        self.emit_branch(BranchKind::Cond(Cond::Hs), fallback_target);
        self.emit(enc::ldr_uimm(15, 28, 40)); // floats_ptr
        self.emit(enc::add_lsl(15, 15, 14, 3));
        self.emit(enc::ldr_d_uimm(dd, 15, 0));

        let done = self.here();
        self.code[br_done_fix] = enc::b_off((done - br_done_fix) as i32);
        self.code[br_done_sf] = enc::b_off((done - br_done_sf) as i32);
    }

    /// Unbox `reg` (`Fixnum` or `SingleFloat`) into `Sd`, else jump to `fallback_target`. Preserves `x9`/`x10`.
    fn emit_load_reg_as_f32(&mut self, reg: u8, sd: u8, fallback_target: BranchTarget) {
        self.emit(enc::tst_imm7(reg));
        let br_not_fix = self.here();
        self.emit(0);
        self.emit(enc::asr_imm(14, reg, 3));
        self.emit(enc::scvtf_s_from_x(sd, 14));
        let br_done_fix = self.here();
        self.emit(0);

        let chk_sf = self.here();
        self.code[br_not_fix] = enc::b_cond_off(Cond::Ne, (chk_sf - br_not_fix) as i32);
        self.emit(enc::and_imm_0xff(15, reg));
        self.emit(enc::cmp_imm12(15, 0x13));
        self.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
        self.emit(enc::lsr_32(14, reg));
        self.emit(enc::fmov_s_from_w(sd, 14));

        let done = self.here();
        self.code[br_done_fix] = enc::b_off((done - br_done_fix) as i32);
    }

    fn emit_float_bin_body(
        &mut self,
        kind: FloatBinKind,
        dst_slot: u16,
        lhs_slot: u16,
        rhs: FloatRhs,
        fallback_target: BranchTarget,
    ) {
        let ra = self.load_slot(lhs_slot, 9);
        let rb = match rhs {
            FloatRhs::Slot(rhs_slot) => self.load_slot(rhs_slot, 10),
            FloatRhs::ConstVal(val) => {
                self.emit_mov_imm64(10, val.0);
                10
            }
        };

        match kind {
            FloatBinKind::Arith(op) => {
                // If either operand is DoubleFloat ((v & 0xffff) == 0x0007), compute & box f64.
                self.emit(enc::and_imm_0xffff(14, ra));
                self.emit(enc::cmp_imm12(14, 0x0007));
                let br_a_dbl = self.here();
                self.emit(0);
                self.emit(enc::and_imm_0xffff(15, rb));
                self.emit(enc::cmp_imm12(15, 0x0007));
                let br_b_dbl = self.here();
                self.emit(0);

                // SingleFloat path (fixnum+fixnum handled via host ratio/exact div or non-float fallback).
                self.emit_load_reg_as_f32(ra, 0, fallback_target);
                self.emit_load_reg_as_f32(rb, 1, fallback_target);
                if matches!(op, FloatArithOp::Div) {
                    self.emit(enc::orr_reg(14, ra, rb));
                    self.emit(enc::tst_imm7(14));
                    self.emit_branch(BranchKind::Cond(Cond::Eq), fallback_target);
                    self.emit(enc::fcmp_s_zero(1));
                    self.emit_branch(BranchKind::Cond(Cond::Eq), fallback_target);
                }
                self.emit(match op {
                    FloatArithOp::Add => enc::fadd_s(0, 0, 1),
                    FloatArithOp::Sub => enc::fsub_s(0, 0, 1),
                    FloatArithOp::Mul => enc::fmul_s(0, 0, 1),
                    FloatArithOp::Div => enc::fdiv_s(0, 0, 1),
                });
                let rd = self.dst_reg(dst_slot, 11);
                self.emit(enc::fmov_w_from_s(11, 0));
                self.emit(enc::lsl_32(11, 11));
                self.emit(enc::add_x_imm12(rd, 11, 0x13));
                self.finish_slot_write(dst_slot, rd);
                let br_done_sf = self.here();
                self.emit(0);

                // DoubleFloat path: promote both operands to D0/D1, operate, and box into `ctx.floats`.
                let dbl_lbl = self.here();
                self.code[br_a_dbl] = enc::b_cond_off(Cond::Eq, (dbl_lbl - br_a_dbl) as i32);
                self.code[br_b_dbl] = enc::b_cond_off(Cond::Eq, (dbl_lbl - br_b_dbl) as i32);
                self.emit_load_reg_as_f64(ra, 0, 2, fallback_target);
                self.emit_load_reg_as_f64(rb, 1, 2, fallback_target);
                if matches!(op, FloatArithOp::Div) {
                    self.emit(enc::fcmp_d_zero(1));
                    self.emit_branch(BranchKind::Cond(Cond::Eq), fallback_target);
                }
                self.emit(match op {
                    FloatArithOp::Add => enc::fadd_d(0, 0, 1),
                    FloatArithOp::Sub => enc::fsub_d(0, 0, 1),
                    FloatArithOp::Mul => enc::fmul_d(0, 0, 1),
                    FloatArithOp::Div => enc::fdiv_d(0, 0, 1),
                });
                self.emit(enc::ldr_w_uimm(11, 28, 48)); // floats_len
                self.emit(enc::ldr_w_uimm(12, 28, 52)); // floats_cap
                self.emit(enc::cmp_w_reg(11, 12));
                self.emit_branch(BranchKind::Cond(Cond::Hs), fallback_target);
                self.emit(enc::ldr_uimm(13, 28, 40)); // floats_ptr
                self.emit(enc::add_lsl(13, 13, 11, 3));
                self.emit(enc::str_d_uimm(0, 13, 0));
                self.emit(enc::add_w_imm12(12, 11, 1));
                self.emit(enc::str_w_uimm(12, 28, 48));
                let rd_df = self.dst_reg(dst_slot, 11);
                self.emit(enc::lsl_32(11, 11));
                self.emit(enc::add_x_imm12(rd_df, 11, 0x0007));
                self.finish_slot_write(dst_slot, rd_df);

                let done = self.here();
                self.code[br_done_sf] = enc::b_off((done - br_done_sf) as i32);
            }
            FloatBinKind::Cmp(cmp) => {
                self.emit_load_reg_as_f64(ra, 0, 2, fallback_target);
                self.emit_load_reg_as_f64(rb, 1, 2, fallback_target);
                self.emit(enc::fcmp_d(0, 1));
                self.emit_select_bool(dst_slot, cmp.to_float_cond());
            }
            FloatBinKind::BranchNotCmp { cmp, fail_target } => {
                self.emit_load_reg_as_f64(ra, 0, 2, fallback_target);
                self.emit_load_reg_as_f64(rb, 1, 2, fallback_target);
                self.emit(enc::fcmp_d(0, 1));
                let ok_branch = self.here();
                self.emit(0);
                self.emit_branch(BranchKind::UncondB, BranchTarget::Op(fail_target));
                let cont = self.here();
                self.code[ok_branch] =
                    enc::b_cond_off(cmp.to_float_cond(), (cont - ok_branch) as i32);
            }
            FloatBinKind::BranchCmpDirect { cmp, true_target } => {
                self.emit_load_reg_as_f64(ra, 0, 2, fallback_target);
                self.emit_load_reg_as_f64(rb, 1, 2, fallback_target);
                self.emit(enc::fcmp_d(0, 1));
                self.emit_branch(
                    BranchKind::Cond(cmp.to_float_cond()),
                    BranchTarget::Op(true_target),
                );
            }
        }
    }

    fn emit_setup_args(&mut self, first_arg_slot: u16, argc: u8) {
        for i in 0..u16::from(argc) {
            self.move_slot_to_reg(first_arg_slot + i, i as u8);
        }
    }

    /// Validate `bc_reg` (`w9` or `w11`) against `jit_entries`/`jit_arities`, check `argc`, and load entry into `x15`.
    fn emit_indirect_bc_entry_check(&mut self, bc_reg: u8, argc: u8, miss_target: BranchTarget) {
        // Load both table lengths and do a single merged bounds check against min(len_e, len_a).
        // NOTE: `bc_reg` may be `x11` (from `try_closure`), so use `x10`/`x12` here!
        self.emit(enc::ldr_w_uimm(10, 28, 28)); // jit_entries_len
        self.emit(enc::ldr_w_uimm(12, 28, 128)); // jit_arities_len
        self.emit(enc::cmp_w_reg(10, 12));
        self.emit(enc::csel(10, 10, 12, Cond::Ls));
        self.emit(enc::cmp_w_reg(bc_reg, 10));
        self.emit_branch(BranchKind::Cond(Cond::Hs), miss_target);

        // Issue arities_ptr and entries_ptr loads back-to-back (dual-issue on Apple Silicon).
        self.emit(enc::ldr_uimm(12, 28, 120)); // jit_arities_ptr
        self.emit(enc::ldr_uimm(15, 28, 32)); // jit_entries_ptr
        self.emit(enc::add_lsl(12, 12, bc_reg, 2));
        self.emit(enc::add_lsl(15, 15, bc_reg, 3));
        self.emit(enc::ldr_w_uimm(12, 12, 0));
        self.emit(enc::ldr_uimm(15, 15, 0));

        self.emit(enc::and_imm_0xffff(13, 12)); // min_arity
        self.emit(enc::lsr_imm(14, 12, 16)); // max_arity
        self.emit(enc::movz(10, u16::from(argc), 0));
        self.emit(enc::cmp_w_reg(10, 13));
        self.emit_branch(BranchKind::Cond(Cond::Lo), miss_target);
        self.emit(enc::cmp_w_reg(10, 14));
        self.emit_branch(BranchKind::Cond(Cond::Hi), miss_target);
        self.emit(enc::cmp_imm12(15, 0));
        self.emit_branch(BranchKind::Cond(Cond::Eq), miss_target);
    }

    #[allow(dead_code)]
    fn emit_indirect_call_args_and_blr(&mut self, arg_base: u16, argc: u8) {
        self.emit_setup_args(arg_base, argc);
        for pad_i in u16::from(argc)..8 {
            self.emit(enc::movz(pad_i as u8, Value::UNBOUND.0 as u16, 0));
        }
        self.clear_mv_if_needed();
        self.emit(enc::blr_reg(15));
    }

    /// Like [`emit_indirect_call_args_and_blr`], but skips `Value::UNBOUND` padding when
    /// `w13 == w14` (`min_arity == max_arity`, preserved from `emit_indirect_bc_entry_check`).
    fn emit_indirect_call_args_and_blr_fast(&mut self, arg_base: u16, argc: u8) {
        self.emit_setup_args(arg_base, argc);
        if argc < 8 {
            self.emit(enc::cmp_w_reg(13, 14));
            let br_fixed = self.here();
            self.emit(0); // b.eq skip_pad
            for pad_i in u16::from(argc)..8 {
                self.emit(enc::movz(pad_i as u8, Value::UNBOUND.0 as u16, 0));
            }
            let skip_pad = self.here();
            self.code[br_fixed] = enc::b_cond_off(Cond::Eq, (skip_pad - br_fixed) as i32);
        }
        self.clear_mv_if_needed();
        self.emit(enc::blr_reg(15));
    }

    fn emit_lexical_cell_ptr_from_x10(&mut self, fallback_target: BranchTarget) {
        self.emit(enc::ldr_w_uimm(11, 28, 152)); // lexical_cells_len
        self.emit(enc::cmp_reg(10, 11));
        self.emit_branch(BranchKind::Cond(Cond::Hs), fallback_target);
        self.emit(enc::ldr_uimm(12, 28, 144)); // lexical_cells_ptr
        self.emit(enc::add_lsl(12, 12, 10, 3)); // &lexical_cells[x10]
    }

    fn emit_lexical_cell_addr(&mut self, cell_slot: u16, fallback_target: BranchTarget) {
        let r_cell = self.load_slot(cell_slot, 9);
        self.emit(enc::tst_imm7(r_cell));
        self.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
        self.emit(enc::asr_imm(10, r_cell, 3));
        self.emit_lexical_cell_ptr_from_x10(fallback_target);
    }

    fn emit_upval_cell_addr(&mut self, up_idx: u16, fallback_target: BranchTarget) {
        // Invariant: valid `Op::GetUpval`/`Op::SetUpval` only execute inside a closure whose
        // `ClosureProto` guarantees `up_idx < cur_upvals_len` and whose captured `cell_id`s
        // live in the append-only `lexical_cells` slab.
        // Dual-issue both base pointers and skip both redundant bounds checks (11 -> 4 instr).
        let _ = fallback_target;
        self.emit(enc::ldr_uimm(13, 28, 192)); // cur_upvals_ptr
        self.emit(enc::ldr_uimm(12, 28, 144)); // lexical_cells_ptr
        if up_idx < 1024 {
            self.emit(enc::ldr_w_uimm(10, 13, up_idx * 4)); // x10 = cell_id (zero-extended)
        } else {
            self.emit(enc::movz(10, up_idx, 0));
            self.emit(enc::add_lsl(13, 13, 10, 2));
            self.emit(enc::ldr_w_uimm(10, 13, 0)); // x10 = cell_id
        }
        self.emit(enc::add_lsl(12, 12, 10, 3)); // &lexical_cells[x10]
    }

    fn emit_call_return_check(&mut self, dst_slot: u16, fallback_target: Option<BranchTarget>) {
        self.emit(enc::cmp_imm12(0, Value::UNBOUND.0 as u16));
        if let Some(fb) = fallback_target {
            let br_ok = self.here();
            self.emit(0);
            self.emit(enc::ldr_w_uimm(15, 28, 72)); // host_status
            self.emit(enc::cmp_w_imm12(15, 0));
            self.emit_branch(BranchKind::Cond(Cond::Ne), BranchTarget::Deopt);
            self.emit_branch(BranchKind::UncondB, fb);
            let ok = self.here();
            self.code[br_ok] = enc::b_cond_off(Cond::Ne, (ok - br_ok) as i32);
        } else {
            self.emit_branch(BranchKind::Cond(Cond::Eq), BranchTarget::Deopt);
        }
        self.store_slot(dst_slot, 0);
    }

    fn emit_cons(&mut self, car_slot: u16, cdr_slot: u16, dst_slot: u16, return_pc: u32) {
        let r_car = self.load_slot(car_slot, 9);
        let r_cdr = self.load_slot(cdr_slot, 10);
        let rd = self.dst_reg(dst_slot, 14);
        let fallback_target = self.push_fallback(
            host_op::FALLBACK_CONS,
            FallbackArg::Slot(car_slot),
            Some(FallbackArg::Slot(cdr_slot)),
            dst_slot,
            return_pc,
        );
        self.emit(enc::ldp_w_base(11, 12, 28, 8)); // nursery_len, nursery_cap
        self.emit(enc::cmp_w_reg(11, 12));
        self.emit_branch(BranchKind::Cond(Cond::Hs), fallback_target);
        self.emit(enc::ldr_uimm(13, 28, 0)); // nursery_ptr
        self.emit(enc::add_lsl(13, 13, 11, 4)); // &nursery[nursery_len]
        self.emit(enc::stp_base(r_car, r_cdr, 13, 0));
        self.emit(enc::lsl_32(15, 11));
        self.emit(enc::add_x_imm12(rd, 15, 0x11)); // TAG_CONS | NURSERY_BIT
        self.emit(enc::add_w_imm12(11, 11, 1));
        self.emit(enc::str_w_uimm(11, 28, 8));
        self.finish_slot_write(dst_slot, rd);
    }

    fn emit_arena_field_load(
        &mut self,
        rd: u8,
        len_off: u16,
        ptr_off: u16,
        field_byte_off: u16,
        fallback_target: BranchTarget,
    ) {
        self.emit(enc::ldr_w_uimm(11, 28, len_off));
        self.emit(enc::cmp_w_reg(10, 11));
        self.emit_branch(BranchKind::Cond(Cond::Hs), fallback_target);
        self.emit(enc::ldr_uimm(12, 28, ptr_off));
        self.emit(enc::add_lsl(12, 12, 10, 4));
        self.emit(enc::ldr_uimm(rd, 12, field_byte_off));
    }

    fn emit_preloaded_cons_field(
        &mut self,
        rd: u8,
        r_cons: u8,
        field_byte_off: u16,
        fallback_target: BranchTarget,
    ) {
        self.emit(enc::tst_imm16(r_cons));
        self.emit(enc::lsr_32(10, r_cons));
        self.emit(enc::csel(7, 11, 13, Cond::Ne));
        self.emit(enc::csel(15, 12, 14, Cond::Ne));
        self.emit(enc::cmp_w_reg(10, 15));
        self.emit_branch(BranchKind::Cond(Cond::Hs), fallback_target);
        self.emit(enc::add_lsl(7, 7, 10, 4));
        self.emit(enc::ldr_uimm(rd, 7, field_byte_off));
    }

    fn emit_preloaded_cons_pair(
        &mut self,
        r_car: u8,
        r_cdr: u8,
        r_cons: u8,
        fallback_target: BranchTarget,
    ) {
        self.emit(enc::tst_imm16(r_cons));
        self.emit(enc::lsr_32(10, r_cons));
        self.emit(enc::csel(7, 11, 13, Cond::Ne));
        self.emit(enc::csel(15, 12, 14, Cond::Ne));
        self.emit(enc::cmp_w_reg(10, 15));
        self.emit_branch(BranchKind::Cond(Cond::Hs), fallback_target);
        self.emit(enc::add_lsl(7, 7, 10, 4));
        self.emit(enc::ldp_base(r_car, r_cdr, 7, 0));
    }

    fn emit_cons_chain(
        &mut self,
        val_slot: u16,
        offsets: &[u16],
        known_non_nil: bool,
        known_cons: bool,
        fallback_kind: u32,
        return_pc: u32,
    ) {
        let fallback_target = self.push_fallback(
            fallback_kind,
            FallbackArg::Slot(val_slot),
            None,
            val_slot,
            return_pc,
        );
        let r_val = self.load_slot(val_slot, 9);
        let rd = self.dst_reg(val_slot, 9);

        if offsets.len() == 1 {
            let field_byte_off = offsets[0];
            if !known_cons {
                self.emit(enc::and_imm_0x1f(15, r_val));
                self.emit(enc::cmp_imm12(15, 0x11)); // TAG_CONS | NURSERY_BIT
                let cold_id = self.push_cold(ColdStub::ConsNilOrOld {
                    val_slot,
                    field_byte_off,
                    known_non_nil,
                    fallback_target,
                    return_pc,
                });
                self.emit_branch(BranchKind::Cond(Cond::Ne), BranchTarget::Cold(cold_id));
            } else {
                self.emit(enc::tst_imm16(r_val));
                let cold_id = self.push_cold(ColdStub::ConsNilOrOld {
                    val_slot,
                    field_byte_off,
                    known_non_nil: true,
                    fallback_target,
                    return_pc,
                });
                self.emit_branch(BranchKind::Cond(Cond::Eq), BranchTarget::Cold(cold_id));
            }
            self.emit(enc::lsr_32(10, r_val));
            self.emit_arena_field_load(rd, 8, 0, field_byte_off, fallback_target);
            self.finish_slot_write(val_slot, rd);
            return;
        }

        self.emit(enc::ldp_base(11, 12, 28, 0));
        self.emit(enc::ldp_base(13, 14, 28, 16));
        if r_val != 9 {
            self.emit(enc::mov_reg(9, r_val));
        }
        let cold_id = self.push_cold(ColdStub::ConsNil {
            val_slot,
            cur_reg: 9,
            fallback_target,
            return_pc,
        });
        for (step_idx, &off) in offsets.iter().enumerate() {
            if !(step_idx == 0 && known_cons) {
                self.emit(enc::and_imm_0xf(15, 9));
                self.emit(enc::cmp_imm12(15, 1));
                if step_idx == 0 && known_non_nil {
                    self.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
                } else {
                    self.emit_branch(BranchKind::Cond(Cond::Ne), BranchTarget::Cold(cold_id));
                }
            }
            let step_rd = if step_idx + 1 == offsets.len() { rd } else { 9 };
            self.emit_preloaded_cons_field(step_rd, 9, off, fallback_target);
        }
        self.finish_slot_write(val_slot, rd);
    }

    fn emit_cons_field(
        &mut self,
        val_slot: u16,
        field_byte_off: u16,
        known_non_nil: bool,
        known_cons: bool,
        return_pc: u32,
    ) {
        let fallback_kind = if field_byte_off == 0 {
            host_op::FALLBACK_CAR
        } else {
            host_op::FALLBACK_CDR
        };
        self.emit_cons_chain(
            val_slot,
            &[field_byte_off],
            known_non_nil,
            known_cons,
            fallback_kind,
            return_pc,
        );
    }

    fn emit_set_cons_field(
        &mut self,
        cons_slot: u16,
        new_val_slot: u16,
        field_byte_off: u16,
        known_cons: bool,
        return_pc: u32,
    ) {
        let fallback_kind = if field_byte_off == 0 {
            host_op::SET_CAR
        } else {
            host_op::SET_CDR
        };
        let fallback_target = self.push_fallback(
            fallback_kind,
            FallbackArg::Slot(cons_slot),
            Some(FallbackArg::Slot(new_val_slot)),
            cons_slot,
            return_pc,
        );
        let r_cons = self.load_slot(cons_slot, 9);
        let r_new = self.load_slot(new_val_slot, 14);

        if known_cons {
            self.emit(enc::tst_imm16(r_cons));
        } else {
            self.emit(enc::and_imm_0xf(15, r_cons));
            self.emit(enc::cmp_imm12(15, 1));
            self.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
            self.emit(enc::tst_imm16(r_cons));
        }
        let br_old = self.here();
        self.emit(0);

        // Nursery hot path: bounds-checked direct store, no write barrier required.
        self.emit(enc::lsr_32(10, r_cons));
        self.emit(enc::ldr_w_uimm(11, 28, 8)); // nursery_len
        self.emit(enc::cmp_w_reg(10, 11));
        self.emit_branch(BranchKind::Cond(Cond::Hs), fallback_target);
        self.emit(enc::ldr_uimm(12, 28, 0)); // nursery_ptr
        self.emit(enc::add_lsl(12, 12, 10, 4));
        self.emit(enc::str_uimm(r_new, 12, field_byte_off));
        let br_done = self.here();
        self.emit(0);

        // Old-gen fast path: direct store whenever `r_new` is NOT a nursery cons
        // (remembered_set only tracks old-gen -> nursery cons edges in ConsArena).
        let lbl_old = self.here();
        self.code[br_old] = enc::b_cond_off(Cond::Eq, (lbl_old - br_old) as i32);
        self.emit(enc::and_imm_0x1f(15, r_new));
        self.emit(enc::cmp_imm12(15, 0x11));
        self.emit_branch(BranchKind::Cond(Cond::Eq), fallback_target);
        self.emit(enc::lsr_32(10, r_cons));
        self.emit(enc::ldr_w_uimm(11, 28, 24)); // old_len
        self.emit(enc::cmp_w_reg(10, 11));
        self.emit_branch(BranchKind::Cond(Cond::Hs), fallback_target);
        self.emit(enc::ldr_uimm(12, 28, 16)); // old_ptr
        self.emit(enc::add_lsl(12, 12, 10, 4));
        self.emit(enc::str_uimm(r_new, 12, field_byte_off));

        let lbl_done = self.here();
        self.code[br_done] = enc::b_off((lbl_done - br_done) as i32);

        let rd = self.dst_reg(cons_slot, 14);
        if rd != r_new {
            self.emit(enc::mov_reg(rd, r_new));
        }
        self.finish_slot_write(cons_slot, rd);
    }

    /// Emit inline `(nreverse seq)` for nursery proper lists and `NIL`, restoring and falling
    /// back to `host_op::NREVERSE` if an old-gen cons, improper tail, string, or vector is hit.
    fn emit_nreverse(&mut self, slot: u16, return_pc: u32) {
        let fallback_target = self.push_fallback(
            host_op::NREVERSE,
            FallbackArg::Slot(slot),
            None,
            slot,
            return_pc,
        );
        let r_init = self.load_slot(slot, 9);
        if r_init != 9 {
            self.emit(enc::mov_reg(9, r_init));
        }
        self.emit(enc::movz(13, Value::NIL.0 as u16, 0)); // prev = NIL
        self.emit(enc::ldr_w_uimm(11, 28, 8)); // nursery_len
        self.emit(enc::ldr_uimm(12, 28, 0)); // nursery_ptr

        let lbl_loop = self.here();
        self.emit(enc::cmp_imm12(9, 2)); // cur == NIL?
        let br_done = self.here();
        self.emit(0);
        self.emit(enc::and_imm_0x1f(15, 9));
        self.emit(enc::cmp_imm12(15, 0x11)); // nursery cons?
        let br_not_nursery1 = self.here();
        self.emit(0);
        self.emit(enc::lsr_32(10, 9));
        self.emit(enc::cmp_w_reg(10, 11));
        let br_not_nursery2 = self.here();
        self.emit(0);
        self.emit(enc::add_lsl(14, 12, 10, 4));
        self.emit(enc::ldr_uimm(15, 14, 8)); // next = cur.cdr
        self.emit(enc::str_uimm(13, 14, 8)); // cur.cdr = prev
        self.emit(enc::mov_reg(13, 9)); // prev = cur
        self.emit(enc::mov_reg(9, 15)); // cur = next
        let br_back = self.here();
        self.emit(0);
        self.code[br_back] = enc::b_off((lbl_loop as i32) - (br_back as i32));

        // Restore any reversed nursery cells before delegating to host_op::NREVERSE.
        let lbl_not_nursery = self.here();
        self.code[br_not_nursery1] =
            enc::b_cond_off(Cond::Ne, (lbl_not_nursery - br_not_nursery1) as i32);
        self.code[br_not_nursery2] =
            enc::b_cond_off(Cond::Hs, (lbl_not_nursery - br_not_nursery2) as i32);
        let lbl_restore = self.here();
        self.emit(enc::cmp_imm12(13, 2));
        self.emit_branch(BranchKind::Cond(Cond::Eq), fallback_target);
        self.emit(enc::lsr_32(10, 13));
        self.emit(enc::add_lsl(14, 12, 10, 4));
        self.emit(enc::ldr_uimm(15, 14, 8));
        self.emit(enc::str_uimm(9, 14, 8));
        self.emit(enc::mov_reg(9, 13));
        self.emit(enc::mov_reg(13, 15));
        let br_restore = self.here();
        self.emit(0);
        self.code[br_restore] = enc::b_off((lbl_restore as i32) - (br_restore as i32));

        let lbl_done = self.here();
        self.code[br_done] = enc::b_cond_off(Cond::Eq, (lbl_done - br_done) as i32);
        let rd = self.dst_reg(slot, 13);
        if rd != 13 {
            self.emit(enc::mov_reg(rd, 13));
        }
        self.finish_slot_write(slot, rd);
    }

    fn emit_eql2(&mut self, slot_a: u16, slot_b: u16, dst_slot: u16, return_pc: u32) {
        let ra = self.load_slot(slot_a, 9);
        let rb = self.load_slot(slot_b, 10);
        let fallback_target = self.push_fallback(
            host_op::FALLBACK_EQL2,
            FallbackArg::Slot(slot_a),
            Some(FallbackArg::Slot(slot_b)),
            dst_slot,
            return_pc,
        );
        self.emit(enc::cmp_reg(ra, rb));
        let br_eq = self.here();
        self.emit(0);

        // Both HeapNumber (DoubleFloat / BigInt / Ratio / Complex) -> host EQL.
        self.emit(enc::and_imm_0x7(14, ra));
        self.emit(enc::cmp_imm12(14, 7));
        let br_not_both_hn = self.here();
        self.emit(0);
        self.emit(enc::and_imm_0x7(15, rb));
        self.emit(enc::cmp_imm12(15, 7));
        self.emit_branch(BranchKind::Cond(Cond::Eq), fallback_target);

        let chk_sf = self.here();
        self.code[br_not_both_hn] = enc::b_cond_off(Cond::Ne, (chk_sf - br_not_both_hn) as i32);
        // Both SingleFloat (-0.0 vs 0.0 / NaN).
        self.emit(enc::and_imm_0xff(14, ra));
        self.emit(enc::cmp_imm12(14, 0x13));
        let br_false_a = self.here();
        self.emit(0);
        self.emit(enc::and_imm_0xff(15, rb));
        self.emit(enc::cmp_imm12(15, 0x13));
        let br_false_b = self.here();
        self.emit(0);
        self.emit(enc::lsr_32(14, ra));
        self.emit(enc::fmov_s_from_w(0, 14));
        self.emit(enc::lsr_32(15, rb));
        self.emit(enc::fmov_s_from_w(1, 15));
        self.emit(enc::fcmp_s(0, 1));
        self.emit_select_bool(dst_slot, Cond::Eq);
        let br_done_sf = self.here();
        self.emit(0);

        let lbl_false = self.here();
        self.code[br_false_a] = enc::b_cond_off(Cond::Ne, (lbl_false - br_false_a) as i32);
        self.code[br_false_b] = enc::b_cond_off(Cond::Ne, (lbl_false - br_false_b) as i32);
        let rd_f = self.dst_reg(dst_slot, 11);
        self.emit(enc::movz(rd_f, 2, 0));
        self.finish_slot_write(dst_slot, rd_f);
        let br_done_f = self.here();
        self.emit(0);

        let lbl_true = self.here();
        self.code[br_eq] = enc::b_cond_off(Cond::Eq, (lbl_true - br_eq) as i32);
        let rd_t = self.dst_reg(dst_slot, 11);
        self.emit(enc::movz(rd_t, 2, 0));
        self.emit(enc::movk(rd_t, 1, 2));
        self.finish_slot_write(dst_slot, rd_t);

        let done = self.here();
        self.code[br_done_sf] = enc::b_off((done - br_done_sf) as i32);
        self.code[br_done_f] = enc::b_off((done - br_done_f) as i32);
    }

    /// Emit inline instance slot read (`InstanceSlotGet`) returning `NIL` on non-instance / OOB.
    fn emit_instance_slot_get(&mut self, dst_slot: u16, slot_idx: u16) {
        let ra = self.load_slot(dst_slot, 9);
        self.emit(enc::and_imm_0xf(10, ra));
        self.emit(enc::cmp_imm12(10, 6)); // TAG_INSTANCE
        let br_tag = self.here();
        self.emit(0);
        self.emit(enc::lsr_32(11, ra));
        self.emit(enc::ldr_w_uimm(12, 28, 104)); // ctx.inst_descs_len
        self.emit(enc::cmp_w_reg(11, 12));
        let br_idx = self.here();
        self.emit(0);
        self.emit(enc::ldr_uimm(14, 28, 96)); // ctx.inst_descs_ptr
        self.emit(enc::add_lsl(14, 14, 11, 4));
        self.emit(enc::ldp_base(12, 13, 14, 0)); // x12 = ptr, x13 = len
        if slot_idx < 4096 {
            self.emit(enc::cmp_imm12(13, slot_idx));
        } else {
            self.emit_mov_imm64(14, u64::from(slot_idx));
            self.emit(enc::cmp_reg(13, 14));
        }
        let br_slot = self.here();
        self.emit(0);
        let rd = self.dst_reg(dst_slot, 15);
        if slot_idx < 4096 {
            self.emit(enc::ldr_uimm(rd, 12, slot_idx * 8));
        } else {
            self.emit_mov_imm64(14, u64::from(slot_idx));
            self.emit(enc::ldr_x_reg_lsl3(rd, 12, 14));
        }
        self.finish_slot_write(dst_slot, rd);
        let br_done = self.here();
        self.emit(0);

        let lbl_nil = self.here();
        self.code[br_tag] = enc::b_cond_off(Cond::Ne, (lbl_nil - br_tag) as i32);
        self.code[br_idx] = enc::b_cond_off(Cond::Hs, (lbl_nil - br_idx) as i32);
        self.code[br_slot] = enc::b_cond_off(Cond::Ls, (lbl_nil - br_slot) as i32);
        let rd_nil = self.dst_reg(dst_slot, 15);
        self.emit(enc::movz(rd_nil, Value::NIL.0 as u16, 0));
        self.finish_slot_write(dst_slot, rd_nil);

        let lbl_done = self.here();
        self.code[br_done] = enc::b_off((lbl_done - br_done) as i32);
    }

    /// Emit monomorphic inline instance slot write with cold fallback for subclasses / errors.
    #[allow(clippy::too_many_arguments)]
    fn emit_instance_slot_set(
        &mut self,
        inst_slot: u16,
        val_slot: u16,
        dst_slot: u16,
        slot_idx: u16,
        expected_cid: u32,
        slot_sym_raw: u32,
        return_pc: u32,
    ) {
        let ra = self.load_slot(inst_slot, 9);
        let cold_id = self.push_cold(ColdStub::HostFallback {
            kind: host_op::SLOT_SET,
            op_arg: u64::from(slot_sym_raw),
            arg0: Some(FallbackArg::Slot(inst_slot)),
            arg1: Some(FallbackArg::Slot(val_slot)),
            arg_base_range: None,
            dst_slot: Some(dst_slot),
            branch_after: None,
            return_pc,
        });
        let fallback_target = BranchTarget::Cold(cold_id);
        let expected_low32 = ((expected_cid & 0x00FF_FFFF) << 8) | 6;
        self.emit(enc::mov_w_reg(10, ra));
        self.emit(enc::movz(11, expected_low32 as u16, 0));
        if expected_low32 > 0xFFFF {
            self.emit(enc::movk(11, (expected_low32 >> 16) as u16, 1));
        }
        self.emit(enc::cmp_w_reg(10, 11));
        self.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
        self.emit(enc::lsr_32(11, ra));
        self.emit(enc::ldr_w_uimm(12, 28, 104)); // ctx.inst_descs_len
        self.emit(enc::cmp_w_reg(11, 12));
        self.emit_branch(BranchKind::Cond(Cond::Hs), fallback_target);
        self.emit(enc::ldr_uimm(14, 28, 96)); // ctx.inst_descs_ptr
        self.emit(enc::add_lsl(14, 14, 11, 4));
        self.emit(enc::ldp_base(12, 13, 14, 0)); // x12 = ptr, x13 = len
        if slot_idx < 4096 {
            self.emit(enc::cmp_imm12(13, slot_idx));
        } else {
            self.emit_mov_imm64(14, u64::from(slot_idx));
            self.emit(enc::cmp_reg(13, 14));
        }
        self.emit_branch(BranchKind::Cond(Cond::Ls), fallback_target);
        let rb = self.load_slot(val_slot, 15);
        if slot_idx < 4096 {
            self.emit(enc::str_uimm(rb, 12, slot_idx * 8));
        } else {
            self.emit_mov_imm64(14, u64::from(slot_idx));
            self.emit(enc::str_x_reg_lsl3(rb, 12, 14));
        }
        self.store_slot(dst_slot, rb);
    }

    /// Emit inline instance class check (`InstanceOfP`), handling exact class match & non-instances inline
    /// and delegating possible subclasses to `host_op::RUCL_INSTANCE_OF_P`.
    fn emit_instance_of_p(&mut self, dst_slot: u16, expected_cid: u32, return_pc: u32) {
        let ra = self.load_slot(dst_slot, 9);
        let cold_id = self.push_cold(ColdStub::HostFallback {
            kind: host_op::RUCL_INSTANCE_OF_P,
            op_arg: u64::from(expected_cid),
            arg0: Some(FallbackArg::Slot(dst_slot)),
            arg1: None,
            arg_base_range: None,
            dst_slot: Some(dst_slot),
            branch_after: None,
            return_pc,
        });
        let fallback_target = BranchTarget::Cold(cold_id);
        self.emit(enc::and_imm_0xf(10, ra));
        self.emit(enc::cmp_imm12(10, 6)); // TAG_INSTANCE
        let br_not_inst = self.here();
        self.emit(0);
        let expected_low32 = ((expected_cid & 0x00FF_FFFF) << 8) | 6;
        self.emit(enc::mov_w_reg(10, ra));
        self.emit(enc::movz(11, expected_low32 as u16, 0));
        if expected_low32 > 0xFFFF {
            self.emit(enc::movk(11, (expected_low32 >> 16) as u16, 1));
        }
        self.emit(enc::cmp_w_reg(10, 11));
        self.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
        let rd_t = self.dst_reg(dst_slot, 11);
        self.emit_mov_imm64(rd_t, Value::T.0);
        self.emit(enc::movk(rd_t, ((Value::T.0 >> 32) & 0xFFFF) as u16, 2));
        self.finish_slot_write(dst_slot, rd_t);
        let br_done = self.here();
        self.emit(0);

        let lbl_nil = self.here();
        self.code[br_not_inst] = enc::b_cond_off(Cond::Ne, (lbl_nil - br_not_inst) as i32);
        let rd_nil = self.dst_reg(dst_slot, 11);
        self.emit(enc::movz(rd_nil, Value::NIL.0 as u16, 0));
        self.finish_slot_write(dst_slot, rd_nil);

        let lbl_done = self.here();
        self.code[br_done] = enc::b_off((lbl_done - br_done) as i32);
    }

    fn emit_char_pred(&mut self, char_slot: u16, dst_slot: u16, pred: CharPredKind, return_pc: u32) {
        let ra = self.load_slot(char_slot, 9);
        let fb_kind = match pred {
            CharPredKind::Digit => host_op::FALLBACK_CHAR_PRED_DIGIT,
            CharPredKind::Alpha => host_op::FALLBACK_CHAR_PRED_ALPHA,
            CharPredKind::Alphanumeric => host_op::FALLBACK_CHAR_PRED_ALNUM,
        };
        let fallback_target = self.push_fallback(
            fb_kind,
            FallbackArg::Slot(char_slot),
            None,
            dst_slot,
            return_pc,
        );
        self.emit(enc::and_imm_0xff(15, ra));
        self.emit(enc::cmp_imm12(15, 0x03));
        self.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
        self.emit(enc::lsr_imm(11, ra, 8)); // w11 = Unicode codepoint

        match pred {
            CharPredKind::Digit => {
                // Branchless ASCII digit-char-p: Fixnum(n) if '0'..'9', else NIL.
                self.emit(enc::subs_imm12(12, 11, 48)); // '0'
                self.emit(enc::cmp_imm12(12, 9));
                self.emit(enc::lsl_imm(12, 12, 3)); // Fixnum(n)
                self.emit(enc::movz(13, Value::NIL.0 as u16, 0));
                let rd = self.dst_reg(dst_slot, 12);
                self.emit(enc::csel(rd, 12, 13, Cond::Ls));
                self.finish_slot_write(dst_slot, rd);
            }
            CharPredKind::Alpha => {
                self.emit(enc::cmp_imm12(11, 127));
                self.emit_branch(BranchKind::Cond(Cond::Hi), fallback_target);
                // Branchless 128-bit bitmask for 'A'..'Z' | 'a'..'z' (lo=0, hi=0x07FF_FFFE_07FF_FFFE).
                self.emit(enc::movz(13, 0xFFFE, 0));
                self.emit(enc::movk(13, 0x07FF, 1));
                self.emit(enc::movk(13, 0xFFFE, 2));
                self.emit(enc::movk(13, 0x07FF, 3));
                self.emit(enc::tst_imm_bit(11, 6));
                self.emit(enc::csel(12, 13, 31, Cond::Ne)); // x31 = xzr when code < 64
                self.emit(enc::lsrv(12, 12, 11));
                self.emit(enc::tst_imm1(12));
                self.emit_select_bool(dst_slot, Cond::Ne);
            }
            CharPredKind::Alphanumeric => {
                self.emit(enc::cmp_imm12(11, 127));
                self.emit_branch(BranchKind::Cond(Cond::Hi), fallback_target);
                // Branchless 128-bit bitmask:
                // lo (0..63):  0x03FF_0000_0000_0000 ('0'..'9')
                // hi (64..127): 0x07FF_FFFE_07FF_FFFE ('A'..'Z' | 'a'..'z')
                self.emit(enc::movz(12, 0x03FF, 3));
                self.emit(enc::movz(13, 0xFFFE, 0));
                self.emit(enc::movk(13, 0x07FF, 1));
                self.emit(enc::movk(13, 0xFFFE, 2));
                self.emit(enc::movk(13, 0x07FF, 3));
                self.emit(enc::tst_imm_bit(11, 6));
                self.emit(enc::csel(12, 13, 12, Cond::Ne));
                self.emit(enc::lsrv(12, 12, 11));
                self.emit(enc::tst_imm1(12));
                self.emit_select_bool(dst_slot, Cond::Ne);
            }
        }
    }

    fn emit_char_case(&mut self, char_slot: u16, dst_slot: u16, up: bool, return_pc: u32) {
        let ra = self.load_slot(char_slot, 9);
        let fb_kind = if up {
            host_op::FALLBACK_CHAR_UPCASE
        } else {
            host_op::FALLBACK_CHAR_DOWNCASE
        };
        let fallback_target = self.push_fallback(
            fb_kind,
            FallbackArg::Slot(char_slot),
            None,
            dst_slot,
            return_pc,
        );
        self.emit(enc::and_imm_0xff(15, ra));
        self.emit(enc::cmp_imm12(15, 0x03));
        self.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);

        let lo_bound = if up { 97 } else { 65 };
        self.emit(enc::lsr_imm(11, ra, 8));
        self.emit(enc::subs_imm12(12, 11, lo_bound));
        self.emit(enc::cmp_imm12(12, 25));
        let br_unchanged = self.here();
        self.emit(0);

        let rd = self.dst_reg(dst_slot, 11);
        self.emit(enc::movz(14, 32 << 8, 0));
        self.emit(if up {
            enc::subs_reg(rd, ra, 14)
        } else {
            enc::adds_reg(rd, ra, 14)
        });
        let br_done = self.here();
        self.emit(0);

        let lbl_unchanged = self.here();
        self.code[br_unchanged] = enc::b_cond_off(Cond::Hi, (lbl_unchanged - br_unchanged) as i32);
        if rd != ra {
            self.emit(enc::mov_reg(rd, ra));
        }

        let lbl_done = self.here();
        self.code[br_done] = enc::b_off((lbl_done - br_done) as i32);
        self.finish_slot_write(dst_slot, rd);
    }

    fn emit_position2(&mut self, item_slot: u16, seq_slot: u16, dst_slot: u16, return_pc: u32) {
        let ra = self.load_slot(item_slot, 9);
        let rb = self.load_slot(seq_slot, 10);
        let fallback_target = self.push_fallback(
            host_op::FALLBACK_POSITION2,
            FallbackArg::Slot(item_slot),
            Some(FallbackArg::Slot(seq_slot)),
            dst_slot,
            return_pc,
        );

        // Guard item is an ASCII Tag::Char; stash target byte in x9.
        self.emit(enc::and_imm_0xff(15, ra));
        self.emit(enc::cmp_imm12(15, 0x03));
        self.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
        self.emit(enc::lsr_imm(9, ra, 8));
        self.emit(enc::cmp_imm12(9, 128));
        self.emit_branch(BranchKind::Cond(Cond::Hs), fallback_target);

        // ShortStr fast path (<= 6 ASCII bytes)
        self.emit(enc::and_imm_0xff(15, rb));
        self.emit(enc::cmp_imm12(15, 0x23));
        let br_not_short = self.here();
        self.emit(0);

        self.emit_mov_imm64(14, 0x8080_8080_8080_0000);
        self.emit(enc::tst_reg(rb, 14));
        self.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
        self.emit(enc::lsr_imm(11, rb, 8));
        self.emit(enc::and_imm_0xff(11, 11));
        self.emit(enc::cmp_imm12(11, 6));
        self.emit_branch(BranchKind::Cond(Cond::Hi), fallback_target);
        self.emit(enc::movz(12, 0, 0));
        self.emit(enc::lsr_imm(13, rb, 16));

        let lbl_short_loop = self.here();
        self.emit(enc::cmp_reg(12, 11));
        let br_short_nf = self.here();
        self.emit(0);
        self.emit(enc::and_imm_0xff(14, 13));
        self.emit(enc::cmp_reg(14, 9));
        let br_short_found = self.here();
        self.emit(0);
        self.emit(enc::lsr_imm(13, 13, 8));
        self.emit(enc::add_x_imm12(12, 12, 1));
        let br_short_back = self.here();
        self.emit(0);
        self.code[br_short_back] = enc::b_off((lbl_short_loop as i32) - (br_short_back as i32));

        // Heap KIND_ASCII_STR (2) or KIND_ASCII_STR_RO (6) fast path (8-byte SWAR scan + byte tail).
        let chk_heap = self.here();
        self.code[br_not_short] = enc::b_cond_off(Cond::Ne, (chk_heap - br_not_short) as i32);
        self.emit_load_vec_desc(rb, fallback_target);
        self.emit(enc::and_w_imm_not4(15, 12));
        self.emit(enc::cmp_w_imm12(15, 2)); // KIND_ASCII_STR (2) or KIND_ASCII_STR_RO (6)
        self.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
        self.emit(enc::movz(12, 0, 0)); // i = 0

        // Broadcast target byte in x9 -> x10 = 0x0101_0101_0101_0101 * byte.
        self.emit_mov_imm64(15, 0x0101_0101_0101_0101);
        self.emit(enc::mul_reg(10, 9, 15));
        self.emit_mov_imm64(16, 0x8080_8080_8080_8080);

        let lbl_swar_loop = self.here();
        self.emit(enc::add_x_imm12(17, 12, 8));
        self.emit(enc::cmp_reg(17, 11)); // i + 8 > len?
        let br_swar_done = self.here();
        self.emit(0);
        self.emit(enc::ldr_x_reg(14, 13, 12)); // 8 bytes
        self.emit(enc::eor_reg(14, 14, 10)); // matching bytes -> 0x00
        self.emit(enc::sub_reg(17, 14, 15)); // x17 = x - 0x0101..
        self.emit(enc::bic_reg(17, 17, 14)); // x17 = (x - 0x0101..) & ~x
        self.emit(enc::and_reg(17, 17, 16)); // x17 = & 0x8080..
        self.emit(enc::cmp_imm12(17, 0));
        let br_swar_hit = self.here();
        self.emit(0);
        self.emit(enc::add_x_imm12(12, 12, 8));
        let br_swar_back = self.here();
        self.emit(0);
        self.code[br_swar_back] = enc::b_off((lbl_swar_loop as i32) - (br_swar_back as i32));

        // SWAR hit: first matching byte index = i + (ctz(x17) >> 3).
        let lbl_swar_hit = self.here();
        self.code[br_swar_hit] = enc::b_cond_off(Cond::Ne, (lbl_swar_hit - br_swar_hit) as i32);
        self.emit(enc::rbit(17, 17));
        self.emit(enc::clz(17, 17));
        self.emit(enc::lsr_imm(17, 17, 3));
        self.emit(enc::add_reg(12, 12, 17));
        let br_swar_found = self.here();
        self.emit(0);

        // Byte tail loop for remaining < 8 bytes.
        let lbl_heap_loop = self.here();
        self.code[br_swar_done] = enc::b_cond_off(Cond::Hi, (lbl_heap_loop - br_swar_done) as i32);
        self.emit(enc::cmp_reg(12, 11));
        let br_heap_nf = self.here();
        self.emit(0);
        self.emit(enc::ldrb_reg(14, 13, 12));
        self.emit(enc::cmp_reg(14, 9));
        let br_heap_found = self.here();
        self.emit(0);
        self.emit(enc::add_x_imm12(12, 12, 1));
        let br_heap_back = self.here();
        self.emit(0);
        self.code[br_heap_back] = enc::b_off((lbl_heap_loop as i32) - (br_heap_back as i32));

        // Found: return fixnum index in x12
        let lbl_found = self.here();
        self.code[br_short_found] = enc::b_cond_off(Cond::Eq, (lbl_found - br_short_found) as i32);
        self.code[br_heap_found] = enc::b_cond_off(Cond::Eq, (lbl_found - br_heap_found) as i32);
        self.code[br_swar_found] = enc::b_off((lbl_found as i32) - (br_swar_found as i32));
        let rd_found = self.dst_reg(dst_slot, 11);
        self.emit(enc::lsl_imm(rd_found, 12, 3));
        self.finish_slot_write(dst_slot, rd_found);
        let br_done = self.here();
        self.emit(0);

        // Not found: return NIL
        let lbl_nf = self.here();
        self.code[br_short_nf] = enc::b_cond_off(Cond::Hs, (lbl_nf - br_short_nf) as i32);
        self.code[br_heap_nf] = enc::b_cond_off(Cond::Hs, (lbl_nf - br_heap_nf) as i32);
        let rd_nf = self.dst_reg(dst_slot, 11);
        self.emit(enc::movz(rd_nf, Value::NIL.0 as u16, 0));
        self.finish_slot_write(dst_slot, rd_nf);

        let lbl_done = self.here();
        self.code[br_done] = enc::b_off((lbl_done - br_done) as i32);
    }

    /// Emit inline `(subseq seq start [end])` returning a `ShortStr` directly in registers for
    /// `<= 6`-byte slices of ASCII `ShortStr` or `KIND_ASCII_STR`, falling back to `host_op::SUBSEQ`.
    fn emit_subseq(
        &mut self,
        seq_slot: u16,
        start_slot: u16,
        end_slot: Option<u16>,
        dst_slot: u16,
        return_pc: u32,
    ) {
        let ra = self.load_slot(seq_slot, 9);
        let rb = self.load_slot(start_slot, 10);
        let argc = if end_slot.is_some() { 3 } else { 2 };
        let cold_id = self.push_cold(ColdStub::HostFallback {
            kind: host_op::SUBSEQ,
            op_arg: 0,
            arg0: None,
            arg1: None,
            arg_base_range: Some((seq_slot, argc)),
            dst_slot: Some(dst_slot),
            branch_after: None,
            return_pc,
        });
        let fallback_target = BranchTarget::Cold(cold_id);

        // `start` must be a non-negative fixnum.
        self.emit(enc::tst_imm7(rb));
        self.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
        self.emit(enc::asr_imm(10, rb, 3));
        self.emit(enc::cmp_imm12(10, 0));
        self.emit_branch(BranchKind::Cond(Cond::Lt), fallback_target);

        // Path A: Heap KIND_ASCII_STR (2) or KIND_ASCII_STR_RO (6) FIRST
        // (zero taken branch on strings > 6 bytes such as HTTP log lines & URL paths).
        self.emit(enc::and_imm_0xf(15, ra));
        self.emit(enc::cmp_imm12(15, 4)); // TAG_VECTOR
        let br_not_vec = self.here();
        self.emit(0);
        self.emit(enc::lsr_32(11, ra));
        self.emit(enc::ldr_uimm(14, 28, 88)); // ctx.vec_descs_ptr
        self.emit(enc::add_lsl(14, 14, 11, 4));
        self.emit(enc::ldp_w_base(11, 12, 14, 8)); // len, kind
        self.emit(enc::ldr_uimm(13, 14, 0)); // ptr
        self.emit(enc::and_w_imm_not4(15, 12));
        self.emit(enc::cmp_w_imm12(15, 2)); // KIND_ASCII_STR or KIND_ASCII_STR_RO
        self.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
        self.emit(enc::movz(9, 0, 0));
        let br_heap_ready = self.here();
        self.emit(0);

        // Path B: ShortStr (<= 6 ASCII bytes)
        let chk_short = self.here();
        self.code[br_not_vec] = enc::b_cond_off(Cond::Ne, (chk_short - br_not_vec) as i32);
        self.emit(enc::and_imm_0xff(15, ra));
        self.emit(enc::cmp_imm12(15, 0x23));
        self.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
        self.emit_mov_imm64(14, 0x8080_8080_8080_0000);
        self.emit(enc::tst_reg(ra, 14));
        self.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
        self.emit(enc::lsr_imm(11, ra, 8));
        self.emit(enc::and_imm_0xff(11, 11));
        self.emit(enc::cmp_imm12(11, 6));
        self.emit_branch(BranchKind::Cond(Cond::Hi), fallback_target);
        self.emit(enc::lsr_imm(13, ra, 16));
        self.emit(enc::movz(9, 1, 0));

        // Clamp start/end against len (x11) and require sub_len <= 6.
        let lbl_clamp = self.here();
        self.code[br_heap_ready] = enc::b_off((lbl_clamp as i32) - (br_heap_ready as i32));
        self.emit(enc::cmp_reg(10, 11));
        self.emit(enc::csel(10, 10, 11, Cond::Ls));
        if let Some(es) = end_slot {
            let rc = self.load_slot(es, 15);
            self.emit(enc::tst_imm7(rc));
            self.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
            self.emit(enc::asr_imm(15, rc, 3));
            self.emit(enc::cmp_imm12(15, 0));
            self.emit_branch(BranchKind::Cond(Cond::Lt), fallback_target);
            self.emit(enc::cmp_reg(15, 11));
            self.emit(enc::csel(15, 15, 11, Cond::Ls));
            self.emit(enc::cmp_reg(15, 10));
            self.emit(enc::csel(15, 15, 10, Cond::Hs));
        } else {
            self.emit(enc::mov_reg(15, 11));
        }
        self.emit(enc::subs_reg(14, 15, 10));
        self.emit(enc::cmp_imm12(14, 6));
        let br_long_slice = self.here();
        self.emit(0);

        self.emit(enc::cmp_imm12(9, 0));
        let br_heap_pack = self.here();
        self.emit(0);

        // ShortStr slice: shift right by start*8, mask to sub_len*8 bits.
        self.emit(enc::lsl_imm(10, 10, 3));
        self.emit(enc::lsrv(13, 13, 10));
        self.emit(enc::movz(12, 0, 0));
        self.emit(enc::cmp_imm12(14, 0));
        let br_short_empty = self.here();
        self.emit(0);
        self.emit(enc::movz(15, 64, 0));
        self.emit(enc::lsl_imm(9, 14, 3));
        self.emit(enc::subs_reg(15, 15, 9));
        self.emit(enc::lslv(12, 13, 15));
        self.emit(enc::lsrv(12, 12, 15));
        let br_short_done = self.here();
        self.emit(0);

        // Heap KIND_ASCII_STR slice: pack 0..sub_len bytes from ptr + start.
        let lbl_heap_pack = self.here();
        self.code[br_heap_pack] = enc::b_cond_off(Cond::Eq, (lbl_heap_pack - br_heap_pack) as i32);
        self.emit(enc::add_lsl(13, 13, 10, 0));
        self.emit(enc::movz(12, 0, 0));
        self.emit(enc::movz(10, 0, 0));
        let lbl_loop = self.here();
        self.emit(enc::cmp_reg(10, 14));
        let br_loop_done = self.here();
        self.emit(0);
        self.emit(enc::ldrb_reg(15, 13, 10));
        self.emit(enc::lsl_imm(9, 10, 3));
        self.emit(enc::lslv(15, 15, 9));
        self.emit(enc::orr_reg(12, 12, 15));
        self.emit(enc::add_x_imm12(10, 10, 1));
        let br_back = self.here();
        self.emit(0);
        self.code[br_back] = enc::b_off((lbl_loop as i32) - (br_back as i32));

        // Assemble ShortStr Value: (packed << 16) | (sub_len << 8) | 0x23
        let lbl_assemble = self.here();
        self.code[br_short_empty] =
            enc::b_cond_off(Cond::Eq, (lbl_assemble - br_short_empty) as i32);
        self.code[br_short_done] = enc::b_off((lbl_assemble as i32) - (br_short_done as i32));
        self.code[br_loop_done] = enc::b_cond_off(Cond::Hs, (lbl_assemble - br_loop_done) as i32);
        let rd = self.dst_reg(dst_slot, 11);
        self.emit(enc::lsl_imm(12, 12, 16));
        self.emit(enc::lsl_imm(14, 14, 8));
        self.emit(enc::movz(rd, 0x23, 0));
        self.emit(enc::orr_reg(rd, rd, 14));
        self.emit(enc::orr_reg(rd, rd, 12));
        self.finish_slot_write(dst_slot, rd);
        let br_done_short_pack = self.here();
        self.emit(0);

        // Zero-FFI inline `StringSlice` allocation for `sub_len > 6` on immutable
        // `KIND_ASCII_STR_RO` (6) parents using `JitRuntimeCtx::str_slice_pool_ptr`.
        let lbl_long_slice = self.here();
        self.code[br_long_slice] =
            enc::b_cond_off(Cond::Hi, (lbl_long_slice - br_long_slice) as i32);
        self.emit(enc::cmp_imm12(9, 0));
        self.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
        self.emit(enc::cmp_w_imm12(12, 6)); // KIND_ASCII_STR_RO
        self.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
        self.emit(enc::ldr_w_uimm(11, 28, 360)); // str_slice_pool_len
        self.emit(enc::cmp_w_imm12(11, 0));
        self.emit_branch(BranchKind::Cond(Cond::Eq), fallback_target);
        self.emit(enc::ldr_w_uimm(15, 28, 364)); // str_slice_log_len
        self.emit(enc::ldr_w_uimm(9, 28, 376)); // str_slice_log_cap
        self.emit(enc::cmp_w_reg(15, 9));
        self.emit_branch(BranchKind::Cond(Cond::Hs), fallback_target);
        // Pop slice_idx from pool.
        self.emit(enc::sub_w_imm12(11, 11, 1));
        self.emit(enc::str_w_uimm(11, 28, 360)); // str_slice_pool_len = new_len
        self.emit(enc::ldr_uimm(9, 28, 352)); // str_slice_pool_ptr
        self.emit(enc::add_lsl(9, 9, 11, 2)); // &pool[new_len]
        self.emit(enc::ldr_w_uimm(11, 9, 0)); // w11 = slice_idx
        // Write JitVecDesc { ptr: x13 + x10, len: w14, kind: 6 }.
        self.emit(enc::ldr_uimm(9, 28, 88)); // vec_descs_ptr
        self.emit(enc::add_lsl(9, 9, 11, 4)); // &vec_descs[slice_idx]
        self.emit(enc::add_lsl(13, 13, 10, 0)); // parent_ptr + start
        self.emit(enc::str_uimm(13, 9, 0));
        self.emit(enc::movz(12, 6, 0)); // KIND_ASCII_STR_RO
        self.emit(enc::stp_w_base(14, 12, 9, 8)); // len, kind
        // Append JitStrSliceEntry { slice_idx: w11, parent_idx: w9, start: w10, len: w14 }.
        let ra_reload = self.load_slot(seq_slot, 9);
        self.emit(enc::lsr_32(9, ra_reload)); // w9 = parent_idx
        self.emit(enc::ldr_uimm(13, 28, 368)); // str_slice_log_ptr
        self.emit(enc::add_lsl(13, 13, 15, 4)); // &log[log_len]
        self.emit(enc::stp_w_base(11, 9, 13, 0)); // slice_idx, parent_idx
        self.emit(enc::stp_w_base(10, 14, 13, 8)); // start, len
        self.emit(enc::add_w_imm12(15, 15, 1));
        self.emit(enc::str_w_uimm(15, 28, 364)); // str_slice_log_len += 1
        // Return Value::from_vector(1, slice_idx) = (x11 << 32) | 0x0104.
        let rd_long = self.dst_reg(dst_slot, 11);
        self.emit(enc::lsl_imm(rd_long, 11, 32));
        self.emit(enc::add_x_imm12(rd_long, rd_long, 0x0104));
        self.finish_slot_write(dst_slot, rd_long);

        let lbl_subseq_done = self.here();
        self.code[br_done_short_pack] = enc::b_off((lbl_subseq_done - br_done_short_pack) as i32);
    }

    /// Emit descriptor load + bounds check for heap `Tag::Vector` held in `ra`.
    /// Clobbers `x11` (`desc.len`), `x12` (`desc.kind`), `x13` (`desc.ptr`), `x14`, `x15`.
    fn emit_neon_f64_dot_loop(
        &mut self,
        acc: u16,
        vec_a: u16,
        vec_b: u16,
        idx: u16,
        limit: u16,
        end_pc: u32,
    ) {
        let mut fb_branches = Vec::new();
        let rb = self.load_slot(idx, 9);
        let rc = self.load_slot(limit, 10);
        self.emit(enc::tst_imm7(rb));
        fb_branches.push(self.here());
        self.emit(0); // b.ne fallback
        self.emit(enc::tst_imm7(rc));
        fb_branches.push(self.here());
        self.emit(0); // b.ne fallback
        self.emit(enc::asr_imm(16, rb, 3)); // x16 = idx_int
        self.emit(enc::asr_imm(17, rc, 3)); // x17 = limit_int
        self.emit(enc::cmp_imm12(16, 0));
        let br_neg_idx = self.here();
        self.emit(0); // b.lt fallback
        self.emit(enc::cmp_reg(16, 17));
        self.emit_branch(BranchKind::Cond(Cond::Ge), BranchTarget::Op(end_pc));

        // x17 = rem = limit_int - idx_int (> 0), x10 = idx_int
        self.emit(enc::subs_reg(17, 17, 16));
        self.emit(enc::mov_reg(10, 16));

        // Guard vec_a is KIND_F64 and limit <= vec_a.len; x16 = ptr_a
        let ra = self.load_slot(vec_a, 9);
        self.emit(enc::and_imm_0xf(15, ra));
        self.emit(enc::cmp_imm12(15, 4));
        fb_branches.push(self.here());
        self.emit(0);
        self.emit(enc::lsr_32(11, ra));
        self.emit(enc::ldr_w_uimm(12, 28, 84));
        self.emit(enc::cmp_reg(11, 12));
        let br_a_len = self.here();
        self.emit(0); // b.hs fallback
        self.emit(enc::ldr_uimm(14, 28, 88));
        self.emit(enc::add_lsl(14, 14, 11, 4));
        self.emit(enc::ldr_w_uimm(11, 14, 8));
        self.emit(enc::ldr_w_uimm(12, 14, 12));
        self.emit(enc::ldr_uimm(13, 14, 0));
        self.emit(enc::cmp_w_imm12(12, 5)); // KIND_F64
        fb_branches.push(self.here());
        self.emit(0);
        self.emit(enc::add_lsl(14, 10, 17, 0)); // limit_int
        self.emit(enc::cmp_reg(14, 11));
        let br_a_oob = self.here();
        self.emit(0); // b.hi fallback
        self.emit(enc::add_lsl(16, 13, 10, 3)); // ptr_a = vec_a.ptr + idx * 8

        // Guard vec_b is KIND_F64 and limit <= vec_b.len; x13 = ptr_b
        let rv_b = self.load_slot(vec_b, 9);
        self.emit(enc::and_imm_0xf(15, rv_b));
        self.emit(enc::cmp_imm12(15, 4));
        fb_branches.push(self.here());
        self.emit(0);
        self.emit(enc::lsr_32(11, rv_b));
        self.emit(enc::ldr_w_uimm(12, 28, 84));
        self.emit(enc::cmp_reg(11, 12));
        let br_b_len = self.here();
        self.emit(0); // b.hs fallback
        self.emit(enc::ldr_uimm(14, 28, 88));
        self.emit(enc::add_lsl(14, 14, 11, 4));
        self.emit(enc::ldr_w_uimm(11, 14, 8));
        self.emit(enc::ldr_w_uimm(12, 14, 12));
        self.emit(enc::ldr_uimm(13, 14, 0));
        self.emit(enc::cmp_w_imm12(12, 5)); // KIND_F64
        fb_branches.push(self.here());
        self.emit(0);
        self.emit(enc::add_lsl(14, 10, 17, 0)); // limit_int
        self.emit(enc::cmp_reg(14, 11));
        let br_b_oob = self.here();
        self.emit(0); // b.hi fallback
        self.emit(enc::add_lsl(13, 13, 10, 3)); // ptr_b = vec_b.ptr + idx * 8

        // Guard acc is DoubleFloat and floats_len < floats_cap
        let r_acc = self.load_slot(acc, 9);
        self.emit(enc::and_imm_0xffff(15, r_acc));
        self.emit(enc::cmp_imm12(15, 0x0007));
        fb_branches.push(self.here());
        self.emit(0);
        self.emit(enc::lsr_32(14, r_acc));
        self.emit(enc::ldr_w_uimm(11, 28, 48)); // floats_len
        self.emit(enc::cmp_w_reg(14, 11));
        let br_acc_idx = self.here();
        self.emit(0); // b.hs fallback
        self.emit(enc::ldr_w_uimm(12, 28, 52)); // floats_cap
        self.emit(enc::cmp_w_reg(11, 12));
        let br_cap = self.here();
        self.emit(0); // b.hs fallback
        self.emit(enc::ldr_uimm(15, 28, 40)); // floats_ptr
        self.emit(enc::add_lsl(15, 15, 14, 3));
        self.emit(enc::ldr_d_uimm(0, 15, 0)); // d0 = acc, v0[1] = 0.0
        self.emit(enc::movi_v_zero(5)); // v5 = [0.0, 0.0]

        // NEON 2x-unrolled loop (4 double-floats per iteration)
        self.emit(enc::cmp_imm12(17, 4));
        let br_skip_neon = self.here();
        self.emit(0); // b.lt tail_check
        let neon_loop = self.here();
        self.emit(enc::ldr_q_post(1, 16, 16));
        self.emit(enc::ldr_q_post(2, 13, 16));
        self.emit(enc::ldr_q_post(3, 16, 16));
        self.emit(enc::ldr_q_post(4, 13, 16));
        self.emit(enc::fmla_2d(0, 1, 2));
        self.emit(enc::fmla_2d(5, 3, 4));
        self.emit(enc::sub_x_imm12(17, 17, 4));
        self.emit(enc::cmp_imm12(17, 4));
        self.emit(enc::b_cond_off(Cond::Ge, (neon_loop - self.here()) as i32));
        self.emit(enc::fadd_2d(0, 0, 5));
        self.emit(enc::faddp_d(0, 0));

        // Scalar tail
        let tail_check = self.here();
        self.code[br_skip_neon] =
            enc::b_cond_off(Cond::Lt, (tail_check - br_skip_neon) as i32);
        self.emit(enc::cmp_imm12(17, 0));
        let br_skip_tail = self.here();
        self.emit(0); // b.le done_loop
        let tail_loop = self.here();
        self.emit(enc::ldr_d_post(1, 16, 8));
        self.emit(enc::ldr_d_post(2, 13, 8));
        self.emit(enc::fmadd_d(0, 1, 2, 0));
        self.emit(enc::sub_x_imm12(17, 17, 1));
        self.emit(enc::cmp_imm12(17, 0));
        self.emit(enc::b_cond_off(Cond::Gt, (tail_loop - self.here()) as i32));

        // Box d0 once into acc, set idx = limit, and exit loop!
        let done_loop = self.here();
        self.code[br_skip_tail] =
            enc::b_cond_off(Cond::Le, (done_loop - br_skip_tail) as i32);
        self.emit(enc::ldr_w_uimm(11, 28, 48)); // floats_len
        self.emit(enc::ldr_uimm(13, 28, 40)); // floats_ptr
        self.emit(enc::add_lsl(15, 13, 11, 3));
        self.emit(enc::str_d_uimm(0, 15, 0));
        self.emit(enc::add_w_imm12(12, 11, 1));
        self.emit(enc::str_w_uimm(12, 28, 48));
        self.emit(enc::lsl_32(11, 11));
        self.emit(enc::add_x_imm12(11, 11, 0x0007));
        self.store_slot(acc, 11);
        let lim_val = self.load_slot(limit, 10);
        self.store_slot(idx, lim_val);
        self.emit_branch(BranchKind::UncondB, BranchTarget::Op(end_pc));

        // Fallback patches -> fall through to normal loop
        let fb_target = self.here();
        for br in fb_branches {
            self.code[br] = enc::b_cond_off(Cond::Ne, (fb_target - br) as i32);
        }
        self.code[br_neg_idx] = enc::b_cond_off(Cond::Lt, (fb_target - br_neg_idx) as i32);
        for br in [br_a_len, br_b_len, br_acc_idx, br_cap] {
            self.code[br] = enc::b_cond_off(Cond::Hs, (fb_target - br) as i32);
        }
        for br in [br_a_oob, br_b_oob] {
            self.code[br] = enc::b_cond_off(Cond::Hi, (fb_target - br) as i32);
        }
    }

    /// Hoisted SimpleVector stride-fill fast loop (`for j = j0; j <= n (or < n); j += step: v[j] = val`).
    /// Hoists `vec_descs[v_idx]` `(data_ptr, len)` + bounds check once before the loop, reducing the
    /// hot inner loop to 4 ARM64 instructions (`str`, `add`, `cmp`, `b.le/lt`). Falls through on guard miss.
    #[allow(clippy::too_many_arguments)]
    fn emit_vec_stride_fill_fast_loop(
        &mut self,
        vec_slot: u16,
        idx_slot: u16,
        lim_slot: u16,
        step_slot: u16,
        fill_val: Value,
        cmp: JitCmp,
        end_pc: u32,
    ) {
        let mut fb_ne = Vec::new();
        let mut fb_hs = Vec::new();
        let mut fb_hi = Vec::new();

        // Copy idx -> x9, lim -> x10, step -> x16, vec -> x17
        let r_j_src = self.load_slot(idx_slot, 9);
        if r_j_src != 9 {
            self.emit(enc::mov_reg(9, r_j_src));
        }
        let r_n_src = self.load_slot(lim_slot, 10);
        if r_n_src != 10 {
            self.emit(enc::mov_reg(10, r_n_src));
        }
        let r_s_src = self.load_slot(step_slot, 16);
        if r_s_src != 16 {
            self.emit(enc::mov_reg(16, r_s_src));
        }
        let r_v = self.load_slot(vec_slot, 17);

        // Fixnum tag checks on j, n, step: ((j | n | step) & 7) == 0
        self.emit(enc::orr_reg(15, 9, 10));
        self.emit(enc::orr_reg(15, 15, 16));
        self.emit(enc::tst_imm7(15));
        fb_ne.push(self.here());
        self.emit(0);

        // Require j >= 0 and step > 0
        self.emit(enc::cmp_imm12(9, 0));
        let br_neg_j = self.here();
        self.emit(0); // b.lt fallback
        self.emit(enc::cmp_imm12(16, 0));
        let br_nonpos_step = self.here();
        self.emit(0); // b.le fallback

        // Check vec is TAG_VECTOR & KIND_GENERAL (1); load x13 = data_ptr, x11 = len
        self.emit(enc::and_imm_0xf(15, r_v));
        self.emit(enc::cmp_imm12(15, 4));
        fb_ne.push(self.here());
        self.emit(0);
        self.emit(enc::lsr_32(11, r_v));
        self.emit(enc::ldr_uimm(14, 28, 88)); // vec_descs_ptr
        self.emit(enc::add_lsl(14, 14, 11, 4));
        self.emit(enc::ldr_uimm(13, 14, 0)); // data_ptr
        self.emit(enc::ldp_w_base(11, 12, 14, 8)); // w11 = len, w12 = kind
        self.emit(enc::cmp_w_imm12(12, 1)); // KIND_GENERAL
        fb_ne.push(self.here());
        self.emit(0);

        // x12 = len << 3 (byte limit = tagged fixnum len)
        self.emit(enc::lsl_imm(12, 11, 3));
        // Require n within bounds (Le: 0 <= n < len; Lt: 0 <= n <= len) and step <= len (prevents fixnum overflow!)
        self.emit(enc::cmp_reg(10, 12));
        if matches!(cmp, JitCmp::Le) {
            fb_hs.push(self.here());
        } else {
            fb_hi.push(self.here());
        }
        self.emit(0);
        self.emit(enc::cmp_reg(16, 12));
        fb_hi.push(self.here());
        self.emit(0);

        // Initial exit check: if !(j <= n) (or !(j < n)), jump straight to end_pc!
        self.emit(enc::cmp_reg(9, 10));
        self.emit_branch(
            BranchKind::Cond(cmp.to_inverted_cond()),
            BranchTarget::Op(end_pc),
        );

        // Load fill_val once into x14
        self.emit_mov_imm64(14, fill_val.0);

        // 2x-unrolled hot inner loop: v[j] = val; v[j+step] = val; j += 2*step
        // Only enter unrolled loop when `j + step <= n` (Le) or `j + step < n` (Lt).
        self.emit(enc::subs_reg(15, 10, 16)); // x15 = n - step
        self.emit(enc::cmp_reg(9, 15));
        let br_skip_unroll = self.here();
        self.emit(0);
        let loop2 = self.here();
        self.emit(enc::str_x_reg(14, 13, 9));
        self.emit(enc::add_lsl(9, 9, 16, 0));
        self.emit(enc::str_x_reg(14, 13, 9));
        self.emit(enc::add_lsl(9, 9, 16, 0));
        self.emit(enc::cmp_reg(9, 15));
        self.emit(enc::b_cond_off(
            cmp.to_cond(),
            loop2.wrapping_sub(self.here()) as i32,
        ));

        // Scalar tail (0 or 1 remaining iteration)
        let tail_lbl = self.here();
        self.code[br_skip_unroll] =
            enc::b_cond_off(cmp.to_inverted_cond(), (tail_lbl - br_skip_unroll) as i32);
        self.emit(enc::cmp_reg(9, 10));
        let br_tail_done = self.here();
        self.emit(0);
        self.emit(enc::str_x_reg(14, 13, 9));
        self.emit(enc::add_lsl(9, 9, 16, 0));
        let exit_lbl = self.here();
        self.code[br_tail_done] =
            enc::b_cond_off(cmp.to_inverted_cond(), (exit_lbl - br_tail_done) as i32);

        // Sync j back to slot and jump to end_pc!
        self.store_slot(idx_slot, 9);
        self.clear_mv_if_needed();
        self.emit_branch(BranchKind::UncondB, BranchTarget::Op(end_pc));

        // Guard miss -> fall through to general loop
        let fb_target = self.here();
        for br in fb_ne {
            self.code[br] = enc::b_cond_off(Cond::Ne, (fb_target - br) as i32);
        }
        for br in fb_hs {
            self.code[br] = enc::b_cond_off(Cond::Hs, (fb_target - br) as i32);
        }
        for br in fb_hi {
            self.code[br] = enc::b_cond_off(Cond::Hi, (fb_target - br) as i32);
        }
        self.code[br_neg_j] = enc::b_cond_off(Cond::Lt, (fb_target - br_neg_j) as i32);
        self.code[br_nonpos_step] = enc::b_cond_off(Cond::Le, (fb_target - br_nonpos_step) as i32);
    }

    /// Hoisted SimpleVector fixnum sum loop (`for i = i0; i < lim; i += 1: cnt += v[i]`).
    /// Hoists `vec_descs[v_idx]` `(data_ptr, len)` + bounds check once before the loop.
    fn emit_vec_sum_fast_loop(
        &mut self,
        cnt_slot: u16,
        vec_slot: u16,
        idx_slot: u16,
        lim_slot: u16,
        end_pc: u32,
    ) {
        let mut fb_ne = Vec::new();
        let mut fb_hs = Vec::new();
        let mut fb_hi = Vec::new();

        let r_cnt_src = self.load_slot(cnt_slot, 7);
        if r_cnt_src != 7 {
            self.emit(enc::mov_reg(7, r_cnt_src));
        }
        let r_i_src = self.load_slot(idx_slot, 9);
        if r_i_src != 9 {
            self.emit(enc::mov_reg(9, r_i_src));
        }
        let r_lim_src = self.load_slot(lim_slot, 17);
        if r_lim_src != 17 {
            self.emit(enc::mov_reg(17, r_lim_src));
        }
        let r_v = self.load_slot(vec_slot, 10);

        // Fixnum tag checks on cnt, i, lim
        self.emit(enc::orr_reg(15, 7, 9));
        self.emit(enc::orr_reg(15, 15, 17));
        self.emit(enc::tst_imm7(15));
        fb_ne.push(self.here());
        self.emit(0);

        // Require i >= 0
        self.emit(enc::cmp_imm12(9, 0));
        let br_neg_i = self.here();
        self.emit(0);

        // Check vec is TAG_VECTOR & KIND_GENERAL (1); load x13 = data_ptr, x11 = len
        self.emit(enc::and_imm_0xf(15, r_v));
        self.emit(enc::cmp_imm12(15, 4));
        fb_ne.push(self.here());
        self.emit(0);
        self.emit(enc::lsr_32(11, r_v));
        self.emit(enc::ldr_w_uimm(12, 28, 84));
        self.emit(enc::cmp_reg(11, 12));
        fb_hs.push(self.here());
        self.emit(0);
        self.emit(enc::ldr_uimm(14, 28, 88));
        self.emit(enc::add_lsl(14, 14, 11, 4));
        self.emit(enc::ldr_uimm(13, 14, 0));
        self.emit(enc::ldp_w_base(11, 12, 14, 8));
        self.emit(enc::cmp_w_imm12(12, 1));
        fb_ne.push(self.here());
        self.emit(0);

        // Require 0 <= lim <= len (x12 = len << 3)
        self.emit(enc::lsl_imm(12, 11, 3));
        self.emit(enc::cmp_reg(17, 12));
        fb_hi.push(self.here());
        self.emit(0);

        // Hot sum loop
        let loop_head = self.here();
        self.emit(enc::cmp_reg(9, 17));
        let br_done = self.here();
        self.emit(0); // b.ge exit_done
        self.emit(enc::ldr_x_reg(10, 13, 9));
        self.emit(enc::tst_imm7(10));
        let br_not_fix = self.here();
        self.emit(0); // b.ne sync_fallback
        self.emit(enc::adds_reg(16, 7, 10));
        let br_ovf = self.here();
        self.emit(0); // b.vs sync_fallback
        self.emit(enc::mov_reg(7, 16));
        self.emit(enc::add_x_imm12(9, 9, 8));
        self.emit(enc::b_off(loop_head.wrapping_sub(self.here()) as i32));

        let exit_done = self.here();
        self.code[br_done] = enc::b_cond_off(Cond::Ge, (exit_done - br_done) as i32);
        self.store_slot(cnt_slot, 7);
        self.store_slot(idx_slot, 9);
        self.clear_mv_if_needed();
        self.emit_branch(BranchKind::UncondB, BranchTarget::Op(end_pc));

        // Mid-loop fallback: sync cnt & i back to slots and fall through to general loop
        let sync_fb = self.here();
        self.code[br_not_fix] = enc::b_cond_off(Cond::Ne, (sync_fb - br_not_fix) as i32);
        self.code[br_ovf] = enc::b_cond_off(Cond::Vs, (sync_fb - br_ovf) as i32);
        self.store_slot(cnt_slot, 7);
        self.store_slot(idx_slot, 9);

        let fb_target = self.here();
        for br in fb_ne {
            self.code[br] = enc::b_cond_off(Cond::Ne, (fb_target - br) as i32);
        }
        for br in fb_hs {
            self.code[br] = enc::b_cond_off(Cond::Hs, (fb_target - br) as i32);
        }
        for br in fb_hi {
            self.code[br] = enc::b_cond_off(Cond::Hi, (fb_target - br) as i32);
        }
        self.code[br_neg_i] = enc::b_cond_off(Cond::Lt, (fb_target - br_neg_i) as i32);
    }

    /// 4x-unrolled modular fixnum accumulation loop:
    /// `dotimes (i lim) (setq acc (logand (+ acc i c) mask))` where `mask = (1 << k) - 1`.
    /// Because `(a + b) & ((1<<k)-1)` is a ring homomorphism over Z / 2^k Z, we hoist the
    /// bitmask out of the inner loop and accumulate 4 iterations per cycle (`4*i + 4*c + 6`),
    /// then drain 0..3 tail iterations and apply `& mask` once at loop exit (100% bit-exact!).
    fn emit_fixnum_mod_add_fast_loop(
        &mut self,
        acc_slot: u16,
        idx_slot: u16,
        lim_slot: u16,
        c_val: i64,
        mask_val: i64,
        end_pc: u32,
    ) {
        let r_acc = self.load_slot(acc_slot, 12);
        if r_acc != 12 {
            self.emit(enc::mov_reg(12, r_acc));
        }
        let r_i = self.load_slot(idx_slot, 9);
        if r_i != 9 {
            self.emit(enc::mov_reg(9, r_i));
        }
        let r_lim = self.load_slot(lim_slot, 10);
        if r_lim != 10 {
            self.emit(enc::mov_reg(10, r_lim));
        }
        // Guard all three are fixnums: ((x9 | x10 | x12) & 7) == 0
        self.emit(enc::orr_reg(11, 9, 10));
        self.emit(enc::orr_reg(11, 11, 12));
        self.emit(enc::tst_imm7(11));
        let br_fallback = self.here();
        self.emit(0); // b.ne fallback

        // If i >= lim, jump straight to end_pc
        self.emit(enc::cmp_reg(9, 10));
        self.emit_branch(BranchKind::Cond(Cond::Ge), BranchTarget::Op(end_pc));

        // Untag: x9 = i, x10 = lim, x11 = count = lim - i > 0, x12 = acc
        self.emit(enc::asr_imm(9, 9, 3));
        self.emit(enc::asr_imm(10, 10, 3));
        self.emit(enc::subs_reg(11, 10, 9));
        self.emit(enc::asr_imm(12, 12, 3));

        // x13 = 4*i + (4*c + 6)
        self.emit(enc::lsl_imm(13, 9, 2));
        let quad_bias = c_val.wrapping_mul(4).wrapping_add(6);
        self.emit_mov_imm64(14, quad_bias as u64);
        self.emit(enc::adds_reg(13, 13, 14));

        // 4x-unrolled modular loop: 4 instructions = 16 bytes, 1 cycle per 4 iterations!
        self.emit(enc::subs_x_imm12(11, 11, 4));
        let br_skip_4 = self.here();
        self.emit(0); // b.lt tail_restore
        while self.here() & 3 != 0 {
            self.emit(enc::nop());
        }
        let loop4 = self.here();
        self.emit(enc::adds_reg(12, 12, 13)); // acc += 4*i + 4*c + 6
        self.emit(enc::add_x_imm12(13, 13, 16)); // next 4 iterations
        self.emit(enc::subs_x_imm12(11, 11, 4));
        self.emit(enc::b_cond_off(
            Cond::Ge,
            loop4.wrapping_sub(self.here()) as i32,
        ));

        // Restore remaining count (0..3) and starting index x9 = lim - rem
        let tail_restore = self.here();
        self.code[br_skip_4] = enc::b_cond_off(Cond::Lt, (tail_restore - br_skip_4) as i32);
        self.emit(enc::add_x_imm12(11, 11, 4));
        let br_done_tail = self.here();
        self.emit(0); // cbz x11, done_tail
        self.emit(enc::subs_reg(9, 10, 11));
        self.emit_mov_imm64(14, c_val as u64);
        let tail_loop = self.here();
        self.emit(enc::adds_reg(12, 12, 9));
        self.emit(enc::adds_reg(12, 12, 14));
        self.emit(enc::add_x_imm12(9, 9, 1));
        self.emit(enc::subs_x_imm12(11, 11, 1));
        self.emit(enc::b_cond_off(
            Cond::Ne,
            tail_loop.wrapping_sub(self.here()) as i32,
        ));

        let done_tail = self.here();
        self.code[br_done_tail] = enc::cbz(11, (done_tail - br_done_tail) as i32);

        // Apply bitmask once at loop exit and re-tag acc & i = lim!
        self.emit_mov_imm64(14, mask_val as u64);
        self.emit(enc::and_reg(12, 12, 14));
        self.emit(enc::lsl_imm(12, 12, 3));
        self.emit(enc::lsl_imm(10, 10, 3));
        self.store_slot(acc_slot, 12);
        self.store_slot(idx_slot, 10);
        self.emit_branch(BranchKind::UncondB, BranchTarget::Op(end_pc));

        let fallback = self.here();
        self.code[br_fallback] = enc::b_cond_off(Cond::Ne, (fallback - br_fallback) as i32);
    }

    /// Hoisted 2x-unrolled branchless `LDP` SimpleVector count-equal loop:
    /// `for i = i0; i < lim; i += 1: when (= (svref v i) target_fixnum) (incf cnt)`.
    #[allow(clippy::too_many_arguments)]
    fn emit_vec_count_eq_fast_loop(
        &mut self,
        cnt_slot: u16,
        vec_slot: u16,
        idx_slot: u16,
        lim_slot: u16,
        target_val: Value,
        end_pc: u32,
    ) {
        let mut fb_ne = Vec::new();
        let mut fb_hs = Vec::new();
        let mut fb_hi = Vec::new();

        let r_cnt_src = self.load_slot(cnt_slot, 7);
        if r_cnt_src != 7 {
            self.emit(enc::mov_reg(7, r_cnt_src));
        }
        let r_i_src = self.load_slot(idx_slot, 9);
        if r_i_src != 9 {
            self.emit(enc::mov_reg(9, r_i_src));
        }
        let r_lim_src = self.load_slot(lim_slot, 17);
        if r_lim_src != 17 {
            self.emit(enc::mov_reg(17, r_lim_src));
        }
        let r_v = self.load_slot(vec_slot, 10);

        // Fixnum tag checks on cnt, i, lim
        self.emit(enc::orr_reg(15, 7, 9));
        self.emit(enc::orr_reg(15, 15, 17));
        self.emit(enc::tst_imm7(15));
        fb_ne.push(self.here());
        self.emit(0);

        // Require i >= 0 and cnt >= 0 and cnt <= 2^50 (prevents fixnum overflow during count!)
        self.emit(enc::cmp_imm12(9, 0));
        let br_neg_i = self.here();
        self.emit(0);
        self.emit(enc::lsr_imm(15, 7, 50));
        self.emit(enc::cmp_imm12(15, 0));
        fb_ne.push(self.here());
        self.emit(0);

        // Check vec is TAG_VECTOR & KIND_GENERAL (1); load x13 = data_ptr, x11 = len
        self.emit(enc::and_imm_0xf(15, r_v));
        self.emit(enc::cmp_imm12(15, 4));
        fb_ne.push(self.here());
        self.emit(0);
        self.emit(enc::lsr_32(11, r_v));
        self.emit(enc::ldr_w_uimm(12, 28, 84));
        self.emit(enc::cmp_reg(11, 12));
        fb_hs.push(self.here());
        self.emit(0);
        self.emit(enc::ldr_uimm(14, 28, 88));
        self.emit(enc::add_lsl(14, 14, 11, 4));
        self.emit(enc::ldr_uimm(13, 14, 0));
        self.emit(enc::ldp_w_base(11, 12, 14, 8));
        self.emit(enc::cmp_w_imm12(12, 1));
        fb_ne.push(self.here());
        self.emit(0);

        // Require 0 <= lim <= len (x12 = len << 3)
        self.emit(enc::lsl_imm(12, 11, 3));
        self.emit(enc::cmp_reg(17, 12));
        fb_hi.push(self.here());
        self.emit(0);

        self.emit_mov_imm64(14, target_val.0);

        // 2x-unrolled branchless LDP loop while `i + 1 < lim` (`x9 < x12`, where `x12 = lim - 8`)
        self.emit(enc::sub_x_imm12(12, 17, 8));
        self.emit(enc::cmp_reg(9, 12));
        let br_skip_2x = self.here();
        self.emit(0); // b.ge tail_check
        let loop2 = self.here();
        self.emit(enc::add_lsl(6, 13, 9, 0)); // x6 = data_ptr + i*8
        self.emit(enc::ldp_base(10, 11, 6, 0)); // load v[i], v[i+1] in 1 LDP!
        self.emit(enc::orr_reg(15, 10, 11));
        self.emit(enc::tst_imm7(15));
        let br_nf_2x = self.here();
        self.emit(0); // b.ne sync_fb
        self.emit(enc::cmp_reg(10, 14));
        self.emit(enc::cset(15, Cond::Eq));
        self.emit(enc::cmp_reg(11, 14));
        self.emit(enc::cset(16, Cond::Eq));
        self.emit(enc::add_lsl(15, 15, 16, 0));
        self.emit(enc::add_lsl(7, 7, 15, 3)); // cnt += (eq0 + eq1) << 3
        self.emit(enc::add_x_imm12(9, 9, 16));
        self.emit(enc::cmp_reg(9, 12));
        self.emit(enc::b_cond_off(
            Cond::Lt,
            loop2.wrapping_sub(self.here()) as i32,
        ));

        // Scalar tail (0 or 1 element)
        let tail_chk = self.here();
        self.code[br_skip_2x] = enc::b_cond_off(Cond::Ge, (tail_chk - br_skip_2x) as i32);
        self.emit(enc::cmp_reg(9, 17));
        let br_done = self.here();
        self.emit(0);
        self.emit(enc::ldr_x_reg(10, 13, 9));
        self.emit(enc::tst_imm7(10));
        let br_nf_tail = self.here();
        self.emit(0);
        self.emit(enc::cmp_reg(10, 14));
        self.emit(enc::cset(15, Cond::Eq));
        self.emit(enc::add_lsl(7, 7, 15, 3));
        self.emit(enc::add_x_imm12(9, 9, 8));

        let done_lbl = self.here();
        self.code[br_done] = enc::b_cond_off(Cond::Ge, (done_lbl - br_done) as i32);
        self.store_slot(cnt_slot, 7);
        self.store_slot(idx_slot, 9);
        self.clear_mv_if_needed();
        self.emit_branch(BranchKind::UncondB, BranchTarget::Op(end_pc));

        let sync_fb = self.here();
        self.code[br_nf_2x] = enc::b_cond_off(Cond::Ne, (sync_fb - br_nf_2x) as i32);
        self.code[br_nf_tail] = enc::b_cond_off(Cond::Ne, (sync_fb - br_nf_tail) as i32);
        self.store_slot(cnt_slot, 7);
        self.store_slot(idx_slot, 9);

        let fb_target = self.here();
        for br in fb_ne {
            self.code[br] = enc::b_cond_off(Cond::Ne, (fb_target - br) as i32);
        }
        for br in fb_hs {
            self.code[br] = enc::b_cond_off(Cond::Hs, (fb_target - br) as i32);
        }
        for br in fb_hi {
            self.code[br] = enc::b_cond_off(Cond::Hi, (fb_target - br) as i32);
        }
        self.code[br_neg_i] = enc::b_cond_off(Cond::Lt, (fb_target - br_neg_i) as i32);
    }

    /// 2x-unrolled inverted exact-IEEE-754 alternating-step `f64` accumulate loop:
    /// `for i = i0; i < n; i += 1: acc = acc + (c_base + (if (zerop (logand i 1)) step (- step)))`.
    /// Precomputes `d0 = c_base + step`, `d1 = c_base - step` once before the loop and runs a
    /// 5-instruction 2x-unrolled loop (`fadd; fadd; add; cmp; b.lt`) in bit-exact IEEE-754 order.
    #[allow(clippy::too_many_arguments)]
    fn emit_f64_alt_step_fast_loop(
        &mut self,
        idx_slot: u16,
        lim_slot: u16,
        d_acc: u8,
        d_step: u8,
        c_base_val: Value,
        float_pool: &[f64],
        end_pc: u32,
    ) {
        let r_i_src = self.load_slot(idx_slot, 9);
        if r_i_src != 9 {
            self.emit(enc::mov_reg(9, r_i_src));
        }
        let r_n_src = self.load_slot(lim_slot, 10);
        if r_n_src != 10 {
            self.emit(enc::mov_reg(10, r_n_src));
        }

        // Fixnum tag checks on i and n once before entering loop
        self.emit(enc::orr_reg(15, 9, 10));
        self.emit(enc::tst_imm7(15));
        let br_not_fix = self.here();
        self.emit(0);

        // Require n <= 2^59 (so n + 16 never overflows fixnum)
        self.emit(enc::cmp_reg(9, 10));
        self.emit_branch(BranchKind::Cond(Cond::Ge), BranchTarget::Op(end_pc));
        self.emit(enc::asr_imm(15, 10, 60));
        self.emit(enc::cmp_imm12(15, 0));
        let br_huge_n = self.here();
        self.emit(0);

        // Precompute d0 = c_base + step (even i), d1 = c_base - step (odd i) once!
        self.emit_load_f64_const_to_dreg(c_base_val, 2, float_pool);
        self.emit(enc::fadd_d(0, 2, d_step));
        self.emit(enc::fsub_d(1, 2, d_step));

        // If starting i is odd (bit 3 set), execute 1 odd step so i becomes even
        let br_even_start = self.here();
        self.emit(0); // tbz x9, #3, even_start
        self.emit(enc::fadd_d(d_acc, d_acc, 1));
        self.emit(enc::add_x_imm12(9, 9, 8));

        let even_start = self.here();
        self.code[br_even_start] = enc::tbz(9, 3, (even_start - br_even_start) as i32);

        // Runtime-guarded Exact IEEE-754 Fast Path to 4-way NEON `FADD.2D`:
        // Preconditions common to both guards: `acc == +0.0` and `count = (n - i) < 2^28`.
        // Guard A (Exact Dyadic Mantissas): both `d0` and `d1` have >= 38 trailing zero mantissa
        //   bits and `exp in [1020, 1026]` -> every partial sum has 0 rounding error.
        // Guard B (Binade-Induction Theorem): `s = fl(d0 + d1)` is a positive power of 2 with
        //   `0 < d0, d1 < s`, 4 sequential warmup pairs yield `acc_4 == 4*s`, and for every
        //   binade `p = 2..floor(log2(pairs-1))` both endpoints `k_lo = 2^p` and
        //   `k_hi = min(2^(p+1)-1, pairs-1)` satisfy `fl(fl(k*s + d0) + d1) == (k+1)*s`.
        //   Because `p < 28 < 52`, `s` is a multiple of `2^25 * ulp(2^p * s)`, so every `k`
        //   inside binade `p` has the exact same rounding bits as `k_lo` (and `k_hi` checks
        //   the binade transition), proving `acc_k == k*s` bit-for-bit for ALL `k in 4..pairs`!
        self.emit(enc::fmov_x_from_d(14, d_acc));
        let br_seq_acc = self.here();
        self.emit(0); // cbnz x14, seq_loop
        self.emit(enc::subs_reg(15, 10, 9)); // x15 = (n - i) << 3
        self.emit(enc::lsr_imm(15, 15, 31)); // count >= 2^28?
        let br_seq_cnt = self.here();
        self.emit(0); // cbnz x15, seq_loop

        // Guard A: Exact Dyadic Mantissas -> jump directly to neon_entry; otherwise try Guard B
        self.emit(enc::fmov_x_from_d(12, 0)); // d0 bits
        self.emit(enc::fmov_x_from_d(13, 1)); // d1 bits
        self.emit(enc::orr_reg(15, 12, 13));
        self.emit(enc::lsl_imm(15, 15, 26)); // lower 38 bits must be 0
        let br_try_b_frac = self.here();
        self.emit(0); // cbnz x15, binade_check
        self.emit(enc::lsr_imm(15, 12, 52));
        self.emit(enc::and_imm_0x7ff(15, 15));
        self.emit(enc::sub_x_imm12(15, 15, 1020));
        self.emit(enc::cmp_imm12(15, 6));
        let br_try_b_e0 = self.here();
        self.emit(0); // b.hi binade_check
        self.emit(enc::lsr_imm(15, 13, 52));
        self.emit(enc::and_imm_0x7ff(15, 15));
        self.emit(enc::sub_x_imm12(15, 15, 1020));
        self.emit(enc::cmp_imm12(15, 6));
        let br_try_b_e1 = self.here();
        self.emit(0); // b.hi binade_check
        let br_dyadic_ok = self.here();
        self.emit(0); // b neon_entry

        // Guard B: O(log pairs) Binade-Induction Exactness Proof
        let binade_check = self.here();
        self.code[br_try_b_frac] = enc::cbnz(15, (binade_check - br_try_b_frac) as i32);
        self.code[br_try_b_e0] = enc::b_cond_off(Cond::Hi, (binade_check - br_try_b_e0) as i32);
        self.code[br_try_b_e1] = enc::b_cond_off(Cond::Hi, (binade_check - br_try_b_e1) as i32);
        let mut br_binade_fail: Vec<(usize, Cond)> = Vec::new();
        let mut br_binade_cbnz: Vec<(usize, u8)> = Vec::new();

        // Need pairs >= 16 so warmup (4) + at least 1 NEON chunk (8) is worthwhile
        self.emit(enc::subs_reg(11, 10, 9));
        self.emit(enc::asr_imm(11, 11, 4)); // x11 = pairs = (n - i) / 2
        self.emit(enc::cmp_imm12(11, 16));
        br_binade_fail.push((self.here(), Cond::Lo));
        self.emit(0);

        // s = fl(d0 + d1) must be positive finite exact power of 2 with exp in [823, 1223]
        self.emit(enc::fadd_d(2, 0, 1)); // d2 = s
        self.emit(enc::fmov_x_from_d(12, 2));
        self.emit(enc::lsl_imm(15, 12, 12)); // mantissa bits must be 0
        br_binade_cbnz.push((self.here(), 15));
        self.emit(0);
        self.emit(enc::lsr_imm(15, 12, 52)); // sign|exp; sign=1 => >= 2048 => fails cmp 400
        self.emit(enc::sub_x_imm12(15, 15, 823));
        self.emit(enc::cmp_imm12(15, 400));
        br_binade_fail.push((self.here(), Cond::Hi));
        self.emit(0);

        // Require 0.0 < d0 < s and 0.0 < d1 < s (NaN rejected by both B.LE and B.HS!)
        self.emit(enc::fcmp_d_zero(0));
        br_binade_fail.push((self.here(), Cond::Le));
        self.emit(0);
        self.emit(enc::fcmp_d(0, 2));
        br_binade_fail.push((self.here(), Cond::Hs));
        self.emit(0);
        self.emit(enc::fcmp_d_zero(1));
        br_binade_fail.push((self.here(), Cond::Le));
        self.emit(0);
        self.emit(enc::fcmp_d(1, 2));
        br_binade_fail.push((self.here(), Cond::Hs));
        self.emit(0);

        // Execute 4 exact sequential warmup pairs directly into d_acc and advance i += 8 (+64 tagged)
        for _ in 0..4 {
            self.emit(enc::fadd_d(d_acc, d_acc, 0));
            self.emit(enc::fadd_d(d_acc, d_acc, 1));
        }
        self.emit(enc::add_x_imm12(9, 9, 64));

        // Verify bit-exact acc_4 == 4.0 * s (if not, seq_loop seamlessly finishes from i+8!)
        self.emit(enc::fadd_d(4, 2, 2)); // 2*s
        self.emit(enc::fadd_d(4, 4, 4)); // 4*s
        self.emit(enc::fmov_x_from_d(14, d_acc));
        self.emit(enc::fmov_x_from_d(15, 4));
        self.emit(enc::cmp_reg(14, 15));
        br_binade_fail.push((self.here(), Cond::Ne));
        self.emit(0);

        // Verify binade endpoints k_lo = 2^p and k_hi = min(2^(p+1)-1, pairs-1) for p >= 2
        self.emit(enc::movz(12, 4, 0)); // k_lo = 4
        self.emit(enc::sub_x_imm12(13, 11, 1)); // max_k = pairs - 1
        let binade_loop = self.here();
        // Check k_lo
        self.emit(enc::scvtf_d_from_x(4, 12));
        self.emit(enc::fmul_d(4, 4, 2)); // d4 = k_lo * s
        self.emit(enc::fadd_d(5, 4, 0));
        self.emit(enc::fadd_d(5, 5, 1)); // d5 = ((k_lo*s) + d0) + d1
        self.emit(enc::fadd_d(6, 4, 2)); // d6 = (k_lo + 1) * s
        self.emit(enc::fmov_x_from_d(14, 5));
        self.emit(enc::fmov_x_from_d(15, 6));
        self.emit(enc::cmp_reg(14, 15));
        br_binade_fail.push((self.here(), Cond::Ne));
        self.emit(0);
        // k_hi = min(2 * k_lo - 1, pairs - 1)
        self.emit(enc::lsl_imm(16, 12, 1));
        self.emit(enc::sub_x_imm12(16, 16, 1));
        self.emit(enc::cmp_reg(16, 13));
        let br_khi_ok = self.here();
        self.emit(0); // b.ls khi_ready
        self.emit(enc::mov_reg(16, 13));
        let khi_ready = self.here();
        self.code[br_khi_ok] = enc::b_cond_off(Cond::Ls, (khi_ready - br_khi_ok) as i32);
        // Check k_hi
        self.emit(enc::scvtf_d_from_x(4, 16));
        self.emit(enc::fmul_d(4, 4, 2)); // d4 = k_hi * s
        self.emit(enc::fadd_d(5, 4, 0));
        self.emit(enc::fadd_d(5, 5, 1));
        self.emit(enc::fadd_d(6, 4, 2)); // d6 = (k_hi + 1) * s
        self.emit(enc::fmov_x_from_d(14, 5));
        self.emit(enc::fmov_x_from_d(15, 6));
        self.emit(enc::cmp_reg(14, 15));
        br_binade_fail.push((self.here(), Cond::Ne));
        self.emit(0);
        // Next binade: k_lo <<= 1; loop while k_lo < pairs
        self.emit(enc::lsl_imm(12, 12, 1));
        self.emit(enc::cmp_reg(12, 11));
        self.emit(enc::b_cond_off(
            Cond::Lo,
            binade_loop.wrapping_sub(self.here()) as i32,
        ));

        // 4-way NEON `FADD.2D` loop: 8 pairs = 16 iterations (`+128` tagged fixnum) per cycle!
        let neon_entry = self.here();
        self.code[br_dyadic_ok] = enc::b_off((neon_entry - br_dyadic_ok) as i32);
        self.emit(enc::sub_x_imm12(11, 10, 120));
        self.emit(enc::cmp_reg(9, 11));
        let br_seq_short = self.here();
        self.emit(0); // b.ge seq_loop
        self.emit(enc::fadd_d(2, 0, 1)); // d2 = d0 + d1 (exact!)
        self.emit(enc::dup_2d_elem0(3, 2)); // v3 = [d0 + d1, d0 + d1]
        self.emit(enc::movi_v_zero(4));
        self.emit(enc::movi_v_zero(5));
        self.emit(enc::movi_v_zero(6));
        self.emit(enc::movi_v_zero(7));
        while self.here() & 3 != 0 {
            self.emit(enc::nop());
        }
        let neon_loop = self.here();
        self.emit(enc::fadd_2d(4, 4, 3));
        self.emit(enc::fadd_2d(5, 5, 3));
        self.emit(enc::fadd_2d(6, 6, 3));
        self.emit(enc::fadd_2d(7, 7, 3));
        self.emit(enc::add_x_imm12(9, 9, 128));
        self.emit(enc::cmp_reg(9, 11));
        self.emit(enc::b_cond_off(
            Cond::Lt,
            neon_loop.wrapping_sub(self.here()) as i32,
        ));
        self.emit(enc::fadd_2d(4, 4, 5));
        self.emit(enc::fadd_2d(6, 6, 7));
        self.emit(enc::fadd_2d(4, 4, 6));
        self.emit(enc::faddp_d(4, 4));
        self.emit(enc::fadd_d(d_acc, d_acc, 4));

        // Exact sequential loop (also drains 0..15 remaining iterations after NEON!)
        let seq_loop = self.here();
        self.code[br_seq_acc] = enc::cbnz(14, (seq_loop - br_seq_acc) as i32);
        self.code[br_seq_cnt] = enc::cbnz(15, (seq_loop - br_seq_cnt) as i32);
        for (pos, cond) in br_binade_fail {
            self.code[pos] = enc::b_cond_off(cond, (seq_loop - pos) as i32);
        }
        for (pos, reg) in br_binade_cbnz {
            self.code[pos] = enc::cbnz(reg, (seq_loop - pos) as i32);
        }
        self.code[br_seq_short] = enc::b_cond_off(Cond::Ge, (seq_loop - br_seq_short) as i32);

        // Exact sequential 16-FADD (8-pair) macro-fused `SUBS X12, X12, #1; B.NE` down-counting loop!
        self.emit(enc::subs_reg(11, 10, 9)); // x11 = (n - i) << 3
        self.emit(enc::asr_imm(11, 11, 4)); // x11 = pairs = (n - i) / 2
        let br_skip_seq = self.here();
        self.emit(0); // cbz x11, pairs_done
        self.emit(enc::lsr_imm(12, 11, 3)); // x12 = pairs / 8
        let br_skip_16 = self.here();
        self.emit(0); // cbz x12, pair_tail_chk
        while self.here() & 15 != 0 {
            self.emit(enc::nop());
        }
        let loop16 = self.here();
        for _ in 0..8 {
            self.emit(enc::fadd_d(d_acc, d_acc, 0));
            self.emit(enc::fadd_d(d_acc, d_acc, 1));
        }
        self.emit(enc::subs_x_imm12(12, 12, 1));
        self.emit(enc::b_cond_off(
            Cond::Ne,
            loop16.wrapping_sub(self.here()) as i32,
        ));

        // Drain remaining 0..7 pairs
        let pair_tail_chk = self.here();
        self.code[br_skip_16] = enc::cbz(12, (pair_tail_chk - br_skip_16) as i32);
        self.emit(enc::and_imm_0x7(11, 11));
        let br_pairs_done = self.here();
        self.emit(0); // cbz x11, pairs_done
        let pair_loop = self.here();
        self.emit(enc::fadd_d(d_acc, d_acc, 0));
        self.emit(enc::fadd_d(d_acc, d_acc, 1));
        self.emit(enc::subs_x_imm12(11, 11, 1));
        self.emit(enc::b_cond_off(
            Cond::Ne,
            pair_loop.wrapping_sub(self.here()) as i32,
        ));

        // Update r_i to n - ((n - i) & 1) and handle optional 1 trailing even step
        let pairs_done = self.here();
        self.code[br_skip_seq] = enc::cbz(11, (pairs_done - br_skip_seq) as i32);
        self.code[br_pairs_done] = enc::cbz(11, (pairs_done - br_pairs_done) as i32);
        self.emit(enc::subs_reg(15, 10, 9));
        self.emit(enc::and_imm_0xf(15, 15)); // bit 3 = 8 iff (n - i) is odd!
        self.emit(enc::subs_reg(9, 10, 15));

        // Scalar tail (0 or 1 even step remaining if i < n)
        self.emit(enc::cmp_reg(9, 10));
        let br_done = self.here();
        self.emit(0);
        self.emit(enc::fadd_d(d_acc, d_acc, 0));
        self.emit(enc::add_x_imm12(9, 9, 8));

        let done_lbl = self.here();
        self.code[br_done] = enc::b_cond_off(Cond::Ge, (done_lbl - br_done) as i32);
        self.store_slot(idx_slot, 9);
        self.clear_mv_if_needed();
        self.emit_branch(BranchKind::UncondB, BranchTarget::Op(end_pc));

        let fb_target = self.here();
        self.code[br_not_fix] = enc::b_cond_off(Cond::Ne, (fb_target - br_not_fix) as i32);
        self.code[br_huge_n] = enc::b_cond_off(Cond::Ne, (fb_target - br_huge_n) as i32);
    }

    /// Emits a single-arena cons-traversal loop (`nursery` or `old_gen`) with a 4x-unrolled
    /// contiguous-arena speculative linear-scan fast path for both `-1` (`cons`/`push`) and `+1`
    /// (`nreverse`/`list`/`mapcar`) strides, breaking the 4-cycle pointer-chase latency chain
    /// while falling back seamlessly on any non-contiguous link, non-fixnum car, or overflow.
    #[allow(clippy::too_many_arguments)]
    fn emit_cons_arena_loop(
        &mut self,
        base_reg: u8,
        len_reg: u8,
        tag_byte: u16,
        hoist_pow2_mask: bool,
        mask_val: Option<Value>,
        loop_head: usize,
        br_oobs: &mut Vec<usize>,
        br_car_nfs: &mut Vec<usize>,
        br_ovfs: &mut Vec<usize>,
    ) -> usize {
        let can_4x = hoist_pow2_mask || mask_val.is_none();

        while self.here() & 3 != 0 {
            self.emit(enc::nop());
        }
        let single_loop = self.here();
        self.emit(enc::lsr_32(10, 9));
        self.emit(enc::cmp_w_reg(10, len_reg));
        let br_oob = self.here();
        self.emit(0);
        br_oobs.push(br_oob);
        self.emit(enc::add_lsl(7, base_reg, 10, 4));
        self.emit(enc::mov_reg(15, 9)); // save old cur for cold fallback + stride check
        self.emit(enc::ldp_base(10, 9, 7, 0)); // x10 = car, x9 = cdr
        self.emit(enc::tst_imm7(10));
        let br_car_nf = self.here();
        self.emit(0);
        br_car_nfs.push(br_car_nf);
        if hoist_pow2_mask {
            self.emit(enc::add_reg(17, 17, 10));
        } else {
            self.emit(enc::adds_reg(16, 17, 10));
            let br_ovf = self.here();
            self.emit(0);
            br_ovfs.push(br_ovf);
            if mask_val.is_some() {
                self.emit(enc::and_reg(17, 16, 6));
            } else {
                self.emit(enc::mov_reg(17, 16));
            }
        }

        let mut br_to_fast_neg = None;
        let mut br_to_fast_pos = None;
        if can_4x {
            // Detect stride -1 (cdr == old_cur - (1 << 32)) with >= 4 cells remaining before base
            self.emit(enc::sub_reg(16, 15, 8));
            self.emit(enc::cmp_reg(9, 16));
            let br_not_neg = self.here();
            self.emit(0); // b.ne check_pos
            self.emit(enc::add_x_imm12(1, base_reg, 64)); // old_idx >= 4 => new_idx >= 3
            self.emit(enc::cmp_reg(7, 1));
            self.emit(enc::b_cond_off(
                Cond::Lo,
                single_loop.wrapping_sub(self.here()) as i32,
            ));
            self.emit(enc::sub_x_imm12(7, 7, 16));
            let b_neg = self.here();
            self.emit(0); // b fast_neg_loop
            br_to_fast_neg = Some(b_neg);

            // Detect stride +1 (cdr == old_cur + (1 << 32)) with >= 4 cells remaining before len
            let check_pos = self.here();
            self.code[br_not_neg] = enc::b_cond_off(Cond::Ne, (check_pos - br_not_neg) as i32);
            self.emit(enc::add_reg(16, 15, 8));
            self.emit(enc::cmp_reg(9, 16));
            let br_not_pos = self.here();
            self.emit(0); // b.ne check_same_arena
            self.emit(enc::add_x_imm12(2, 7, 80)); // base + (old_idx + 5) * 16
            self.emit(enc::add_lsl(1, base_reg, len_reg, 4)); // base + len * 16
            self.emit(enc::cmp_reg(2, 1));
            self.emit(enc::b_cond_off(
                Cond::Hi,
                single_loop.wrapping_sub(self.here()) as i32,
            ));
            self.emit(enc::add_x_imm12(7, 7, 16));
            let b_pos = self.here();
            self.emit(0); // b fast_pos_loop
            br_to_fast_pos = Some(b_pos);

            let check_same_arena = self.here();
            self.code[br_not_pos] =
                enc::b_cond_off(Cond::Ne, (check_same_arena - br_not_pos) as i32);
        }

        // General non-contiguous stay-in-arena check
        self.emit(0x9240_112f); // AND X15, X9, #0x1f
        self.emit(enc::cmp_imm12(15, tag_byte));
        self.emit(enc::b_cond_off(
            Cond::Eq,
            single_loop.wrapping_sub(self.here()) as i32,
        ));
        self.emit(enc::b_off(loop_head.wrapping_sub(self.here()) as i32));

        if can_4x {
            let mut br_fast_exits: Vec<(usize, Cond)> = Vec::new();

            // 4x-unrolled stride -1 loop (zero pointer-chase latency on x7/x9!)
            while self.here() & 3 != 0 {
                self.emit(enc::nop());
            }
            let fast_neg_loop = self.here();
            if let Some(b_neg) = br_to_fast_neg {
                self.code[b_neg] = enc::b_off((fast_neg_loop - b_neg) as i32);
            }
            self.emit(enc::ldp_base_signed(0, 1, 7, 0));
            self.emit(enc::ldp_base_signed(2, 3, 7, -16));
            self.emit(enc::ldp_base_signed(4, 5, 7, -32));
            self.emit(enc::ldp_base_signed(10, 15, 7, -48));
            self.emit(enc::sub_reg(16, 9, 8));
            self.emit(enc::eor_reg(1, 1, 16));
            self.emit(enc::sub_reg(16, 16, 8));
            self.emit(enc::eor_reg(3, 3, 16));
            self.emit(enc::sub_reg(16, 16, 8));
            self.emit(enc::eor_reg(5, 5, 16));
            self.emit(enc::orr_reg(1, 1, 3));
            self.emit(enc::orr_reg(1, 1, 5));
            self.emit(enc::cbnz(1, single_loop.wrapping_sub(self.here()) as i32));
            self.emit(enc::orr_reg(1, 0, 2));
            self.emit(enc::orr_reg(3, 4, 10));
            self.emit(enc::orr_reg(1, 1, 3));
            self.emit(enc::tst_imm7(1));
            self.emit(enc::b_cond_off(
                Cond::Ne,
                single_loop.wrapping_sub(self.here()) as i32,
            ));
            if hoist_pow2_mask {
                self.emit(enc::add_reg(0, 0, 2));
                self.emit(enc::add_reg(4, 4, 10));
                self.emit(enc::add_reg(0, 0, 4));
                self.emit(enc::add_reg(17, 17, 0));
            } else {
                self.emit(enc::adds_reg(1, 17, 0));
                self.emit(enc::b_cond_off(
                    Cond::Vs,
                    single_loop.wrapping_sub(self.here()) as i32,
                ));
                self.emit(enc::adds_reg(1, 1, 2));
                self.emit(enc::b_cond_off(
                    Cond::Vs,
                    single_loop.wrapping_sub(self.here()) as i32,
                ));
                self.emit(enc::adds_reg(1, 1, 4));
                self.emit(enc::b_cond_off(
                    Cond::Vs,
                    single_loop.wrapping_sub(self.here()) as i32,
                ));
                self.emit(enc::adds_reg(1, 1, 10));
                self.emit(enc::b_cond_off(
                    Cond::Vs,
                    single_loop.wrapping_sub(self.here()) as i32,
                ));
                self.emit(enc::mov_reg(17, 1));
            }
            self.emit(enc::sub_reg(16, 16, 8)); // e3 = cur - (4 << 32)
            self.emit(enc::cmp_reg(15, 16));
            br_fast_exits.push((self.here(), Cond::Ne));
            self.emit(0);
            self.emit(enc::add_x_imm12(1, base_reg, 112)); // old_idx >= 7 => next_idx >= 3
            self.emit(enc::cmp_reg(7, 1));
            br_fast_exits.push((self.here(), Cond::Lo));
            self.emit(0);
            self.emit(enc::mov_reg(9, 16)); // zero load dependency!
            self.emit(enc::sub_x_imm12(7, 7, 64));
            self.emit(enc::b_off(fast_neg_loop.wrapping_sub(self.here()) as i32));

            // 4x-unrolled stride +1 loop (zero pointer-chase latency on x7/x9!)
            while self.here() & 3 != 0 {
                self.emit(enc::nop());
            }
            let fast_pos_loop = self.here();
            if let Some(b_pos) = br_to_fast_pos {
                self.code[b_pos] = enc::b_off((fast_pos_loop - b_pos) as i32);
            }
            self.emit(enc::ldp_base_signed(0, 1, 7, 0));
            self.emit(enc::ldp_base_signed(2, 3, 7, 16));
            self.emit(enc::ldp_base_signed(4, 5, 7, 32));
            self.emit(enc::ldp_base_signed(10, 15, 7, 48));
            self.emit(enc::add_reg(16, 9, 8));
            self.emit(enc::eor_reg(1, 1, 16));
            self.emit(enc::add_reg(16, 16, 8));
            self.emit(enc::eor_reg(3, 3, 16));
            self.emit(enc::add_reg(16, 16, 8));
            self.emit(enc::eor_reg(5, 5, 16));
            self.emit(enc::orr_reg(1, 1, 3));
            self.emit(enc::orr_reg(1, 1, 5));
            self.emit(enc::cbnz(1, single_loop.wrapping_sub(self.here()) as i32));
            self.emit(enc::orr_reg(1, 0, 2));
            self.emit(enc::orr_reg(3, 4, 10));
            self.emit(enc::orr_reg(1, 1, 3));
            self.emit(enc::tst_imm7(1));
            self.emit(enc::b_cond_off(
                Cond::Ne,
                single_loop.wrapping_sub(self.here()) as i32,
            ));
            if hoist_pow2_mask {
                self.emit(enc::add_reg(0, 0, 2));
                self.emit(enc::add_reg(4, 4, 10));
                self.emit(enc::add_reg(0, 0, 4));
                self.emit(enc::add_reg(17, 17, 0));
            } else {
                self.emit(enc::adds_reg(1, 17, 0));
                self.emit(enc::b_cond_off(
                    Cond::Vs,
                    single_loop.wrapping_sub(self.here()) as i32,
                ));
                self.emit(enc::adds_reg(1, 1, 2));
                self.emit(enc::b_cond_off(
                    Cond::Vs,
                    single_loop.wrapping_sub(self.here()) as i32,
                ));
                self.emit(enc::adds_reg(1, 1, 4));
                self.emit(enc::b_cond_off(
                    Cond::Vs,
                    single_loop.wrapping_sub(self.here()) as i32,
                ));
                self.emit(enc::adds_reg(1, 1, 10));
                self.emit(enc::b_cond_off(
                    Cond::Vs,
                    single_loop.wrapping_sub(self.here()) as i32,
                ));
                self.emit(enc::mov_reg(17, 1));
            }
            self.emit(enc::add_reg(16, 16, 8)); // e3 = cur + (4 << 32)
            self.emit(enc::cmp_reg(15, 16));
            br_fast_exits.push((self.here(), Cond::Ne));
            self.emit(0);
            self.emit(enc::add_x_imm12(2, 7, 128)); // base + (old_idx + 8) * 16
            self.emit(enc::add_lsl(1, base_reg, len_reg, 4));
            self.emit(enc::cmp_reg(2, 1));
            br_fast_exits.push((self.here(), Cond::Hi));
            self.emit(0);
            self.emit(enc::mov_reg(9, 16)); // zero load dependency!
            self.emit(enc::add_x_imm12(7, 7, 64));
            self.emit(enc::b_off(fast_pos_loop.wrapping_sub(self.here()) as i32));

            let fast_exit_x15 = self.here();
            for (pos, cond) in br_fast_exits {
                self.code[pos] = enc::b_cond_off(cond, (fast_exit_x15 - pos) as i32);
            }
            self.emit(enc::mov_reg(9, 15));
            self.emit(enc::b_off(loop_head.wrapping_sub(self.here()) as i32));
        }

        single_loop
    }

    /// Hoisted Cons-list fixnum sum loop (`while cur: acc = (acc + car(cur)) [& mask]; cur = cdr(cur)`).
    /// Hoists nursery/old-gen base pointers & lengths once before the loop, uses a 4x-unrolled
    /// contiguous-arena linear scan when consecutive cells have stride `±1`, and falls back to
    /// single-cell pointer chasing or the general loop on non-fixnum/overflow/improper list.
    fn emit_cons_sum_fast_loop(
        &mut self,
        acc_slot: u16,
        cur_slot: u16,
        mask_val: Option<Value>,
        end_pc: u32,
    ) {
        let r_acc_src = self.load_slot(acc_slot, 17);
        if r_acc_src != 17 {
            self.emit(enc::mov_reg(17, r_acc_src));
        }
        let r_cur_src = self.load_slot(cur_slot, 9);
        if r_cur_src != 9 {
            self.emit(enc::mov_reg(9, r_cur_src));
        }

        // Check acc is fixnum once before entering loop
        self.emit(enc::tst_imm7(17));
        let br_acc_not_fix = self.here();
        self.emit(0);

        let hoist_pow2_mask = mask_val
            .and_then(Value::as_fixnum)
            .is_some_and(|m| m > 0 && (m & (m + 1)) == 0);
        if let Some(mv) = mask_val {
            self.emit_mov_imm64(6, mv.0);
        }

        // Hoist nursery (x11=ptr, x12=u32 len), old-gen (x13=ptr, x14=u32 len), and x8 = (1 << 32) once!
        self.emit(enc::ldp_base(11, 12, 28, 0));
        self.emit(enc::ldp_base(13, 14, 28, 16));
        self.emit(enc::mov_w_reg(12, 12)); // zero-extend nursery_len (low 32 bits)
        self.emit(enc::mov_w_reg(14, 14)); // zero-extend old_len (low 32 bits)
        self.emit(enc::movz(8, 1, 2)); // x8 = 0x0000_0001_0000_0000 (1 << 32)

        let loop_head = self.here();
        self.emit(enc::and_imm_0xf(15, 9));
        self.emit(enc::cmp_imm12(15, 1));
        let br_not_cons = self.here();
        self.emit(0); // b.ne check_nil
        let br_old = self.here();
        self.emit(0); // tbz x9, #4, old_loop

        let mut br_oobs = Vec::new();
        let mut br_car_nfs = Vec::new();
        let mut br_ovfs = Vec::new();

        // Nursery arena loop (tag 0x11)
        let _nursery_entry = self.emit_cons_arena_loop(
            11,
            12,
            0x11,
            hoist_pow2_mask,
            mask_val,
            loop_head,
            &mut br_oobs,
            &mut br_car_nfs,
            &mut br_ovfs,
        );

        // Old-gen arena loop (tag 0x01)
        let old_lbl = self.emit_cons_arena_loop(
            13,
            14,
            0x01,
            hoist_pow2_mask,
            mask_val,
            loop_head,
            &mut br_oobs,
            &mut br_car_nfs,
            &mut br_ovfs,
        );
        self.code[br_old] = enc::tbz(9, 4, (old_lbl - br_old) as i32);

        // Check NIL termination
        let chk_nil = self.here();
        self.code[br_not_cons] = enc::b_cond_off(Cond::Ne, (chk_nil - br_not_cons) as i32);
        self.emit(enc::cmp_imm12(9, Value::NIL.0 as u16));
        let br_not_nil = self.here();
        self.emit(0); // b.ne sync_fb
        if hoist_pow2_mask {
            self.emit(enc::and_reg(17, 17, 6));
        }
        self.store_slot(acc_slot, 17);
        self.store_slot(cur_slot, 9);
        self.clear_mv_if_needed();
        self.emit_branch(BranchKind::UncondB, BranchTarget::Op(end_pc));

        // Cold fallback when x9 was already overwritten with cdr (restore old cur from x15)
        let restore_cur_fb = self.here();
        for b in br_car_nfs {
            self.code[b] = enc::b_cond_off(Cond::Ne, (restore_cur_fb - b) as i32);
        }
        for b in br_ovfs {
            self.code[b] = enc::b_cond_off(Cond::Vs, (restore_cur_fb - b) as i32);
        }
        self.emit(enc::mov_reg(9, 15));

        // Mid-loop fallback: sync acc & cur and fall through to general loop
        let sync_fb = self.here();
        for b in br_oobs {
            self.code[b] = enc::b_cond_off(Cond::Hs, (sync_fb - b) as i32);
        }
        self.code[br_not_nil] = enc::b_cond_off(Cond::Ne, (sync_fb - br_not_nil) as i32);
        if hoist_pow2_mask {
            self.emit(enc::and_reg(17, 17, 6));
        }
        self.store_slot(acc_slot, 17);
        self.store_slot(cur_slot, 9);

        let fb_target = self.here();
        self.code[br_acc_not_fix] = enc::b_cond_off(Cond::Ne, (fb_target - br_acc_not_fix) as i32);
    }

    fn emit_load_vec_desc(&mut self, ra: u8, fallback_target: BranchTarget) {
        self.emit(enc::and_imm_0xf(15, ra));
        self.emit(enc::cmp_imm12(15, 4)); // TAG_VECTOR
        self.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
        self.emit(enc::lsr_32(11, ra)); // x11 = v_idx
        // Invariant: `vec_descs` covers every live heap `TAG_VECTOR` index in JIT.
        self.emit(enc::ldr_uimm(14, 28, 88)); // ctx.vec_descs_ptr
        self.emit(enc::add_lsl(14, 14, 11, 4)); // &descs[v_idx] (16 bytes each)
        self.emit(enc::ldp_w_base(11, 12, 14, 8)); // desc.len (w11), desc.kind (w12)
        self.emit(enc::ldr_uimm(13, 14, 0)); // desc.ptr
    }

    /// Emit indexed array/string read for `SCHAR`/`CHAR` (`allow_general_and_u8 = false`)
    /// or `AREF`/`SVREF` (`allow_general_and_u8 = true`).
    fn emit_indexed_read(
        &mut self,
        seq_slot: u16,
        idx_slot: u16,
        dst_slot: u16,
        allow_general_and_u8: bool,
        idx_known_fixnum: bool,
        return_pc: u32,
    ) {
        let ra = self.load_slot(seq_slot, 9);
        let rb = self.load_slot(idx_slot, 10);
        let fb_kind = if allow_general_and_u8 {
            host_op::AREF
        } else {
            host_op::FALLBACK_SCHAR
        };
        let fallback_target = self.push_fallback(
            fb_kind,
            FallbackArg::Slot(seq_slot),
            Some(FallbackArg::Slot(idx_slot)),
            dst_slot,
            return_pc,
        );

        let mut done_branches = Vec::new();
        if !allow_general_and_u8 {
            // Heap ASCII string fast path FIRST (zero taken branches on strings > 6 chars).
            self.emit(enc::and_imm_0xf(15, ra));
            self.emit(enc::cmp_imm12(15, 4)); // TAG_VECTOR
            let br_not_vec = self.here();
            self.emit(0);
            self.emit(enc::lsr_32(11, ra)); // x11 = v_idx
            // Invariant: `vec_descs` covers every live heap `TAG_VECTOR` index in JIT.
            self.emit(enc::ldr_uimm(14, 28, 88)); // ctx.vec_descs_ptr
            self.emit(enc::add_lsl(14, 14, 11, 4)); // &descs[v_idx] (16 bytes each)
            self.emit(enc::ldp_w_base(11, 12, 14, 8)); // desc.len (w11), desc.kind (w12)
            self.emit(enc::ldr_uimm(13, 14, 0)); // desc.ptr
            if !idx_known_fixnum {
                self.emit(enc::tst_imm7(rb));
                self.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
            }
            self.emit(enc::asr_imm(10, rb, 3));
            self.emit(enc::cmp_reg(10, 11));
            self.emit_branch(BranchKind::Cond(Cond::Hs), fallback_target);
            // Match KIND_ASCII_STR (2) or KIND_ASCII_STR_RO (6) in one mask+compare.
            self.emit(enc::and_w_imm_not4(15, 12));
            self.emit(enc::cmp_w_imm12(15, 2));
            self.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
            self.emit(enc::ldrb_reg(14, 13, 10));
            let rd = self.dst_reg(dst_slot, 14);
            self.emit(enc::lsl_imm(14, 14, 8));
            self.emit(enc::add_x_imm12(rd, 14, 0x03));
            self.finish_slot_write(dst_slot, rd);
            done_branches.push(self.here());
            self.emit(0);

            // ShortStr inline fast path (`len <= 6`, pure-ASCII bytes)
            let chk_short = self.here();
            self.code[br_not_vec] = enc::b_cond_off(Cond::Ne, (chk_short - br_not_vec) as i32);
            self.emit(enc::and_imm_0xff(15, ra));
            self.emit(enc::cmp_imm12(15, 0x23));
            self.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
            if !idx_known_fixnum {
                self.emit(enc::tst_imm7(rb));
                self.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
            }
            self.emit_mov_imm64(14, 0x8080_8080_8080_0000);
            self.emit(enc::tst_reg(ra, 14));
            self.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
            self.emit(enc::lsr_imm(11, ra, 8));
            self.emit(enc::and_imm_0xff(11, 11));
            self.emit(enc::cmp_imm12(11, 6));
            self.emit_branch(BranchKind::Cond(Cond::Hi), fallback_target);
            self.emit(enc::asr_imm(12, rb, 3));
            self.emit(enc::cmp_reg(12, 11));
            self.emit_branch(BranchKind::Cond(Cond::Hs), fallback_target);
            self.emit(enc::add_x_imm12(13, 12, 2));
            self.emit(enc::lsl_imm(13, 13, 3));
            self.emit(enc::lsrv(14, ra, 13));
            self.emit(enc::and_imm_0xff(14, 14));
            let rd_short = self.dst_reg(dst_slot, 14);
            self.emit(enc::lsl_imm(14, 14, 8));
            self.emit(enc::add_x_imm12(rd_short, 14, 0x03));
            self.finish_slot_write(dst_slot, rd_short);
        } else {
            // Heap Vector / ASCII String fast path via `JitRuntimeCtx::vec_descs_ptr`
            self.emit_load_vec_desc(ra, fallback_target);
            if !idx_known_fixnum {
                self.emit(enc::tst_imm7(rb));
                self.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
            }
            self.emit(enc::asr_imm(10, rb, 3));
            self.emit(enc::cmp_reg(10, 11));
            self.emit_branch(BranchKind::Cond(Cond::Hs), fallback_target);
            // Check KIND_GENERAL (1)
            self.emit(enc::cmp_w_imm12(12, 1));
            let br_not_gen = self.here();
            self.emit(0);
            let rd_gen = self.dst_reg(dst_slot, 14);
            self.emit(enc::ldr_x_reg_lsl3(rd_gen, 13, 10));
            self.finish_slot_write(dst_slot, rd_gen);
            done_branches.push(self.here());
            self.emit(0);

            // Check KIND_ASCII_STR (2) or KIND_ASCII_STR_RO (6)
            let chk_str = self.here();
            self.code[br_not_gen] = enc::b_cond_off(Cond::Ne, (chk_str - br_not_gen) as i32);
            self.emit(enc::cmp_w_imm12(12, 2));
            let br_str_ok = self.here();
            self.emit(0);
            self.emit(enc::cmp_w_imm12(12, 6)); // KIND_ASCII_STR_RO
            let br_not_str = self.here();
            self.emit(0);
            let lbl_str_ok = self.here();
            self.code[br_str_ok] = enc::b_cond_off(Cond::Eq, (lbl_str_ok - br_str_ok) as i32);
            self.emit(enc::ldrb_reg(14, 13, 10));
            let rd_str = self.dst_reg(dst_slot, 14);
            self.emit(enc::lsl_imm(14, 14, 8));
            self.emit(enc::add_x_imm12(rd_str, 14, 0x03));
            self.finish_slot_write(dst_slot, rd_str);
            done_branches.push(self.here());
            self.emit(0);

            // Check KIND_U8 (3)
            let chk_u8 = self.here();
            self.code[br_not_str] = enc::b_cond_off(Cond::Ne, (chk_u8 - br_not_str) as i32);
            self.emit(enc::cmp_w_imm12(12, 3));
            let br_not_u8 = self.here();
            self.emit(0);
            self.emit(enc::ldrb_reg(14, 13, 10));
            let rd_u8 = self.dst_reg(dst_slot, 14);
            self.emit(enc::lsl_imm(rd_u8, 14, 3));
            self.finish_slot_write(dst_slot, rd_u8);
            done_branches.push(self.here());
            self.emit(0);

            // Check KIND_I32 (4)
            let chk_i32 = self.here();
            self.code[br_not_u8] = enc::b_cond_off(Cond::Ne, (chk_i32 - br_not_u8) as i32);
            self.emit(enc::cmp_w_imm12(12, 4));
            let br_not_i32 = self.here();
            self.emit(0);
            self.emit(enc::ldrsw_reg_lsl2(14, 13, 10));
            let rd_i32 = self.dst_reg(dst_slot, 14);
            self.emit(enc::lsl_imm(rd_i32, 14, 3));
            self.finish_slot_write(dst_slot, rd_i32);
            done_branches.push(self.here());
            self.emit(0);

            // Check KIND_F64 (5)
            let chk_f64 = self.here();
            self.code[br_not_i32] = enc::b_cond_off(Cond::Ne, (chk_f64 - br_not_i32) as i32);
            self.emit(enc::cmp_w_imm12(12, 5));
            self.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
            self.emit(enc::ldr_w_uimm(11, 28, 48)); // floats_len
            self.emit(enc::ldr_w_uimm(12, 28, 52)); // floats_cap
            self.emit(enc::cmp_w_reg(11, 12));
            self.emit_branch(BranchKind::Cond(Cond::Hs), fallback_target);
            self.emit(enc::add_lsl(14, 13, 10, 3));
            self.emit(enc::ldr_d_uimm(0, 14, 0));
            self.emit(enc::ldr_uimm(13, 28, 40)); // floats_ptr
            self.emit(enc::add_lsl(13, 13, 11, 3));
            self.emit(enc::str_d_uimm(0, 13, 0));
            self.emit(enc::add_w_imm12(12, 11, 1));
            self.emit(enc::str_w_uimm(12, 28, 48));
            let rd_df = self.dst_reg(dst_slot, 11);
            self.emit(enc::lsl_32(11, 11));
            self.emit(enc::add_x_imm12(rd_df, 11, 0x0007));
            self.finish_slot_write(dst_slot, rd_df);
        }

        let done = self.here();
        for br in done_branches {
            self.code[br] = enc::b_off((done - br) as i32);
        }
    }

    fn emit_set_elem(
        &mut self,
        seq_slot: u16,
        idx_slot: u16,
        val_slot: u16,
        elem_kind: u8,
        idx_known_fixnum: bool,
        return_pc: u32,
    ) {
        let ra = self.load_slot(seq_slot, 9);
        let rb = self.load_slot(idx_slot, 10);
        let cold_id = self.push_cold(ColdStub::HostFallback {
            kind: host_op::SET_ELEM,
            op_arg: u64::from(elem_kind),
            arg0: None,
            arg1: None,
            arg_base_range: Some((seq_slot, 3)),
            dst_slot: Some(seq_slot),
            branch_after: None,
            return_pc,
        });
        let fallback_target = BranchTarget::Cold(cold_id);

        self.emit_load_vec_desc(ra, fallback_target);
        if !idx_known_fixnum {
            self.emit(enc::tst_imm7(rb));
            self.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
        }
        self.emit(enc::asr_imm(10, rb, 3));
        self.emit(enc::cmp_reg(10, 11));
        self.emit_branch(BranchKind::Cond(Cond::Hs), fallback_target);

        let rc = self.load_slot(val_slot, 15);
        let mut success_branches = Vec::new();

        if elem_kind == 1 {
            // KIND_ASCII_STR (2): valid when `rc` is an ASCII Character (`(rc & 0xFF) == 0x03 && (rc >> 15) == 0`).
            self.emit(enc::cmp_w_imm12(12, 2));
            self.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
            self.emit(enc::and_imm_0xff(14, rc));
            self.emit(enc::cmp_imm12(14, 0x03));
            self.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
            self.emit(enc::lsr_imm(14, rc, 15));
            self.emit(enc::cmp_imm12(14, 0));
            self.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
            self.emit(enc::lsr_imm(14, rc, 8));
            self.emit(enc::strb_reg(14, 13, 10));
        } else {
            // KIND_GENERAL (1) FIRST for `svref` / general `(setf aref)` zero-taken-branch fast path!
            self.emit(enc::cmp_w_imm12(12, 1));
            let br_not_gen = self.here();
            self.emit(0);
            self.emit(enc::str_x_reg_lsl3(rc, 13, 10));
            success_branches.push(self.here());
            self.emit(0);

            // KIND_ASCII_STR (2)
            let chk_str = self.here();
            self.code[br_not_gen] = enc::b_cond_off(Cond::Ne, (chk_str - br_not_gen) as i32);
            self.emit(enc::cmp_w_imm12(12, 2));
            let br_not_str = self.here();
            self.emit(0);
            self.emit(enc::and_imm_0xff(14, rc));
            self.emit(enc::cmp_imm12(14, 0x03));
            self.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
            self.emit(enc::lsr_imm(14, rc, 15));
            self.emit(enc::cmp_imm12(14, 0));
            self.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
            self.emit(enc::lsr_imm(14, rc, 8));
            self.emit(enc::strb_reg(14, 13, 10));
            success_branches.push(self.here());
            self.emit(0);

            // KIND_U8 (3) — only for `(unsigned-byte 8)` arrays (`subtype == 4`), not bit-vectors.
            let chk_u8 = self.here();
            self.code[br_not_str] = enc::b_cond_off(Cond::Ne, (chk_u8 - br_not_str) as i32);
            self.emit(enc::cmp_w_imm12(12, 3));
            let br_not_u8 = self.here();
            self.emit(0);
            self.emit(enc::lsr_imm(14, ra, 8));
            self.emit(enc::and_imm_0xff(14, 14));
            self.emit(enc::cmp_imm12(14, 4));
            self.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
            self.emit(enc::tst_imm7(rc));
            self.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
            self.emit(enc::asr_imm(14, rc, 3));
            self.emit(enc::cmp_imm12(14, 255));
            self.emit_branch(BranchKind::Cond(Cond::Hi), fallback_target);
            self.emit(enc::strb_reg(14, 13, 10));
            success_branches.push(self.here());
            self.emit(0);

            // KIND_I32 (4)
            let chk_i32 = self.here();
            self.code[br_not_u8] = enc::b_cond_off(Cond::Ne, (chk_i32 - br_not_u8) as i32);
            self.emit(enc::cmp_w_imm12(12, 4));
            let br_not_i32 = self.here();
            self.emit(0);
            self.emit(enc::tst_imm7(rc));
            self.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
            self.emit(enc::asr_imm(14, rc, 3));
            self.emit(enc::sxtw(15, 14));
            self.emit(enc::cmp_reg(14, 15));
            self.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
            self.emit(enc::str_w_reg_lsl2(14, 13, 10));
            success_branches.push(self.here());
            self.emit(0);

            // KIND_F64 (5)
            let chk_f64 = self.here();
            self.code[br_not_i32] = enc::b_cond_off(Cond::Ne, (chk_f64 - br_not_i32) as i32);
            self.emit(enc::cmp_w_imm12(12, 5));
            self.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
            self.emit_load_reg_as_f64(rc, 0, 2, fallback_target);
            self.emit(enc::add_lsl(14, 13, 10, 3));
            self.emit(enc::str_d_uimm(0, 14, 0));
        }

        let success = self.here();
        for br in success_branches {
            self.code[br] = enc::b_off((success - br) as i32);
        }
        self.store_slot(seq_slot, rc);
    }

    fn emit_length(&mut self, seq_slot: u16, return_pc: u32) {
        let ra = self.load_slot(seq_slot, 9);
        let fallback_target = self.push_fallback(
            host_op::FALLBACK_LENGTH,
            FallbackArg::Slot(seq_slot),
            None,
            seq_slot,
            return_pc,
        );
        self.emit(enc::cmp_imm12(ra, 2));
        let br_not_nil = self.here();
        self.emit(0);
        let rd_nil = self.dst_reg(seq_slot, 11);
        self.emit(enc::movz(rd_nil, 0, 0));
        self.finish_slot_write(seq_slot, rd_nil);
        let br_done_nil = self.here();
        self.emit(0);

        let chk_cons = self.here();
        self.code[br_not_nil] = enc::b_cond_off(Cond::Ne, (chk_cons - br_not_nil) as i32);
        self.emit(enc::and_imm_0xf(15, ra));
        self.emit(enc::cmp_imm12(15, 1)); // TAG_CONS
        let br_not_cons = self.here();
        self.emit(0);
        if ra != 9 {
            self.emit(enc::mov_reg(9, ra));
        }
        self.emit(enc::movz(13, 0, 0)); // len = 0
        let list_loop = self.here();
        self.emit(enc::cmp_imm12(13, 64));
        self.emit_branch(BranchKind::Cond(Cond::Eq), fallback_target);
        self.emit(enc::and_imm_0x1f(15, 9));
        self.emit(enc::cmp_imm12(15, 0x11));
        let br_not_nursery = self.here();
        self.emit(0);
        self.emit(enc::lsr_32(10, 9));
        self.emit_arena_field_load(9, 8, 0, 8, fallback_target);
        let br_list_next = self.here();
        self.emit(0);
        let list_chk_old = self.here();
        self.code[br_not_nursery] =
            enc::b_cond_off(Cond::Ne, (list_chk_old - br_not_nursery) as i32);
        self.emit(enc::and_imm_0xf(15, 9));
        self.emit(enc::cmp_imm12(15, 1));
        self.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
        self.emit(enc::lsr_32(10, 9));
        self.emit_arena_field_load(9, 24, 16, 8, fallback_target);
        let list_next = self.here();
        self.code[br_list_next] = enc::b_off((list_next - br_list_next) as i32);
        self.emit(enc::add_x_imm12(13, 13, 1));
        self.emit(enc::cmp_imm12(9, 2)); // NIL?
        self.emit(enc::b_cond_off(
            Cond::Ne,
            -((self.here() - list_loop) as i32),
        ));
        let rd_list = self.dst_reg(seq_slot, 13);
        self.emit(enc::lsl_imm(rd_list, 13, 3));
        self.finish_slot_write(seq_slot, rd_list);
        let br_done_list = self.here();
        self.emit(0);

        let chk_short = self.here();
        self.code[br_not_cons] = enc::b_cond_off(Cond::Ne, (chk_short - br_not_cons) as i32);
        self.emit(enc::and_imm_0xff(15, ra));
        self.emit(enc::cmp_imm12(15, 0x23));
        let br_not_short = self.here();
        self.emit(0);
        self.emit_mov_imm64(14, 0x8080_8080_8080_0000);
        self.emit(enc::tst_reg(ra, 14));
        self.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
        self.emit(enc::lsr_imm(11, ra, 8));
        self.emit(enc::and_imm_0xff(11, 11));
        self.emit(enc::cmp_imm12(11, 6));
        self.emit_branch(BranchKind::Cond(Cond::Hi), fallback_target);
        let rd = self.dst_reg(seq_slot, 11);
        self.emit(enc::lsl_imm(rd, 11, 3));
        self.finish_slot_write(seq_slot, rd);
        let br_done_short = self.here();
        self.emit(0);

        let chk_vec = self.here();
        self.code[br_not_short] = enc::b_cond_off(Cond::Ne, (chk_vec - br_not_short) as i32);
        self.emit_load_vec_desc(ra, fallback_target);
        self.emit(enc::cmp_w_imm12(12, 0)); // KIND_INELIGIBLE
        self.emit_branch(BranchKind::Cond(Cond::Eq), fallback_target);
        let rd_vec = self.dst_reg(seq_slot, 11);
        self.emit(enc::lsl_imm(rd_vec, 11, 3));
        self.finish_slot_write(seq_slot, rd_vec);

        let done = self.here();
        self.code[br_done_nil] = enc::b_off((done - br_done_nil) as i32);
        self.code[br_done_list] = enc::b_off((done - br_done_list) as i32);
        self.code[br_done_short] = enc::b_off((done - br_done_short) as i32);
    }

    fn emit_nth(&mut self, n_slot: u16, list_slot: u16, dst_slot: u16, return_pc: u32) {
        let fallback_target = self.push_fallback(
            host_op::FALLBACK_NTH,
            FallbackArg::Slot(n_slot),
            Some(FallbackArg::Slot(list_slot)),
            dst_slot,
            return_pc,
        );
        let rn = self.load_slot(n_slot, 11);
        self.emit(enc::and_imm_0x7(15, rn));
        self.emit(enc::cmp_imm12(15, 0));
        self.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
        self.emit(enc::cmp_imm12(rn, 0));
        self.emit_branch(BranchKind::Cond(Cond::Lt), fallback_target);
        self.emit(enc::asr_imm(8, rn, 3)); // x8 = non-negative n

        let rl = self.load_slot(list_slot, 9);
        if rl != 9 {
            self.emit(enc::mov_reg(9, rl));
        }
        self.emit(enc::ldp_base(11, 12, 28, 0));
        self.emit(enc::ldp_base(13, 14, 28, 16));

        self.emit(enc::and_imm_0x1f(15, 9));
        self.emit(enc::cmp_imm12(15, 0x01));
        let br_enter_old = self.here();
        self.emit(0);

        let loop_start = self.here();
        self.emit(enc::cmp_imm12(8, 0));
        let br_at_target = self.here();
        self.emit(0);
        self.emit(enc::cmp_imm12(9, 2)); // NIL?
        let br_ret_nil_1 = self.here();
        self.emit(0);

        self.emit(enc::and_imm_0xf(15, 9));
        self.emit(enc::cmp_imm12(15, 1));
        self.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
        self.emit_preloaded_cons_field(9, 9, 8, fallback_target);
        self.emit(enc::sub_x_imm12(8, 8, 1));
        self.emit(enc::b_off(-((self.here() - loop_start) as i32)));

        let old_loop = self.here();
        self.code[br_enter_old] = enc::b_cond_off(Cond::Eq, (old_loop - br_enter_old) as i32);
        self.emit(enc::cmp_imm12(8, 0));
        let br_at_target_old = self.here();
        self.emit(0);
        self.emit(enc::cmp_imm12(9, 2)); // NIL?
        let br_ret_nil_old = self.here();
        self.emit(0);
        self.emit(enc::and_imm_0x1f(15, 9));
        self.emit(enc::cmp_imm12(15, 0x01));
        self.emit(enc::b_cond_off(Cond::Ne, -((self.here() - loop_start) as i32)));
        self.emit(enc::lsr_32(10, 9));
        self.emit(enc::cmp_w_reg(10, 14));
        self.emit_branch(BranchKind::Cond(Cond::Hs), fallback_target);
        self.emit(enc::add_lsl(7, 13, 10, 4));
        self.emit(enc::ldr_uimm(9, 7, 8));
        self.emit(enc::sub_x_imm12(8, 8, 1));
        self.emit(enc::b_off(-((self.here() - old_loop) as i32)));

        let at_target = self.here();
        self.code[br_at_target] = enc::b_cond_off(Cond::Eq, (at_target - br_at_target) as i32);
        self.code[br_at_target_old] =
            enc::b_cond_off(Cond::Eq, (at_target - br_at_target_old) as i32);
        self.emit(enc::cmp_imm12(9, 2)); // NIL?
        let br_ret_nil_2 = self.here();
        self.emit(0);
        self.emit(enc::and_imm_0xf(15, 9));
        self.emit(enc::cmp_imm12(15, 1));
        self.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
        let rd = self.dst_reg(dst_slot, 9);
        self.emit_preloaded_cons_field(rd, 9, 0, fallback_target);
        self.finish_slot_write(dst_slot, rd);
        let br_done = self.here();
        self.emit(0);

        let ret_nil = self.here();
        self.code[br_ret_nil_1] = enc::b_cond_off(Cond::Eq, (ret_nil - br_ret_nil_1) as i32);
        self.code[br_ret_nil_old] = enc::b_cond_off(Cond::Eq, (ret_nil - br_ret_nil_old) as i32);
        self.code[br_ret_nil_2] = enc::b_cond_off(Cond::Eq, (ret_nil - br_ret_nil_2) as i32);
        let rd_nil = self.dst_reg(dst_slot, 9);
        self.emit(enc::movz(rd_nil, Value::NIL.0 as u16, 0));
        self.finish_slot_write(dst_slot, rd_nil);

        let done = self.here();
        self.code[br_done] = enc::b_off((done - br_done) as i32);
    }

    fn emit_assoc(
        &mut self,
        key_slot: u16,
        alist_slot: u16,
        dst_slot: u16,
        return_pc: u32,
        cdr_only: bool,
        imm_key: bool,
    ) {
        let fallback_target = self.push_fallback(
            if cdr_only {
                host_op::FALLBACK_ASSOC_CDR
            } else {
                host_op::FALLBACK_ASSOC
            },
            FallbackArg::Slot(key_slot),
            Some(FallbackArg::Slot(alist_slot)),
            dst_slot,
            return_pc,
        );
        // x8 = key; bail to host if HeapNumber ((key & 7) == 7) or SingleFloat ((key & 0xff) == 0x13).
        let rk = self.load_slot(key_slot, 8);
        if rk != 8 {
            self.emit(enc::mov_reg(8, rk));
        }
        if !imm_key {
            self.emit(enc::and_imm_0x7(15, 8));
            self.emit(enc::cmp_imm12(15, 7));
            self.emit_branch(BranchKind::Cond(Cond::Eq), fallback_target);
            self.emit(enc::and_imm_0xff(15, 8));
            self.emit(enc::cmp_imm12(15, 0x13));
            self.emit_branch(BranchKind::Cond(Cond::Eq), fallback_target);
        }

        let rl = self.load_slot(alist_slot, 9);
        if rl != 9 {
            self.emit(enc::mov_reg(9, rl));
        }
        self.emit(enc::ldp_base(11, 12, 28, 0));
        self.emit(enc::ldp_base(13, 14, 28, 16));
        self.emit(enc::cmp_imm12(9, 2)); // NIL?
        let br_ret_nil_init = self.here();
        self.emit(0);

        // Branchless mixed-generation (Nursery + Old-Gen) fast loop.
        let loop_lbl = self.here();
        self.emit(enc::and_imm_0xf(15, 9));
        self.emit(enc::cmp_imm12(15, 1));
        self.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
        self.emit_preloaded_cons_pair(6, 9, 9, fallback_target);

        self.emit(enc::cmp_imm12(6, 2)); // NIL entry? skip
        let br_skip_entry = self.here();
        self.emit(0);
        self.emit(enc::and_imm_0xf(15, 6));
        self.emit(enc::cmp_imm12(15, 1));
        self.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
        self.emit_preloaded_cons_field(15, 6, 0, fallback_target); // x15 = car(entry)

        self.emit(enc::cmp_reg(15, 8));
        let br_match = self.here();
        self.emit(0);

        let skip_entry = self.here();
        self.code[br_skip_entry] = enc::b_cond_off(Cond::Eq, (skip_entry - br_skip_entry) as i32);
        self.emit(enc::cmp_imm12(9, 2));
        self.emit(enc::b_cond_off(
            Cond::Ne,
            -((self.here() - loop_lbl) as i32),
        ));
        let br_ret_nil_loop = self.here();
        self.emit(0);

        // Match! Store x6 (entry) or cdr(entry) = [x7, #8] to dst_slot.
        let match_found = self.here();
        self.code[br_match] = enc::b_cond_off(Cond::Eq, (match_found - br_match) as i32);
        let rd = self.dst_reg(dst_slot, 6);
        if cdr_only {
            self.emit(enc::ldr_uimm(rd, 7, 8));
        } else if rd != 6 {
            self.emit(enc::mov_reg(rd, 6));
        }
        self.finish_slot_write(dst_slot, rd);
        let br_done = self.here();
        self.emit(0);

        let ret_nil = self.here();
        self.code[br_ret_nil_init] = enc::b_cond_off(Cond::Eq, (ret_nil - br_ret_nil_init) as i32);
        self.code[br_ret_nil_loop] = enc::b_off((ret_nil - br_ret_nil_loop) as i32);
        let rd_nil = self.dst_reg(dst_slot, 6);
        self.emit(enc::movz(rd_nil, Value::NIL.0 as u16, 0));
        self.finish_slot_write(dst_slot, rd_nil);

        let done = self.here();
        self.code[br_done] = enc::b_off((done - br_done) as i32);
    }

    fn emit_rassoc_eq_p_flags(
        &mut self,
        key_slot: u16,
        alist_slot: u16,
        fallback_target: BranchTarget,
    ) {
        let rk = self.load_slot(key_slot, 8);
        if rk != 8 {
            self.emit(enc::mov_reg(8, rk));
        }
        let rl = self.load_slot(alist_slot, 9);
        if rl != 9 {
            self.emit(enc::mov_reg(9, rl));
        }
        self.emit(enc::ldp_base(11, 12, 28, 0));
        self.emit(enc::ldp_base(13, 14, 28, 16));
        self.emit(enc::cmp_imm12(9, 2)); // NIL?
        let br_not_found_init = self.here();
        self.emit(0);

        let loop_lbl = self.here();
        self.emit(enc::and_imm_0xf(15, 9));
        self.emit(enc::cmp_imm12(15, 1));
        self.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
        self.emit_preloaded_cons_pair(6, 9, 9, fallback_target); // x6 = pair, x9 = next

        self.emit(enc::cmp_imm12(6, 2)); // pair == NIL -> cdr(nil) == NIL (already 2 in x6)
        let br_pair_nil = self.here();
        self.emit(0);
        self.emit(enc::and_imm_0xf(15, 6));
        self.emit(enc::cmp_imm12(15, 1));
        self.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
        self.emit_preloaded_cons_field(6, 6, 8, fallback_target); // x6 = cdr(pair)

        let cmp_cdr = self.here();
        self.code[br_pair_nil] = enc::b_cond_off(Cond::Eq, (cmp_cdr - br_pair_nil) as i32);
        self.emit(enc::cmp_reg(6, 8));
        let br_done = self.here();
        self.emit(0);
        self.emit(enc::cmp_imm12(9, 2));
        self.emit(enc::b_cond_off(
            Cond::Ne,
            -((self.here() - loop_lbl) as i32),
        ));

        let not_found = self.here();
        self.code[br_not_found_init] =
            enc::b_cond_off(Cond::Eq, (not_found - br_not_found_init) as i32);
        // x9 == 2 (Value::NIL), so comparing with 0 clears Z (Cond::Ne).
        self.emit(enc::cmp_imm12(9, 0));

        let done = self.here();
        self.code[br_done] = enc::b_cond_off(Cond::Eq, (done - br_done) as i32);
    }

    fn emit_member2(&mut self, item_slot: u16, list_slot: u16, dst_slot: u16, next_pc: u32) {
        let fallback_target = self.push_fallback(
            host_op::FALLBACK_MEMBER2,
            FallbackArg::Slot(item_slot),
            Some(FallbackArg::Slot(list_slot)),
            dst_slot,
            next_pc,
        );
        let rk = self.load_slot(item_slot, 8);
        if rk != 8 {
            self.emit(enc::mov_reg(8, rk));
        }
        let rl = self.load_slot(list_slot, 9);
        if rl != 9 {
            self.emit(enc::mov_reg(9, rl));
        }
        // Bail to host if HeapNumber ((key & 7) == 7) or SingleFloat ((key & 0xff) == 0x13) requiring EQL value comparison.
        self.emit(enc::and_imm_0x7(15, 8));
        self.emit(enc::cmp_imm12(15, 7));
        self.emit_branch(BranchKind::Cond(Cond::Eq), fallback_target);
        self.emit(enc::and_imm_0xff(15, 8));
        self.emit(enc::cmp_imm12(15, 0x13));
        self.emit_branch(BranchKind::Cond(Cond::Eq), fallback_target);

        self.emit(enc::ldp_base(11, 12, 28, 0));
        self.emit(enc::ldp_base(13, 14, 28, 16));
        self.emit(enc::movz(5, 0, 0)); // step guard

        // If current tail (x9) == NIL, return NIL.
        self.emit(enc::cmp_imm12(9, Value::NIL.0 as u16));
        let br_ret_nil_init = self.here();
        self.emit(0);

        let loop_start = self.here();
        // Must be a cons cell (tag == 1), otherwise improper list -> fallback.
        self.emit(enc::and_imm_0xf(15, 9));
        self.emit(enc::cmp_imm12(15, 1));
        self.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);

        self.emit(enc::cmp_imm12(5, 4095));
        self.emit_branch(BranchKind::Cond(Cond::Eq), fallback_target);

        // Preloaded mixed-generation (Nursery + Old-Gen) pair load: x6 = car, x16 = cdr.
        self.emit_preloaded_cons_pair(6, 16, 9, fallback_target);

        // Compare element (x6) with item (x8).
        self.emit(enc::cmp_reg(6, 8));
        let br_match = self.here();
        self.emit(0);

        // Advance to cdr (x16) and loop while non-NIL.
        self.emit(enc::mov_reg(9, 16));
        self.emit(enc::add_x_imm12(5, 5, 1));
        self.emit(enc::cmp_imm12(9, Value::NIL.0 as u16));
        self.emit(enc::b_cond_off(
            Cond::Ne,
            -((self.here() - loop_start) as i32),
        ));
        let br_ret_nil_loop = self.here();
        self.emit(0);

        // Match! Store current cons tail (x9) to dst_slot.
        let match_lbl = self.here();
        self.code[br_match] = enc::b_cond_off(Cond::Eq, (match_lbl - br_match) as i32);
        let rd = self.dst_reg(dst_slot, 9);
        if rd != 9 {
            self.emit(enc::mov_reg(rd, 9));
        }
        self.finish_slot_write(dst_slot, rd);
        let br_done = self.here();
        self.emit(0);

        let ret_nil = self.here();
        self.code[br_ret_nil_init] = enc::b_cond_off(Cond::Eq, (ret_nil - br_ret_nil_init) as i32);
        self.code[br_ret_nil_loop] = enc::b_off((ret_nil - br_ret_nil_loop) as i32);
        let rd_nil = self.dst_reg(dst_slot, 9);
        self.emit(enc::movz(rd_nil, Value::NIL.0 as u16, 0));
        self.finish_slot_write(dst_slot, rd_nil);

        let done = self.here();
        self.code[br_done] = enc::b_off((done - br_done) as i32);
    }

    fn emit_last1(&mut self, list_slot: u16, return_pc: u32) {
        let fallback_target = self.push_fallback(
            host_op::FALLBACK_LAST1,
            FallbackArg::Slot(list_slot),
            None,
            list_slot,
            return_pc,
        );
        let rl = self.load_slot(list_slot, 9);
        if rl != 9 {
            self.emit(enc::mov_reg(9, rl));
        }
        self.emit(enc::and_imm_0xf(15, 9));
        self.emit(enc::cmp_imm12(15, 1)); // TAG_CONS
        let br_not_cons_init = self.here();
        self.emit(0);

        self.emit(enc::ldp_base(11, 12, 28, 0));
        self.emit(enc::ldp_base(13, 14, 28, 16));
        self.emit(enc::movz(5, 0, 0)); // step guard
        let loop_start = self.here();
        self.emit(enc::cmp_imm12(5, 4095));
        self.emit_branch(BranchKind::Cond(Cond::Eq), fallback_target);

        self.emit_preloaded_cons_field(16, 9, 8, fallback_target); // x16 = cdr(x9)
        self.emit(enc::and_imm_0xf(15, 16));
        self.emit(enc::cmp_imm12(15, 1));
        let br_done_loop = self.here();
        self.emit(0);
        self.emit(enc::mov_reg(9, 16));
        self.emit(enc::add_x_imm12(5, 5, 1));
        self.emit(enc::b_off(-((self.here() - loop_start) as i32)));

        let ret_cur = self.here();
        self.code[br_not_cons_init] =
            enc::b_cond_off(Cond::Ne, (ret_cur - br_not_cons_init) as i32);
        self.code[br_done_loop] = enc::b_cond_off(Cond::Ne, (ret_cur - br_done_loop) as i32);
        let rd = self.dst_reg(list_slot, 9);
        if rd != 9 {
            self.emit(enc::mov_reg(rd, 9));
        }
        self.finish_slot_write(list_slot, rd);
    }

    fn emit_fill_pointer(&mut self, vec_slot: u16, return_pc: u32) {
        let ra = self.load_slot(vec_slot, 9);
        let fallback_target = self.push_fallback(
            host_op::FILL_POINTER,
            FallbackArg::Slot(vec_slot),
            None,
            vec_slot,
            return_pc,
        );
        self.emit(enc::and_imm_0xf(15, ra));
        self.emit(enc::cmp_imm12(15, 4)); // TAG_VECTOR
        self.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
        self.emit(enc::lsr_32(11, ra)); // x11 = v_idx
        self.emit(enc::ldr_w_uimm(12, 28, 108)); // ctx.vec_fps_len
        self.emit(enc::cmp_reg(11, 12));
        self.emit_branch(BranchKind::Cond(Cond::Hs), fallback_target);
        self.emit(enc::ldr_uimm(14, 28, 112)); // ctx.vec_fps_ptr
        self.emit(enc::ldrsw_reg_lsl2(11, 14, 11)); // fp = vec_fps[v_idx] as i64
        self.emit(enc::cmp_imm12(11, 0));
        self.emit_branch(BranchKind::Cond(Cond::Lt), fallback_target);
        let rd = self.dst_reg(vec_slot, 11);
        self.emit(enc::lsl_imm(rd, 11, 3));
        self.finish_slot_write(vec_slot, rd);
    }

    fn emit_cold_stub(&mut self, stub: ColdStub) {
        match stub {
            ColdStub::ConsNil {
                val_slot,
                cur_reg,
                fallback_target,
                return_pc,
            } => {
                let r_val = if cur_reg == 9 {
                    9
                } else {
                    self.load_slot(val_slot, 9)
                };
                self.emit(enc::cmp_imm12(r_val, 2));
                self.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
                let rd = self.dst_reg(val_slot, 9);
                self.emit(enc::movz(rd, 2, 0));
                self.finish_slot_write(val_slot, rd);
                self.emit_branch(BranchKind::UncondB, BranchTarget::Op(return_pc));
            }
            ColdStub::ConsNilOrOld {
                val_slot,
                field_byte_off,
                known_non_nil,
                fallback_target,
                return_pc,
            } => {
                let r_val = self.load_slot(val_slot, 9);
                let rd = self.dst_reg(val_slot, 9);
                if !known_non_nil {
                    self.emit(enc::cmp_imm12(r_val, 2)); // Value::NIL
                    let br_not_nil = self.here();
                    self.emit(0);
                    self.emit(enc::movz(rd, 2, 0));
                    self.finish_slot_write(val_slot, rd);
                    self.emit_branch(BranchKind::UncondB, BranchTarget::Op(return_pc));
                    let chk_old = self.here();
                    self.code[br_not_nil] =
                        enc::b_cond_off(Cond::Ne, (chk_old - br_not_nil) as i32);
                }
                self.emit(enc::and_imm_0xf(15, r_val));
                self.emit(enc::cmp_imm12(15, 1));
                self.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
                self.emit(enc::lsr_32(10, r_val));
                self.emit_arena_field_load(rd, 24, 16, field_byte_off, fallback_target);
                self.finish_slot_write(val_slot, rd);
                self.emit_branch(BranchKind::UncondB, BranchTarget::Op(return_pc));
            }
            ColdStub::FloatBin {
                kind,
                dst_slot,
                lhs_slot,
                rhs,
                fallback_target,
                return_pc,
            } => {
                self.emit_float_bin_body(kind, dst_slot, lhs_slot, rhs, fallback_target);
                self.emit_branch(BranchKind::UncondB, BranchTarget::Op(return_pc));
            }
            ColdStub::HostFallback {
                kind,
                op_arg,
                arg0,
                arg1,
                arg_base_range,
                dst_slot,
                branch_after,
                return_pc,
            } => {
                self.emit_host_call_raw(kind, op_arg, arg0, arg1, arg_base_range);
                if let Some(dst) = dst_slot {
                    self.store_slot(dst, 0);
                }
                if let Some(br) = branch_after {
                    self.emit(enc::cmp_imm12(0, 2)); // Value::NIL
                    match br {
                        FallbackBranch::JumpIfFalse(target) => {
                            self.emit_branch(BranchKind::Cond(Cond::Eq), BranchTarget::Op(target));
                        }
                        FallbackBranch::JumpIfTrue(target) => {
                            self.emit_branch(BranchKind::Cond(Cond::Ne), BranchTarget::Op(target));
                        }
                    }
                }
                self.emit_branch(BranchKind::UncondB, BranchTarget::Op(return_pc));
            }
            ColdStub::ScharEqConst {
                seq_slot,
                idx_slot,
                ch_byte,
                dst_slot,
                branch_after,
                return_pc,
            } => {
                self.emit_host_call_raw(
                    host_op::FALLBACK_SCHAR,
                    0,
                    Some(FallbackArg::Slot(seq_slot)),
                    Some(FallbackArg::Slot(idx_slot)),
                    None,
                );
                let ch_val = (u64::from(ch_byte) << 8) | 0x03;
                self.emit_mov_imm64(15, ch_val);
                self.emit(enc::cmp_reg(0, 15));
                if let Some((br_cond, br_target)) = branch_after {
                    self.emit_branch(BranchKind::Cond(br_cond), BranchTarget::Op(br_target));
                } else {
                    self.emit_select_bool(dst_slot, Cond::Eq);
                }
                self.emit_branch(BranchKind::UncondB, BranchTarget::Op(return_pc));
            }
            ColdStub::ScharEqUpval {
                seq_slot,
                idx_slot,
                up_idx,
                dst_slot,
                branch_after,
                return_pc,
            } => {
                self.emit_host_call_raw(
                    host_op::FALLBACK_SCHAR,
                    0,
                    Some(FallbackArg::Slot(seq_slot)),
                    Some(FallbackArg::Slot(idx_slot)),
                    None,
                );
                self.emit(enc::ldr_uimm(13, 28, 192)); // cur_upvals_ptr
                if up_idx < 1024 {
                    self.emit(enc::ldr_uimm(15, 13, up_idx * 8));
                } else {
                    self.emit(enc::movz(10, up_idx, 0));
                    self.emit(enc::ldr_x_reg_lsl3(15, 13, 10));
                }
                self.store_slot(dst_slot, 0);
                self.store_slot(dst_slot + 1, 15);
                self.emit(enc::and_imm_0xff(14, 15));
                self.emit(enc::cmp_imm12(14, 0x03));
                let br_not_char = self.here();
                self.emit(0);
                self.emit(enc::and_imm_0xff(14, 0));
                self.emit(enc::cmp_imm12(14, 0x03));
                let br_not_char2 = self.here();
                self.emit(0);
                self.emit(enc::cmp_reg(0, 15));
                if let Some((br_cond, br_target)) = branch_after {
                    self.emit_branch(BranchKind::Cond(br_cond), BranchTarget::Op(br_target));
                } else {
                    self.emit_select_bool(dst_slot, Cond::Eq);
                }
                self.emit_branch(BranchKind::UncondB, BranchTarget::Op(return_pc));
                let lbl_fb = self.here();
                self.code[br_not_char] = enc::b_cond_off(Cond::Ne, (lbl_fb - br_not_char) as i32);
                self.code[br_not_char2] = enc::b_cond_off(Cond::Ne, (lbl_fb - br_not_char2) as i32);
                self.emit_host_call_raw(
                    host_op::FALLBACK_CHAR_EQ2,
                    0,
                    Some(FallbackArg::Slot(dst_slot)),
                    Some(FallbackArg::Slot(dst_slot + 1)),
                    None,
                );
                if let Some((br_cond, br_target)) = branch_after {
                    self.emit(enc::cmp_imm12(0, Value::NIL.0 as u16));
                    let c = if matches!(br_cond, Cond::Eq) {
                        Cond::Ne
                    } else {
                        Cond::Eq
                    };
                    self.emit_branch(BranchKind::Cond(c), BranchTarget::Op(br_target));
                } else {
                    self.store_slot(dst_slot, 0);
                }
                self.emit_branch(BranchKind::UncondB, BranchTarget::Op(return_pc));
            }
            ColdStub::ScharPred {
                seq_slot,
                idx_slot,
                pred,
                dst_slot,
                branch_after,
                return_pc,
            } => {
                self.emit_host_call_raw(
                    host_op::FALLBACK_SCHAR,
                    0,
                    Some(FallbackArg::Slot(seq_slot)),
                    Some(FallbackArg::Slot(idx_slot)),
                    None,
                );
                self.store_slot(dst_slot, 0);
                let pred_kind = match pred {
                    CharPredKind::Digit => host_op::FALLBACK_CHAR_PRED_DIGIT,
                    CharPredKind::Alpha => host_op::FALLBACK_CHAR_PRED_ALPHA,
                    CharPredKind::Alphanumeric => host_op::FALLBACK_CHAR_PRED_ALNUM,
                };
                self.emit_host_call_raw(
                    pred_kind,
                    0,
                    Some(FallbackArg::Slot(dst_slot)),
                    None,
                    None,
                );
                if let Some(br) = branch_after {
                    self.emit(enc::cmp_imm12(0, 2)); // Value::NIL
                    match br {
                        FallbackBranch::JumpIfFalse(target) => {
                            self.emit_branch(BranchKind::Cond(Cond::Eq), BranchTarget::Op(target));
                        }
                        FallbackBranch::JumpIfTrue(target) => {
                            self.emit_branch(BranchKind::Cond(Cond::Ne), BranchTarget::Op(target));
                        }
                    }
                } else {
                    self.store_slot(dst_slot, 0);
                }
                self.emit_branch(BranchKind::UncondB, BranchTarget::Op(return_pc));
            }
            ColdStub::FusedArefMulAdd {
                acc,
                vec_a,
                vec_b,
                idx,
                return_pc,
            } => {
                self.emit(enc::ldr_uimm(15, 28, 64)); // ctx.host_fn
                self.emit(enc::cmp_imm12(15, 0));
                self.emit_branch(BranchKind::Cond(Cond::Eq), BranchTarget::Deopt);
                for (i, slot) in [acc, vec_a, idx, vec_b].into_iter().enumerate() {
                    let r = self.load_slot(slot, 9);
                    self.emit(enc::str_uimm(r, 31, self.host_args_base + (i as u16) * 8));
                }
                self.emit(enc::mov_reg(0, 28));
                self.emit_mov_imm64(1, u64::from(host_op::FALLBACK_FUSED_AREF_MUL_ADD));
                self.emit_mov_imm64(2, 0);
                self.emit(enc::add_x_imm12(3, 31, self.host_args_base));
                self.emit(enc::movz(4, 4, 0));
                self.emit(enc::add_x_imm12(5, 31, self.host_out_off));
                self.emit(enc::ldr_uimm(15, 28, 64));
                self.emit(enc::blr_reg(15));
                self.emit(enc::cmp_w_imm12(0, 0));
                self.emit_branch(BranchKind::Cond(Cond::Ne), BranchTarget::Deopt);
                self.emit(enc::ldr_uimm(0, 31, self.host_out_off));
                self.store_slot(acc, 0);
                self.emit_branch(BranchKind::UncondB, BranchTarget::Op(return_pc));
            }
            ColdStub::BoxF64 {
                d_reg,
                dst_slot,
                resume_word,
            } => {
                self.emit(enc::ldr_uimm(15, 28, 64)); // ctx.host_fn
                self.emit(enc::cmp_imm12(15, 0));
                self.emit_branch(BranchKind::Cond(Cond::Eq), BranchTarget::Deopt);
                self.emit(enc::fmov_x_from_d(9, d_reg));
                self.emit(enc::str_uimm(9, 31, self.host_args_base));
                self.emit(enc::mov_reg(0, 28));
                self.emit_mov_imm64(1, u64::from(host_op::BOX_F64));
                self.emit_mov_imm64(2, 0);
                self.emit(enc::add_x_imm12(3, 31, self.host_args_base));
                self.emit(enc::movz(4, 1, 0));
                self.emit(enc::add_x_imm12(5, 31, self.host_out_off));
                self.emit(enc::ldr_uimm(15, 28, 64));
                self.emit(enc::blr_reg(15));
                self.emit(enc::cmp_w_imm12(0, 0));
                self.emit_branch(BranchKind::Cond(Cond::Ne), BranchTarget::Deopt);
                self.emit(enc::ldr_uimm(0, 31, self.host_out_off));
                self.store_slot(dst_slot, 0);
                self.emit_branch(BranchKind::UncondB, BranchTarget::Word(resume_word));
            }
        }
    }

    fn emit_box_f64_to_slot(&mut self, d_reg: u8, dst_slot: u16) {
        self.emit(enc::ldr_w_uimm(11, 28, 48)); // floats_len
        self.emit(enc::ldr_w_uimm(12, 28, 52)); // floats_cap
        self.emit(enc::cmp_w_reg(11, 12));
        let br_cold = self.here();
        self.emit(0);
        self.emit(enc::ldr_uimm(13, 28, 40)); // floats_ptr
        self.emit(enc::add_lsl(13, 13, 11, 3));
        self.emit(enc::str_d_uimm(d_reg, 13, 0));
        self.emit(enc::add_w_imm12(12, 11, 1));
        self.emit(enc::str_w_uimm(12, 28, 48));
        let rd = self.dst_reg(dst_slot, 11);
        self.emit(enc::lsl_32(11, 11));
        self.emit(enc::add_x_imm12(rd, 11, 0x0007));
        self.finish_slot_write(dst_slot, rd);
        let resume_word = self.here();
        let cold_id = self.push_cold(ColdStub::BoxF64 {
            d_reg,
            dst_slot,
            resume_word,
        });
        self.patches.push(BranchPatch {
            word_idx: br_cold,
            kind: BranchKind::Cond(Cond::Hs),
            target: BranchTarget::Cold(cold_id),
        });
    }

    fn emit_box_f64_mask(&mut self, mask: u64, slot_to_dreg: &[Option<u8>]) {
        let mut m = mask;
        while m != 0 {
            let s = m.trailing_zeros() as usize;
            m &= m - 1;
            if let Some(&Some(dr)) = slot_to_dreg.get(s) {
                self.emit_box_f64_to_slot(dr, s as u16);
            }
        }
    }

    fn emit_load_x64_literal(&mut self, bits: u64, xd: u8) {
        let lit_idx = if let Some(i) = self.f64_literals.iter().position(|&b| b == bits) {
            i
        } else {
            let i = self.f64_literals.len();
            self.f64_literals.push(bits);
            i
        };
        let word_idx = self.here();
        self.x64_lit_patches.push((word_idx, xd, lit_idx));
        self.emit(0);
    }

    /// Emit shared hash-table descriptor load, test/key guard, and `Heap::mix64(key)` into `x14`.
    /// Leaves `x9 = key`, `x11 = buckets_ptr`, `x12 = entries_ptr`, `w13 = buckets_mask`,
    /// `x14 = hash`, `x17 = &ht_descs[ht_idx]`.
    fn emit_ht_setup_and_hash(
        &mut self,
        key_slot: u16,
        ht_slot: u16,
        fallback_target: BranchTarget,
        empty_is_miss: bool,
    ) -> Option<usize> {
        let r_key = self.load_slot(key_slot, 9);
        if r_key != 9 {
            self.emit(enc::mov_reg(9, r_key));
        }
        let r_ht = self.load_slot(ht_slot, 17);
        // Check ht is Tag::Vector subtype 9 (`(val & 0xfff) == 0x904`)
        self.emit(enc::and_imm_0xfff(15, r_ht));
        self.emit(enc::cmp_imm12(15, 0x904));
        self.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
        self.emit(enc::lsr_32(15, r_ht)); // w15 = ht_idx
        self.emit(enc::ldr_w_uimm(14, 28, 240)); // ctx.ht_descs_len
        self.emit(enc::cmp_w_reg(15, 14));
        self.emit_branch(BranchKind::Cond(Cond::Hs), fallback_target);
        self.emit(enc::ldr_uimm(17, 28, 232)); // ctx.ht_descs_ptr
        self.emit(enc::add_lsl(17, 17, 15, 5)); // &ht_descs[ht_idx] (32 bytes each)

        // Check test_kind (0=Eq, 1=Eql, 2=Equal, 3=Equalp) & key is immediate for Eql/Equal
        self.emit(enc::ldr_w_uimm(15, 17, 28));
        let br_eq_ok = self.here();
        self.emit(0); // cbz w15, key_ok
        self.emit(enc::cmp_w_imm12(15, 3));
        self.emit_branch(BranchKind::Cond(Cond::Eq), fallback_target);
        self.emit(enc::tst_imm7(9)); // Fixnum?
        let br_fix_ok = self.here();
        self.emit(0);
        self.emit(enc::and_imm_0xf(15, 9));
        self.emit(enc::cmp_imm12(15, 2)); // Symbol?
        let br_sym_ok = self.here();
        self.emit(0);
        self.emit(enc::and_imm_0xff(15, 9));
        self.emit(enc::cmp_imm12(15, 0x03)); // Char?
        let br_char_ok = self.here();
        self.emit(0);
        self.emit(enc::cmp_imm12(15, 0x23)); // ShortStr? (matches Heap::hash_bytes for len <= 6)
        self.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);

        let key_ok = self.here();
        self.code[br_eq_ok] = enc::cbz_w(15, (key_ok - br_eq_ok) as i32);
        self.code[br_fix_ok] = enc::b_cond_off(Cond::Eq, (key_ok - br_fix_ok) as i32);
        self.code[br_sym_ok] = enc::b_cond_off(Cond::Eq, (key_ok - br_sym_ok) as i32);
        self.code[br_char_ok] = enc::b_cond_off(Cond::Eq, (key_ok - br_char_ok) as i32);

        self.emit(enc::ldp_base(11, 12, 17, 0)); // x11 = buckets_ptr, x12 = entries_ptr
        self.emit(enc::ldr_w_uimm(13, 17, 16)); // w13 = buckets_mask
        let br_empty = if empty_is_miss {
            let idx = self.here();
            self.emit(0); // cbz w13, miss
            Some(idx)
        } else {
            self.emit(enc::cmp_w_imm12(13, 0));
            self.emit_branch(BranchKind::Cond(Cond::Eq), fallback_target);
            None
        };

        // Heap::mix64(x9) -> x14 (exact bit-for-bit match with rucl_core::Heap::mix64!)
        self.emit_load_x64_literal(0x9e37_79b9_7f4a_7c15, 15);
        self.emit(enc::mul_reg(14, 9, 15));
        self.emit(enc::eor_lsr(14, 14, 14, 30));
        self.emit_load_x64_literal(0xbf58_476d_1ce4_e5b9, 15);
        self.emit(enc::mul_reg(14, 14, 15));
        self.emit(enc::eor_lsr(14, 14, 14, 27));
        br_empty
    }

    /// Zero-FFI inline ARM64 `GETHASH` (2-arg or 3-arg) with optional `(values val found-p)` via `ctx.mv_val1`.
    #[allow(clippy::too_many_arguments)]
    fn emit_inline_gethash(
        &mut self,
        key_slot: u16,
        ht_slot: u16,
        def_slot: Option<u16>,
        dst_slot: u16,
        emit_mv: bool,
        fallback_target: BranchTarget,
    ) {
        let br_empty = self.emit_ht_setup_and_hash(key_slot, ht_slot, fallback_target, true);

        // Open-addressed linear probe: slot = hash & mask
        self.emit(enc::and_w_reg(10, 14, 13));
        let probe = self.here();
        self.emit(enc::ldr_w_reg_lsl2(15, 11, 10)); // w15 = buckets[slot]
        let br_miss = self.here();
        self.emit(0); // cbz w15, miss
        self.emit(enc::cmn_w_imm12(15, 1)); // tombstone (u32::MAX)?
        let br_tomb = self.here();
        self.emit(0); // b.eq next_slot
        self.emit(enc::sub_w_imm12(15, 15, 1)); // e_idx = b - 1
        self.emit(enc::add_lsl(16, 15, 15, 1)); // e_idx * 3
        self.emit(enc::add_lsl(16, 12, 16, 3)); // &entries[e_idx] (24 bytes each)
        self.emit(enc::ldp_base(7, 6, 16, 0)); // x7 = entry.hash, x6 = entry.key
        self.emit(enc::cmp_reg(7, 14));
        let br_hash_ne = self.here();
        self.emit(0); // b.ne next_slot
        self.emit(enc::cmp_reg(6, 9));
        let br_hit = self.here();
        self.emit(0); // b.eq hit
        // Exact hash match with different raw key: if entry.key is a Vector (tag 4), it may be
        // an EQUAL mutable heap string with len <= 6 -> fall back to Rust for exact comparison.
        self.emit(enc::and_imm_0xf(7, 6));
        self.emit(enc::cmp_imm12(7, 4));
        self.emit_branch(BranchKind::Cond(Cond::Eq), fallback_target);
        let next_slot = self.here();
        self.code[br_hash_ne] = enc::b_cond_off(Cond::Ne, (next_slot - br_hash_ne) as i32);
        self.code[br_tomb] = enc::b_cond_off(Cond::Eq, (next_slot - br_tomb) as i32);
        self.emit(enc::add_w_imm12(10, 10, 1));
        self.emit(enc::and_w_reg(10, 10, 13));
        self.emit(enc::b_off(probe.wrapping_sub(self.here()) as i32));

        // Hit: load entry.val, optionally set mv_val1 = T, mv_active = 2
        let hit_lbl = self.here();
        self.code[br_hit] = enc::b_cond_off(Cond::Eq, (hit_lbl - br_hit) as i32);
        let rd_hit = self.dst_reg(dst_slot, 14);
        self.emit(enc::ldr_uimm(rd_hit, 16, 16));
        self.finish_slot_write(dst_slot, rd_hit);
        if emit_mv {
            self.emit_mov_imm64(15, Value::T.0);
            self.emit(enc::str_uimm(15, 28, 224)); // ctx.mv_val1 = T
            self.emit(enc::movz(15, 2, 0));
            self.emit(enc::str_w_uimm(15, 28, 76)); // ctx.mv_active = 2
        }
        let br_done = self.here();
        self.emit(0);

        // Miss: load default (or NIL), optionally set mv_val1 = NIL, mv_active = 2
        let miss_lbl = self.here();
        if let Some(br_e) = br_empty {
            self.code[br_e] = enc::cbz_w(13, (miss_lbl - br_e) as i32);
        }
        self.code[br_miss] = enc::cbz_w(15, (miss_lbl - br_miss) as i32);
        let rd_miss = self.dst_reg(dst_slot, 14);
        if let Some(ds) = def_slot {
            let r_def = self.load_slot(ds, rd_miss);
            if r_def != rd_miss {
                self.emit(enc::mov_reg(rd_miss, r_def));
            }
        } else {
            self.emit(enc::movz(rd_miss, Value::NIL.0 as u16, 0));
        }
        self.finish_slot_write(dst_slot, rd_miss);
        if emit_mv {
            self.emit(enc::movz(15, Value::NIL.0 as u16, 0));
            self.emit(enc::str_uimm(15, 28, 224)); // ctx.mv_val1 = NIL
            self.emit(enc::movz(15, 2, 0));
            self.emit(enc::str_w_uimm(15, 28, 76)); // ctx.mv_active = 2
        }

        let done_lbl = self.here();
        self.code[br_done] = enc::b_off((done_lbl - br_done) as i32);
    }

    /// Zero-FFI inline ARM64 `(SETF (GETHASH key ht) val)` (in-place update + bump-insert while
    /// `entries_len < entries_cap`; falls back to Rust only on rehash, empty table, or tombstone).
    fn emit_inline_set_gethash(
        &mut self,
        key_slot: u16,
        ht_slot: u16,
        val_slot: u16,
        dst_slot: u16,
        fallback_target: BranchTarget,
    ) {
        let _ = self.emit_ht_setup_and_hash(key_slot, ht_slot, fallback_target, false);

        // Open-addressed linear probe: slot = hash & mask
        self.emit(enc::and_w_reg(10, 14, 13));
        let probe = self.here();
        self.emit(enc::ldr_w_reg_lsl2(15, 11, 10));
        let br_empty = self.here();
        self.emit(0); // cbz w15, insert_new
        self.emit(enc::cmn_w_imm12(15, 1)); // tombstone -> fallback so Rust decrements tombstones
        self.emit_branch(BranchKind::Cond(Cond::Eq), fallback_target);
        self.emit(enc::sub_w_imm12(15, 15, 1));
        self.emit(enc::add_lsl(16, 15, 15, 1));
        self.emit(enc::add_lsl(16, 12, 16, 3));
        self.emit(enc::ldp_base(7, 6, 16, 0));
        self.emit(enc::cmp_reg(7, 14));
        let br_set_hash_ne = self.here();
        self.emit(0); // b.ne next_slot
        self.emit(enc::cmp_reg(6, 9));
        let br_hit = self.here();
        self.emit(0); // b.eq overwrite
        self.emit(enc::and_imm_0xf(7, 6));
        self.emit(enc::cmp_imm12(7, 4));
        self.emit_branch(BranchKind::Cond(Cond::Eq), fallback_target);
        let set_next_slot = self.here();
        self.code[br_set_hash_ne] =
            enc::b_cond_off(Cond::Ne, (set_next_slot - br_set_hash_ne) as i32);
        self.emit(enc::add_w_imm12(10, 10, 1));
        self.emit(enc::and_w_reg(10, 10, 13));
        self.emit(enc::b_off(probe.wrapping_sub(self.here()) as i32));

        // Insert new entry at `entries[entries_len]` and `buckets[slot] = entries_len + 1`
        let ins_lbl = self.here();
        self.code[br_empty] = enc::cbz_w(15, (ins_lbl - br_empty) as i32);
        self.emit(enc::ldp_w_base(7, 6, 17, 20)); // w7 = entries_len, w6 = entries_cap
        self.emit(enc::cmp_w_reg(7, 6));
        self.emit_branch(BranchKind::Cond(Cond::Hs), fallback_target);
        self.emit(enc::add_lsl(16, 7, 7, 1)); // e_idx * 3
        self.emit(enc::add_lsl(16, 12, 16, 3)); // &entries[e_idx]
        let r_val_ins = self.load_slot(val_slot, 0);
        self.emit(enc::stp_base(14, 9, 16, 0)); // entry.hash = hash, entry.key = key
        self.emit(enc::str_uimm(r_val_ins, 16, 16)); // entry.val = val
        self.emit(enc::add_w_imm12(7, 7, 1)); // new_len = e_idx + 1
        self.emit(enc::str_w_uimm(7, 17, 20)); // desc.entries_len = new_len
        self.emit(enc::str_w_reg_lsl2(7, 11, 10)); // buckets[slot] = e_idx + 1
        // Record `ht_idx` in `ctx.ht_dirty_buf[0..8]` (count in `ctx.ht_dirty`, `u32::MAX` on overflow).
        self.emit(enc::ldr_uimm(14, 28, 232)); // ctx.ht_descs_ptr
        self.emit(enc::sub_reg(14, 17, 14));
        self.emit(enc::lsr_imm(14, 14, 5)); // w14 = ht_idx
        self.emit(enc::ldr_w_uimm(15, 28, 244)); // w15 = count (0..=8 or u32::MAX)
        self.emit(enc::cmp_w_imm12(15, 8));
        let br_overflow = self.here();
        self.emit(0); // b.hs overflow_or_already_overflowed
        let br_empty = self.here();
        self.emit(0); // cbz w15, push_it
        self.emit(enc::sub_w_imm12(16, 15, 1)); // w16 = count - 1
        self.emit(enc::add_lsl(16, 28, 16, 2)); // x16 = x28 + (count - 1)*4
        self.emit(enc::ldr_w_uimm(16, 16, 264)); // w16 = ht_dirty_buf[count - 1]
        self.emit(enc::cmp_w_reg(16, 14));
        let br_same = self.here();
        self.emit(0); // b.eq store_dirty_done
        let push_it = self.here();
        self.code[br_empty] = enc::cbz_w(15, (push_it - br_empty) as i32);
        self.emit(enc::add_lsl(16, 28, 15, 2)); // x16 = x28 + count*4
        self.emit(enc::str_w_uimm(14, 16, 264)); // ht_dirty_buf[count] = ht_idx
        self.emit(enc::add_w_imm12(15, 15, 1));
        self.emit(enc::str_w_uimm(15, 28, 244)); // count += 1
        let br_dirty_done = self.here();
        self.emit(0); // b store_dirty_done
        let lbl_overflow = self.here();
        self.code[br_overflow] = enc::b_cond_off(Cond::Hs, (lbl_overflow - br_overflow) as i32);
        self.emit(enc::movn(14, 0, 0)); // low 32 bits = u32::MAX
        self.emit(enc::str_w_uimm(14, 28, 244));
        let store_dirty_done = self.here();
        self.code[br_same] = enc::b_cond_off(Cond::Eq, (store_dirty_done - br_same) as i32);
        self.code[br_dirty_done] = enc::b_off((store_dirty_done - br_dirty_done) as i32);
        self.store_slot(dst_slot, r_val_ins);
        let br_done = self.here();
        self.emit(0);

        // Overwrite existing entry.val
        let hit_lbl = self.here();
        self.code[br_hit] = enc::b_cond_off(Cond::Eq, (hit_lbl - br_hit) as i32);
        let r_val_hit = self.load_slot(val_slot, 0);
        self.emit(enc::str_uimm(r_val_hit, 16, 16));
        self.store_slot(dst_slot, r_val_hit);

        let done_lbl = self.here();
        self.code[br_done] = enc::b_off((done_lbl - br_done) as i32);
        self.clear_mv_if_needed();
    }

    fn emit_load_f64_const_to_dreg(&mut self, val: Value, dd: u8, float_pool: &[f64]) {
        let idx = (val.0 >> 32) as usize;
        if let Some(&fval) = float_pool.get(idx) {
            let bits = fval.to_bits();
            if bits == 0 {
                // +0.0d0 -> single-instruction FMOV Dd, XZR
                self.emit(enc::fmov_d_from_x(dd, 31));
                return;
            }
            if let Some(imm8) = enc::encode_fp_imm8(fval) {
                // ARM64 8-bit FP immediate (e.g. ±1.0, ±2.0, ±0.5, ±0.125) -> 1 instruction!
                self.emit(enc::fmov_d_imm8(dd, imm8));
                return;
            }
            // Arbitrary f64 -> PC-relative LDR Dd, [PC, #off] from code-adjacent literal pool!
            let lit_idx = if let Some(i) = self.f64_literals.iter().position(|&b| b == bits) {
                i
            } else {
                let i = self.f64_literals.len();
                self.f64_literals.push(bits);
                i
            };
            let word_idx = self.here();
            self.f64_lit_patches.push((word_idx, dd, lit_idx));
            self.emit(0);
            return;
        }
        self.emit_mov_imm64(14, idx as u64);
        self.emit(enc::ldr_uimm(15, 28, 40)); // floats_ptr
        self.emit(enc::add_lsl(15, 15, 14, 3));
        self.emit(enc::ldr_d_uimm(dd, 15, 0));
    }

    fn emit_load_operand_as_unboxed_f64(
        &mut self,
        slot: u16,
        cur_f64: u64,
        slot_to_dreg: &[Option<u8>],
        dd: u8,
    ) -> u8 {
        if slot < 64
            && (cur_f64 & (1_u64 << slot)) != 0
            && let Some(&Some(dr)) = slot_to_dreg.get(usize::from(slot))
        {
            return dr;
        }
        // Guaranteed fixnum by dataflow when paired with an f64 operand.
        let rx = self.load_slot(slot, 9);
        self.emit(enc::asr_imm(14, rx, 3));
        self.emit(enc::scvtf_d_from_x(dd, 14));
        dd
    }

    fn emit_box_f64_inputs_for_op(
        &mut self,
        op: JitOp,
        d: u16,
        cur_f64: u64,
        slot_to_dreg: &[Option<u8>],
    ) {
        if cur_f64 == 0 {
            return;
        }
        let mut read_mask = 0_u64;
        let mut mark = |s: u16| {
            if s < 64 {
                read_mask |= 1_u64 << s;
            }
        };
        match op {
            JitOp::Const(_)
            | JitOp::Nil
            | JitOp::True
            | JitOp::Pop
            | JitOp::Truncate(_)
            | JitOp::Jump(_)
            | JitOp::GetGlobal(_)
            | JitOp::GetUpval(_)
            | JitOp::GetFlatUpval(_)
            | JitOp::AddConstUpval { .. }
            | JitOp::ClearMV
            | JitOp::UnbindDynamic(_)
            | JitOp::BindMV1 => {}
            JitOp::Dup
            | JitOp::SetLocal(_)
            | JitOp::PopSetLocal(_)
            | JitOp::SetCellLocal(_)
            | JitOp::SetUpval(_)
            | JitOp::SetGlobal(_)
            | JitOp::BindDynamic(_)
            | JitOp::JumpIfNil(_)
            | JitOp::JumpIfTruthy(_)
            | JitOp::Zerop
            | JitOp::Minusp
            | JitOp::Plusp
            | JitOp::Abs
            | JitOp::Integerp
            | JitOp::Car
            | JitOp::Cdr
            | JitOp::Cadr
            | JitOp::Caddr
            | JitOp::Consp
            | JitOp::Listp
            | JitOp::Length
            | JitOp::FillPointer
            | JitOp::CharCode
            | JitOp::CodeChar
            | JitOp::CharCase { .. }
            | JitOp::CharPred(_)
            | JitOp::Nreverse
            | JitOp::InstanceSlotGet(_)
            | JitOp::ClosSlotRead { .. }
            | JitOp::InstanceOfP(_)
            | JitOp::Last1
            | JitOp::Not
            | JitOp::Atom
            | JitOp::Symbolp
            | JitOp::Functionp
            | JitOp::Characterp
            | JitOp::Stringp
            | JitOp::TrimLocals(_)
            | JitOp::Return => {
                if d >= 1 {
                    mark(d - 1);
                }
            }
            JitOp::GetLocal(s)
            | JitOp::GetCellLocal(s)
            | JitOp::JumpIfBound { slot: s, .. }
            | JitOp::AddLocalConst { slot: s, .. }
            | JitOp::SubLocalConst { slot: s, .. }
            | JitOp::AddConstAssignLocal { dst: s, .. }
            | JitOp::SubConstAssignLocal { dst: s, .. }
            | JitOp::JumpIfNotCmpLocalConst { lhs: s, .. }
            | JitOp::ConsStep { cur_slot: s, .. } => {
                mark(s);
            }
            JitOp::AddLocalLocal { lhs, rhs }
            | JitOp::SubLocalLocal { lhs, rhs }
            | JitOp::AddAssignLocal { dst: lhs, rhs }
            | JitOp::JumpIfNotCmpLocal { lhs, rhs, .. } => {
                mark(lhs);
                mark(rhs);
            }
            JitOp::FusedArefMulAddLocal {
                acc,
                vec_a,
                vec_b,
                idx,
            } => {
                mark(acc);
                mark(vec_a);
                mark(vec_b);
                mark(idx);
            }
            JitOp::Add2
            | JitOp::Sub2
            | JitOp::Mul2
            | JitOp::Div2
            | JitOp::Ash
            | JitOp::Logand2
            | JitOp::Logior2
            | JitOp::Logxor2
            | JitOp::Mod2
            | JitOp::Rem2
            | JitOp::Truncate2
            | JitOp::Floor2
            | JitOp::Max2
            | JitOp::Min2
            | JitOp::Schar
            | JitOp::Aref
            | JitOp::InstanceSlotSet { .. }
            | JitOp::SetCar
            | JitOp::SetCdr
            | JitOp::Cmp2(_)
            | JitOp::Eq2
            | JitOp::Logbitp
            | JitOp::Eql2
            | JitOp::CharEq2
            | JitOp::StrEq2
            | JitOp::Position2
            | JitOp::Member2
            | JitOp::Assoc
            | JitOp::RassocEqP
            | JitOp::Nth
            | JitOp::Cons => {
                if d >= 2 {
                    mark(d - 2);
                    mark(d - 1);
                }
            }
            JitOp::SetElem(_) => {
                if d >= 3 {
                    mark(d - 3);
                    mark(d - 2);
                    mark(d - 1);
                }
            }
            JitOp::Subseq { has_end } => {
                let n = if has_end { 3 } else { 2 };
                for k in 1..=n {
                    if d >= k {
                        mark(d - k);
                    }
                }
            }
            JitOp::CallIndirect(argc) | JitOp::CallDirectClosure { argc, .. } => {
                let n = u16::from(argc) + 1;
                for k in 1..=n {
                    if d >= k {
                        mark(d - k);
                    }
                }
            }
            JitOp::CallSelf(argc)
            | JitOp::TailCallSelf(argc)
            | JitOp::CallExtern { argc, .. }
            | JitOp::CallExternPadded { argc, .. }
            | JitOp::HostCall { argc, .. }
            | JitOp::CallGeneric { argc, .. } => {
                let n = u16::from(argc);
                for k in 1..=n {
                    if d >= k {
                        mark(d - k);
                    }
                }
            }
        }
        let to_box = cur_f64 & read_mask;
        if to_box != 0 {
            self.emit_box_f64_mask(to_box, slot_to_dreg);
        }
    }
}

fn depth_mask(depth: Option<u16>) -> u64 {
    let Some(d) = depth else {
        return 0;
    };
    if d >= 64 {
        u64::MAX
    } else {
        (1_u64 << d) - 1
    }
}

fn compute_unboxed_f64_plan(
    program: &JitProgram,
    layout: &VerifiedLayout,
) -> (Vec<Option<u8>>, u16, Vec<u64>) {
    let n_slots = usize::from(layout.max_slots);
    let n_ops = program.ops.len();
    let union_f64 = layout.f64_masks.iter().fold(0_u64, |acc, &m| acc | m);
    if union_f64 == 0 {
        return (vec![None; n_slots], 0, vec![0_u64; n_ops]);
    }

    // Count occurrences of each f64 slot and keep up to 8 slots in D8..D15.
    let mut counts: Vec<(usize, u16)> = Vec::new();
    for s in 0..n_slots.min(64) {
        let bit = 1_u64 << s;
        if (union_f64 & bit) != 0 {
            let cnt = layout
                .f64_masks
                .iter()
                .filter(|&&m| (m & bit) != 0)
                .count();
            counts.push((cnt, s as u16));
        }
    }
    counts.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let mut allowed_mask = 0_u64;
    for &(_, s) in counts.iter().take(8) {
        allowed_mask |= 1_u64 << s;
    }

    let mut active_f64: Vec<u64> = layout
        .f64_masks
        .iter()
        .map(|&m| m & allowed_mask)
        .collect();

    // Ensure no conditional branch ever requires boxing on a taken/fallthrough edge.
    for _ in 0..9 {
        let mut bad = 0_u64;
        for (pc, &op) in program.ops.iter().enumerate() {
            let Some(d) = layout.depths[pc] else {
                continue;
            };
            let cur = active_f64[pc];
            if cur == 0 {
                continue;
            }
            match op {
                JitOp::JumpIfNil(t) | JitOp::JumpIfTruthy(t) => {
                    let live = cur & depth_mask(Some(d.saturating_sub(1)));
                    bad |= live & !active_f64[t as usize] & depth_mask(layout.depths[t as usize]);
                    if pc + 1 < n_ops {
                        bad |= live & !active_f64[pc + 1] & depth_mask(layout.depths[pc + 1]);
                    }
                }
                JitOp::JumpIfNotCmpLocal { target: t, .. }
                | JitOp::JumpIfNotCmpLocalConst { target: t, .. }
                | JitOp::JumpIfBound { target: t, .. }
                | JitOp::ConsStep { target: t, .. } => {
                    bad |= cur & !active_f64[t as usize] & depth_mask(layout.depths[t as usize]);
                    if pc + 1 < n_ops {
                        bad |= cur & !active_f64[pc + 1] & depth_mask(layout.depths[pc + 1]);
                    }
                }
                _ => {}
            }
        }
        if bad == 0 {
            break;
        }
        allowed_mask &= !bad;
        for (dst, &src) in active_f64.iter_mut().zip(layout.f64_masks.iter()) {
            *dst = src & allowed_mask;
        }
    }

    let mut slot_to_dreg = vec![None; n_slots];
    let mut next_dreg = 8_u8;
    for (s, slot_dreg) in slot_to_dreg.iter_mut().enumerate().take(n_slots.min(64)) {
        if (allowed_mask & (1_u64 << s)) != 0 {
            *slot_dreg = Some(next_dreg);
            next_dreg += 1;
        }
    }
    let used_dregs = u16::from(next_dreg - 8);
    (slot_to_dreg, used_dregs, active_f64)
}

fn compute_slot_allocation(
    program: &JitProgram,
    layout: &VerifiedLayout,
) -> (Vec<Option<u8>>, Vec<u16>) {
    let n = usize::from(layout.max_slots);
    if n <= 9 {
        let slot_to_reg = (0..n).map(|i| Some(19 + i as u8)).collect();
        let slot_to_spill = vec![0_u16; n];
        return (slot_to_reg, slot_to_spill);
    }

    let mut loop_diff = vec![0_i32; program.ops.len() + 1];
    for (pc, &op) in program.ops.iter().enumerate() {
        if layout.depths[pc].is_none() {
            continue;
        }
        if let Some(t) = op.branch_target() {
            let tu = t as usize;
            if tu <= pc && pc < program.ops.len() {
                loop_diff[tu] += 1;
                loop_diff[pc + 1] -= 1;
            }
        }
    }

    let mut weights = vec![0_u64; n];
    let mut add_w = |slot: u16, w: u64| {
        if let Some(entry) = weights.get_mut(usize::from(slot)) {
            *entry = entry.saturating_add(w);
        }
    };

    let mut cur_depth: i32 = 0;
    for (pc, &op) in program.ops.iter().enumerate() {
        cur_depth += loop_diff[pc];
        let Some(d) = layout.depths[pc] else {
            continue;
        };
        let shift = (cur_depth.clamp(0, 4) as u32) * 3;
        let w = 1_u64 << shift;
        match op {
            JitOp::GetLocal(s) => {
                add_w(s, w);
                add_w(d, w);
            }
            JitOp::SetLocal(s) | JitOp::PopSetLocal(s) => {
                add_w(d - 1, w);
                add_w(s, w);
            }
            JitOp::TrimLocals(keep) => {
                add_w(d - 1, w);
                add_w(keep, w);
            }
            JitOp::AddLocalLocal { lhs, rhs } | JitOp::SubLocalLocal { lhs, rhs } => {
                add_w(lhs, w);
                add_w(rhs, w);
                add_w(d, w);
            }
            JitOp::AddLocalConst { slot, .. } | JitOp::SubLocalConst { slot, .. } => {
                add_w(slot, w);
                add_w(d, w);
            }
            JitOp::AddAssignLocal { dst, rhs } => {
                add_w(dst, w);
                add_w(rhs, w);
            }
            JitOp::FusedArefMulAddLocal {
                acc,
                vec_a,
                vec_b,
                idx,
            } => {
                add_w(acc, w);
                add_w(vec_a, w);
                add_w(vec_b, w);
                add_w(idx, w);
            }
            JitOp::AddConstAssignLocal { dst, .. } | JitOp::SubConstAssignLocal { dst, .. } => {
                add_w(dst, w);
            }
            JitOp::JumpIfNotCmpLocal { lhs, rhs, .. }
            | JitOp::ConsStep {
                cur_slot: lhs,
                var_slot: rhs,
                ..
            } => {
                add_w(lhs, w);
                add_w(rhs, w);
            }
            JitOp::JumpIfNotCmpLocalConst { lhs: slot, .. } | JitOp::JumpIfBound { slot, .. } => {
                add_w(slot, w);
            }
            JitOp::Nil
            | JitOp::True
            | JitOp::Const(_)
            | JitOp::GetCellLocal(_)
            | JitOp::GetUpval(_)
            | JitOp::GetFlatUpval(_) => add_w(d, w),
            JitOp::Dup => {
                add_w(d - 1, w);
                add_w(d, w);
            }
            JitOp::JumpIfNil(_)
            | JitOp::JumpIfTruthy(_)
            | JitOp::Return
            | JitOp::SetCellLocal(_)
            | JitOp::SetUpval(_)
            | JitOp::Not
            | JitOp::Car
            | JitOp::Cdr
            | JitOp::Cadr
            | JitOp::Caddr
            | JitOp::Consp
            | JitOp::Listp
            | JitOp::Length
            | JitOp::Last1
            | JitOp::Nreverse
            | JitOp::FillPointer
            | JitOp::CharCode
            | JitOp::CodeChar
            | JitOp::CharCase { .. }
            | JitOp::CharPred(_)
            | JitOp::Zerop
            | JitOp::Minusp
            | JitOp::Plusp
            | JitOp::Abs
            | JitOp::Atom
            | JitOp::Symbolp
            | JitOp::Functionp
            | JitOp::Characterp
            | JitOp::Stringp
            | JitOp::Integerp
            | JitOp::InstanceSlotGet(_)
            | JitOp::ClosSlotRead { .. }
            | JitOp::InstanceOfP(_)
            | JitOp::BindMV1 => add_w(d - 1, w),
            JitOp::CallGeneric { argc, .. } => {
                let base = d - u16::from(argc);
                for i in 0..u16::from(argc) {
                    add_w(base + i, w);
                }
            }
            JitOp::Cons
            | JitOp::Add2
            | JitOp::Sub2
            | JitOp::Mul2
            | JitOp::Div2
            | JitOp::Mod2
            | JitOp::Rem2
            | JitOp::Truncate2
            | JitOp::Floor2
            | JitOp::Ash
            | JitOp::Logand2
            | JitOp::Logior2
            | JitOp::Logxor2
            | JitOp::Logbitp
            | JitOp::Cmp2(_)
            | JitOp::Max2
            | JitOp::Min2
            | JitOp::Eq2
            | JitOp::Eql2
            | JitOp::CharEq2
            | JitOp::StrEq2
            | JitOp::Position2
            | JitOp::Nth
            | JitOp::Assoc
            | JitOp::RassocEqP
            | JitOp::Member2
            | JitOp::Schar
            | JitOp::Aref
            | JitOp::SetCar
            | JitOp::SetCdr
            | JitOp::InstanceSlotSet { .. } => {
                add_w(d - 2, w);
                add_w(d - 1, w);
            }
            JitOp::SetElem(_) => {
                add_w(d - 3, w);
                add_w(d - 2, w);
                add_w(d - 1, w);
            }
            JitOp::Subseq { has_end } => {
                let argc = if has_end { 3 } else { 2 };
                for k in 1..=argc {
                    add_w(d - k, w);
                }
            }
            JitOp::CallSelf(argc)
            | JitOp::TailCallSelf(argc)
            | JitOp::CallExtern { argc, .. }
            | JitOp::CallExternPadded { argc, .. }
            | JitOp::CallIndirect(argc)
            | JitOp::CallDirectClosure { argc, .. }
            | JitOp::HostCall { argc, .. } => {
                for k in 1..=u16::from(argc) {
                    add_w(d - k, w);
                }
            }
            _ => {}
        }
    }

    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&a, &b| weights[b].cmp(&weights[a]).then_with(|| a.cmp(&b)));

    // Backward liveness analysis + greedy graph coloring into x19..x27 (9 regs) and spill slots.
    let ops_len = program.ops.len();
    let words = n.div_ceil(64).max(1);
    let mut uses = vec![0_u64; ops_len * words];
    let mut defs = vec![0_u64; ops_len * words];
    let mut extra_defs = vec![0_u64; ops_len * words];

    let set_bit = |buf: &mut [u64], pc: usize, slot: u16| {
        let s = usize::from(slot);
        if s < n {
            buf[pc * words + (s >> 6)] |= 1_u64 << (s & 63);
        }
    };

    for (pc, &op) in program.ops.iter().enumerate() {
        let Some(d) = layout.depths[pc] else {
            continue;
        };
        match op {
            JitOp::GetLocal(s) => {
                set_bit(&mut uses, pc, s);
                set_bit(&mut defs, pc, d);
            }
            JitOp::SetLocal(s) | JitOp::PopSetLocal(s) => {
                set_bit(&mut uses, pc, d - 1);
                set_bit(&mut defs, pc, s);
            }
            JitOp::TrimLocals(keep) => {
                set_bit(&mut uses, pc, d - 1);
                set_bit(&mut defs, pc, keep);
            }
            JitOp::AddLocalLocal { lhs, rhs } | JitOp::SubLocalLocal { lhs, rhs } => {
                set_bit(&mut uses, pc, lhs);
                set_bit(&mut uses, pc, rhs);
                set_bit(&mut defs, pc, d);
            }
            JitOp::AddLocalConst { slot, .. }
            | JitOp::SubLocalConst { slot, .. }
            | JitOp::GetCellLocal(slot) => {
                set_bit(&mut uses, pc, slot);
                set_bit(&mut defs, pc, d);
            }
            JitOp::AddAssignLocal { dst, rhs } => {
                set_bit(&mut uses, pc, dst);
                set_bit(&mut uses, pc, rhs);
                set_bit(&mut defs, pc, dst);
            }
            JitOp::FusedArefMulAddLocal {
                acc,
                vec_a,
                vec_b,
                idx,
            } => {
                set_bit(&mut uses, pc, acc);
                set_bit(&mut uses, pc, vec_a);
                set_bit(&mut uses, pc, vec_b);
                set_bit(&mut uses, pc, idx);
                set_bit(&mut defs, pc, acc);
            }
            JitOp::AddConstAssignLocal { dst, .. } | JitOp::SubConstAssignLocal { dst, .. } => {
                set_bit(&mut uses, pc, dst);
                set_bit(&mut defs, pc, dst);
            }
            JitOp::JumpIfNotCmpLocal { lhs, rhs, .. } => {
                set_bit(&mut uses, pc, lhs);
                set_bit(&mut uses, pc, rhs);
            }
            JitOp::ConsStep {
                cur_slot, var_slot, ..
            } => {
                set_bit(&mut uses, pc, cur_slot);
                set_bit(&mut extra_defs, pc, cur_slot);
                set_bit(&mut extra_defs, pc, var_slot);
            }
            JitOp::JumpIfNotCmpLocalConst { lhs: slot, .. } | JitOp::JumpIfBound { slot, .. } => {
                set_bit(&mut uses, pc, slot);
            }
            JitOp::Nil
            | JitOp::True
            | JitOp::Const(_)
            | JitOp::GetUpval(_)
            | JitOp::GetFlatUpval(_)
            | JitOp::GetGlobal(_)
            | JitOp::AddConstUpval { .. } => {
                set_bit(&mut defs, pc, d);
            }
            JitOp::Dup => {
                set_bit(&mut uses, pc, d - 1);
                set_bit(&mut defs, pc, d);
            }
            JitOp::SetCellLocal(slot) => {
                set_bit(&mut uses, pc, d - 1);
                set_bit(&mut uses, pc, slot);
            }
            JitOp::Pop
            | JitOp::JumpIfNil(_)
            | JitOp::JumpIfTruthy(_)
            | JitOp::Return
            | JitOp::SetUpval(_)
            | JitOp::SetGlobal(_)
            | JitOp::BindDynamic(_) => {
                set_bit(&mut uses, pc, d - 1);
            }
            JitOp::Not
            | JitOp::Car
            | JitOp::Cdr
            | JitOp::Cadr
            | JitOp::Caddr
            | JitOp::Consp
            | JitOp::Listp
            | JitOp::Length
            | JitOp::Last1
            | JitOp::Nreverse
            | JitOp::FillPointer
            | JitOp::CharCode
            | JitOp::CodeChar
            | JitOp::CharCase { .. }
            | JitOp::CharPred(_)
            | JitOp::Zerop
            | JitOp::Minusp
            | JitOp::Plusp
            | JitOp::Abs
            | JitOp::Atom
            | JitOp::Symbolp
            | JitOp::Functionp
            | JitOp::Characterp
            | JitOp::Stringp
            | JitOp::Integerp
            | JitOp::InstanceSlotGet(_)
            | JitOp::ClosSlotRead { .. }
            | JitOp::InstanceOfP(_)
            | JitOp::BindMV1 => {
                set_bit(&mut uses, pc, d - 1);
                set_bit(&mut defs, pc, d - 1);
            }
            JitOp::CallGeneric { argc, .. } => {
                let base = d - u16::from(argc);
                for i in 0..u16::from(argc) {
                    set_bit(&mut uses, pc, base + i);
                }
                set_bit(&mut defs, pc, base);
            }
            JitOp::Cons
            | JitOp::Add2
            | JitOp::Sub2
            | JitOp::Mul2
            | JitOp::Div2
            | JitOp::Mod2
            | JitOp::Rem2
            | JitOp::Truncate2
            | JitOp::Floor2
            | JitOp::Ash
            | JitOp::Logand2
            | JitOp::Logior2
            | JitOp::Logxor2
            | JitOp::Logbitp
            | JitOp::Cmp2(_)
            | JitOp::Max2
            | JitOp::Min2
            | JitOp::Eq2
            | JitOp::Eql2
            | JitOp::CharEq2
            | JitOp::StrEq2
            | JitOp::Position2
            | JitOp::Nth
            | JitOp::Assoc
            | JitOp::RassocEqP
            | JitOp::Member2
            | JitOp::Schar
            | JitOp::Aref
            | JitOp::SetCar
            | JitOp::SetCdr
            | JitOp::InstanceSlotSet { .. } => {
                set_bit(&mut uses, pc, d - 2);
                set_bit(&mut uses, pc, d - 1);
                set_bit(&mut defs, pc, d - 2);
            }
            JitOp::SetElem(_) => {
                set_bit(&mut uses, pc, d - 3);
                set_bit(&mut uses, pc, d - 2);
                set_bit(&mut uses, pc, d - 1);
                set_bit(&mut defs, pc, d - 3);
            }
            JitOp::Subseq { has_end } => {
                let argc = if has_end { 3 } else { 2 };
                for k in 1..=argc {
                    set_bit(&mut uses, pc, d - k);
                }
                set_bit(&mut defs, pc, d - argc);
            }
            JitOp::CallSelf(argc)
            | JitOp::CallExtern { argc, .. }
            | JitOp::CallExternPadded { argc, .. } => {
                let a = u16::from(argc);
                for k in 1..=a {
                    set_bit(&mut uses, pc, d - k);
                }
                set_bit(&mut defs, pc, d - a);
            }
            JitOp::TailCallSelf(argc) => {
                let a = u16::from(argc);
                for k in 1..=a {
                    set_bit(&mut uses, pc, d - k);
                }
            }
            JitOp::CallIndirect(argc) | JitOp::CallDirectClosure { argc, .. } => {
                let a = u16::from(argc) + 1;
                for k in 1..=a {
                    set_bit(&mut uses, pc, d - k);
                }
                set_bit(&mut defs, pc, d - a);
            }
            JitOp::HostCall { argc, pushes, .. } => {
                let a = u16::from(argc);
                for k in 1..=a {
                    set_bit(&mut uses, pc, d - k);
                }
                if pushes > 0 {
                    set_bit(&mut defs, pc, d - a);
                }
            }
            JitOp::Jump(_) | JitOp::Truncate(_) | JitOp::ClearMV | JitOp::UnbindDynamic(_) => {}
        }
    }

    let mut live_in = vec![0_u64; ops_len * words];
    let mut live_out = vec![0_u64; ops_len * words];
    let mut changed = true;
    while changed {
        changed = false;
        for pc in (0..ops_len).rev() {
            if layout.depths[pc].is_none() {
                continue;
            }
            let op = program.ops[pc];
            let base = pc * words;
            let mut out_changed = false;
            let falls_through = !matches!(
                op,
                JitOp::Jump(_) | JitOp::Return | JitOp::TailCallSelf(_)
            ) && pc + 1 < ops_len;
            if falls_through {
                let s_base = (pc + 1) * words;
                for w in 0..words {
                    let v = live_out[base + w] | live_in[s_base + w];
                    if v != live_out[base + w] {
                        live_out[base + w] = v;
                        out_changed = true;
                    }
                }
            }
            if let Some(t) = op.branch_target() {
                let tu = t as usize;
                if tu < ops_len {
                    let t_base = tu * words;
                    for w in 0..words {
                        let v = live_out[base + w] | live_in[t_base + w];
                        if v != live_out[base + w] {
                            live_out[base + w] = v;
                            out_changed = true;
                        }
                    }
                }
            }
            let mut in_changed = out_changed;
            for w in 0..words {
                let v = uses[base + w] | (live_out[base + w] & !defs[base + w]);
                if v != live_in[base + w] {
                    live_in[base + w] = v;
                    in_changed = true;
                }
            }
            if in_changed {
                changed = true;
            }
        }
    }

    // Build interference graph: interf[s * words .. (s + 1) * words].
    let mut interf = vec![0_u64; n * words];
    let add_clique = |interf: &mut [u64], slice: &[u64]| {
        for w_a in 0..words {
            let mut m = slice[w_a];
            while m != 0 {
                let b = m.trailing_zeros() as usize;
                m &= m - 1;
                let a = (w_a << 6) + b;
                if a < n {
                    let row = &mut interf[a * words..(a + 1) * words];
                    for w in 0..words {
                        row[w] |= slice[w];
                    }
                }
            }
        }
    };
    let add_bipartite = |interf: &mut [u64], lhs: &[u64], rhs: &[u64]| {
        for (w_a, &word) in lhs.iter().enumerate().take(words) {
            let mut m = word;
            while m != 0 {
                let b = m.trailing_zeros() as usize;
                m &= m - 1;
                let a = (w_a << 6) + b;
                if a < n {
                    let row = &mut interf[a * words..(a + 1) * words];
                    for w in 0..words {
                        row[w] |= rhs[w];
                    }
                }
            }
        }
    };

    // Function parameters (0..arity) are simultaneously live at entry.
    let mut entry_mask = vec![0_u64; words];
    for s in 0..usize::from(program.arity).min(n) {
        entry_mask[s >> 6] |= 1_u64 << (s & 63);
    }
    if ops_len > 0 {
        for w in 0..words {
            entry_mask[w] |= live_in[w];
        }
    }
    add_clique(&mut interf, &entry_mask);

    for pc in 0..ops_len {
        let base = pc * words;
        add_clique(&mut interf, &live_in[base..base + words]);
        add_bipartite(
            &mut interf,
            &defs[base..base + words],
            &live_out[base..base + words],
        );
        add_bipartite(
            &mut interf,
            &live_out[base..base + words],
            &defs[base..base + words],
        );
        add_bipartite(
            &mut interf,
            &extra_defs[base..base + words],
            &live_out[base..base + words],
        );
        add_bipartite(
            &mut interf,
            &live_out[base..base + words],
            &extra_defs[base..base + words],
        );
        add_clique(&mut interf, &extra_defs[base..base + words]);
    }

    // Clear self-interference.
    for s in 0..n {
        interf[s * words + (s >> 6)] &= !(1_u64 << (s & 63));
    }

    let mut slot_to_reg = vec![None; n];
    let mut slot_to_spill = vec![0_u16; n];
    let mut reg_members = vec![0_u64; 9 * words];
    let mut spill_members: Vec<u64> = Vec::new();

    for &slot in &order {
        let s_row = &interf[slot * words..(slot + 1) * words];
        let mut assigned_reg = None;
        for r in 0..9 {
            let r_row = &reg_members[r * words..(r + 1) * words];
            if (0..words).all(|w| (s_row[w] & r_row[w]) == 0) {
                assigned_reg = Some(r);
                break;
            }
        }
        if let Some(r) = assigned_reg {
            slot_to_reg[slot] = Some(19 + r as u8);
            reg_members[r * words + (slot >> 6)] |= 1_u64 << (slot & 63);
        } else {
            let num_spills = spill_members.len() / words;
            let mut found_sp = None;
            for sp in 0..num_spills {
                let sp_row = &spill_members[sp * words..(sp + 1) * words];
                if (0..words).all(|w| (s_row[w] & sp_row[w]) == 0) {
                    found_sp = Some(sp);
                    break;
                }
            }
            let sp = if let Some(sp) = found_sp {
                sp
            } else {
                let sp = num_spills;
                spill_members.resize((sp + 1) * words, 0);
                sp
            };
            slot_to_spill[slot] = sp as u16;
            spill_members[sp * words + (slot >> 6)] |= 1_u64 << (slot & 63);
        }
    }
    (slot_to_reg, slot_to_spill)
}

fn emit_cmp_w9_u32(asm: &mut Arm64Assembler, id: u32) {
    if let Ok(imm12) = u16::try_from(id)
        && imm12 < 4096
    {
        asm.emit(enc::cmp_w_imm12(9, imm12));
    } else {
        asm.emit_mov_imm64(11, u64::from(id));
        asm.emit(enc::cmp_w_reg(9, 11));
    }
}

/// Evaluate a 1-arg `0x105` BuiltinFn (with `w9 = sym_id`) on `arg_reg` into `dst_reg`.
/// Clobbers `x9`, `x11`, `x12`; branches to `miss_cold` on unsupported ID, non-fixnum, or overflow.
fn emit_inline_builtin1_sym_to_reg(
    asm: &mut Arm64Assembler,
    arg_reg: u8,
    dst_reg: u8,
    builtins: &FastBuiltinIds,
    miss_cold: usize,
) {
    let mut done_branches: Vec<usize> = Vec::new();

    for (id, cond) in [(builtins.evenp, Cond::Eq), (builtins.oddp, Cond::Ne)] {
        if id == u32::MAX {
            continue;
        }
        emit_cmp_w9_u32(asm, id);
        let br_next = asm.here();
        asm.emit(0);
        asm.emit(enc::tst_imm7(arg_reg));
        asm.emit_branch(BranchKind::Cond(Cond::Ne), BranchTarget::Cold(miss_cold));
        asm.emit(enc::tst_imm8(arg_reg));
        asm.emit_select_bool_reg(dst_reg, cond);
        done_branches.push(asm.here());
        asm.emit(0);
        let next_chk = asm.here();
        asm.code[br_next] = enc::b_cond_off(Cond::Ne, (next_chk - br_next) as i32);
    }

    for (id, cond) in [
        (builtins.plusp, Cond::Gt),
        (builtins.minusp, Cond::Lt),
        (builtins.zerop, Cond::Eq),
    ] {
        if id == u32::MAX {
            continue;
        }
        emit_cmp_w9_u32(asm, id);
        let br_next = asm.here();
        asm.emit(0);
        asm.emit(enc::tst_imm7(arg_reg));
        asm.emit_branch(BranchKind::Cond(Cond::Ne), BranchTarget::Cold(miss_cold));
        asm.emit(enc::cmp_imm12(arg_reg, 0));
        asm.emit_select_bool_reg(dst_reg, cond);
        done_branches.push(asm.here());
        asm.emit(0);
        let next_chk = asm.here();
        asm.code[br_next] = enc::b_cond_off(Cond::Ne, (next_chk - br_next) as i32);
    }

    for id in [builtins.null_id, builtins.not_id] {
        if id == u32::MAX {
            continue;
        }
        emit_cmp_w9_u32(asm, id);
        let br_next = asm.here();
        asm.emit(0);
        asm.emit(enc::cmp_imm12(arg_reg, 2)); // Value::NIL == 0x2
        asm.emit_select_bool_reg(dst_reg, Cond::Eq);
        done_branches.push(asm.here());
        asm.emit(0);
        let next_chk = asm.here();
        asm.code[br_next] = enc::b_cond_off(Cond::Ne, (next_chk - br_next) as i32);
    }

    for (id, is_inc) in [(builtins.inc1, true), (builtins.dec1, false)] {
        if id == u32::MAX {
            continue;
        }
        emit_cmp_w9_u32(asm, id);
        let br_next = asm.here();
        asm.emit(0);
        asm.emit(enc::tst_imm7(arg_reg));
        asm.emit_branch(BranchKind::Cond(Cond::Ne), BranchTarget::Cold(miss_cold));
        asm.emit(if is_inc {
            enc::adds_imm12(11, arg_reg, 8)
        } else {
            enc::subs_imm12(11, arg_reg, 8)
        });
        asm.emit_branch(BranchKind::Cond(Cond::Vs), BranchTarget::Cold(miss_cold));
        if dst_reg != 11 {
            asm.emit(enc::mov_reg(dst_reg, 11));
        }
        done_branches.push(asm.here());
        asm.emit(0);
        let next_chk = asm.here();
        asm.code[br_next] = enc::b_cond_off(Cond::Ne, (next_chk - br_next) as i32);
    }

    if builtins.identity_id != u32::MAX {
        emit_cmp_w9_u32(asm, builtins.identity_id);
        let br_next = asm.here();
        asm.emit(0);
        if dst_reg != arg_reg {
            asm.emit(enc::mov_reg(dst_reg, arg_reg));
        }
        done_branches.push(asm.here());
        asm.emit(0);
        let next_chk = asm.here();
        asm.code[br_next] = enc::b_cond_off(Cond::Ne, (next_chk - br_next) as i32);
    }

    for (id, tag_val, cond) in [
        (builtins.consp_id, 1_u16, Cond::Eq),
        (builtins.atom_id, 1_u16, Cond::Ne),
        (builtins.symbolp_id, 2_u16, Cond::Eq),
    ] {
        if id == u32::MAX {
            continue;
        }
        emit_cmp_w9_u32(asm, id);
        let br_next = asm.here();
        asm.emit(0);
        asm.emit(enc::and_imm_0xf(11, arg_reg));
        asm.emit(enc::cmp_imm12(11, tag_val));
        asm.emit_select_bool_reg(dst_reg, cond);
        done_branches.push(asm.here());
        asm.emit(0);
        let next_chk = asm.here();
        asm.code[br_next] = enc::b_cond_off(Cond::Ne, (next_chk - br_next) as i32);
    }

    if builtins.listp_id != u32::MAX {
        emit_cmp_w9_u32(asm, builtins.listp_id);
        let br_next = asm.here();
        asm.emit(0);
        asm.emit(enc::cmp_imm12(arg_reg, 2)); // Value::NIL == 0x2
        let br_is_nil = asm.here();
        asm.emit(0);
        asm.emit(enc::and_imm_0xf(11, arg_reg));
        asm.emit(enc::cmp_imm12(11, 1)); // TAG_CONS
        let br_checked = asm.here();
        asm.emit(0);
        let is_nil = asm.here();
        asm.code[br_is_nil] = enc::b_cond_off(Cond::Eq, (is_nil - br_is_nil) as i32);
        asm.emit(enc::cmp_imm12(31, 0)); // force Cond::Eq true
        let checked = asm.here();
        asm.code[br_checked] = enc::b_off((checked - br_checked) as i32);
        asm.emit_select_bool_reg(dst_reg, Cond::Eq);
        done_branches.push(asm.here());
        asm.emit(0);
        let next_chk = asm.here();
        asm.code[br_next] = enc::b_cond_off(Cond::Ne, (next_chk - br_next) as i32);
    }

    if builtins.abs_id != u32::MAX {
        emit_cmp_w9_u32(asm, builtins.abs_id);
        let br_next = asm.here();
        asm.emit(0);
        asm.emit(enc::tst_imm7(arg_reg));
        asm.emit_branch(BranchKind::Cond(Cond::Ne), BranchTarget::Cold(miss_cold));
        asm.emit(enc::cmp_imm12(arg_reg, 0));
        let br_nonneg = asm.here();
        asm.emit(0);
        asm.emit(enc::subs_reg(11, 31, arg_reg));
        asm.emit_branch(BranchKind::Cond(Cond::Vs), BranchTarget::Cold(miss_cold));
        if dst_reg != 11 {
            asm.emit(enc::mov_reg(dst_reg, 11));
        }
        done_branches.push(asm.here());
        asm.emit(0);
        let nonneg = asm.here();
        asm.code[br_nonneg] = enc::b_cond_off(Cond::Ge, (nonneg - br_nonneg) as i32);
        if dst_reg != arg_reg {
            asm.emit(enc::mov_reg(dst_reg, arg_reg));
        }
        done_branches.push(asm.here());
        asm.emit(0);
        let next_chk = asm.here();
        asm.code[br_next] = enc::b_cond_off(Cond::Ne, (next_chk - br_next) as i32);
    }

    for (id, field_off) in [(builtins.car_id, 0_u16), (builtins.cdr_id, 8_u16)] {
        if id == u32::MAX {
            continue;
        }
        emit_cmp_w9_u32(asm, id);
        let br_next = asm.here();
        asm.emit(0);
        asm.emit(enc::cmp_imm12(arg_reg, 2)); // Value::NIL
        let br_is_nil = asm.here();
        asm.emit(0);
        asm.emit(enc::and_imm_0xf(11, arg_reg));
        asm.emit(enc::cmp_imm12(11, 1)); // TAG_CONS
        asm.emit_branch(BranchKind::Cond(Cond::Ne), BranchTarget::Cold(miss_cold));
        asm.emit(enc::lsr_32(12, arg_reg)); // cons index
        asm.emit(enc::tst_imm16(arg_reg)); // NURSERY_BIT (0x10)
        let br_old = asm.here();
        asm.emit(0);
        asm.emit(enc::ldr_uimm(11, 28, 0)); // nursery_ptr
        let br_loaded_base = asm.here();
        asm.emit(0);
        let is_old = asm.here();
        asm.code[br_old] = enc::b_cond_off(Cond::Eq, (is_old - br_old) as i32);
        asm.emit(enc::ldr_uimm(11, 28, 16)); // old_ptr
        let loaded_base = asm.here();
        asm.code[br_loaded_base] = enc::b_off((loaded_base - br_loaded_base) as i32);
        asm.emit(enc::add_lsl(11, 11, 12, 4)); // &cons[idx] (16 bytes each)
        asm.emit(enc::ldr_uimm(dst_reg, 11, field_off));
        done_branches.push(asm.here());
        asm.emit(0);
        let is_nil = asm.here();
        asm.code[br_is_nil] = enc::b_cond_off(Cond::Eq, (is_nil - br_is_nil) as i32);
        asm.emit(enc::movz(dst_reg, 2, 0)); // Value::NIL
        done_branches.push(asm.here());
        asm.emit(0);
        let next_chk = asm.here();
        asm.code[br_next] = enc::b_cond_off(Cond::Ne, (next_chk - br_next) as i32);
    }

    asm.emit_branch(BranchKind::UncondB, BranchTarget::Cold(miss_cold));
    let after = asm.here();
    for br in done_branches {
        asm.code[br] = enc::b_off((after - br) as i32);
    }
}

/// Evaluate a 2-arg `0x105` BuiltinFn (with `w9 = builtin_idx`) on `(lhs_reg, rhs_reg)` into `dst_reg`.
/// Clobbers `x9`, `x11`, `x12`; branches to `miss_cold` on unsupported ID, non-fixnum, or overflow.
fn emit_inline_builtin2_sym_to_reg(
    asm: &mut Arm64Assembler,
    lhs_reg: u8,
    rhs_reg: u8,
    dst_reg: u8,
    builtins: &FastBuiltinIds,
    miss_cold: usize,
) {
    let mut done_branches: Vec<usize> = Vec::new();

    for (id, is_add) in [(builtins.add_id, true), (builtins.sub_id, false)] {
        if id == u32::MAX {
            continue;
        }
        emit_cmp_w9_u32(asm, id);
        let br_next = asm.here();
        asm.emit(0);
        asm.emit(enc::tst_imm7(lhs_reg));
        asm.emit_branch(BranchKind::Cond(Cond::Ne), BranchTarget::Cold(miss_cold));
        asm.emit(enc::tst_imm7(rhs_reg));
        asm.emit_branch(BranchKind::Cond(Cond::Ne), BranchTarget::Cold(miss_cold));
        asm.emit(if is_add {
            enc::adds_reg(11, lhs_reg, rhs_reg)
        } else {
            enc::subs_reg(11, lhs_reg, rhs_reg)
        });
        asm.emit_branch(BranchKind::Cond(Cond::Vs), BranchTarget::Cold(miss_cold));
        if dst_reg != 11 {
            asm.emit(enc::mov_reg(dst_reg, 11));
        }
        done_branches.push(asm.here());
        asm.emit(0);
        let next_chk = asm.here();
        asm.code[br_next] = enc::b_cond_off(Cond::Ne, (next_chk - br_next) as i32);
    }

    if builtins.eq_id != u32::MAX {
        emit_cmp_w9_u32(asm, builtins.eq_id);
        let br_next = asm.here();
        asm.emit(0);
        asm.emit(enc::cmp_reg(lhs_reg, rhs_reg));
        asm.emit_select_bool_reg(dst_reg, Cond::Eq);
        done_branches.push(asm.here());
        asm.emit(0);
        let next_chk = asm.here();
        asm.code[br_next] = enc::b_cond_off(Cond::Ne, (next_chk - br_next) as i32);
    }

    if builtins.eql_id != u32::MAX {
        emit_cmp_w9_u32(asm, builtins.eql_id);
        let br_next = asm.here();
        asm.emit(0);
        asm.emit(enc::cmp_reg(lhs_reg, rhs_reg));
        let br_same = asm.here();
        asm.emit(0);
        // Different bits: fast NIL when both are Fixnum (tag 0), Symbol (tag 2),
        // or Character (low byte 0x03).
        asm.emit(enc::movz(13, 5, 0));
        asm.emit(enc::and_reg(11, lhs_reg, 13));
        asm.emit(enc::and_reg(12, rhs_reg, 13));
        asm.emit(enc::orr_reg(11, 11, 12));
        asm.emit(enc::cmp_imm12(11, 0));
        let br_nil_symfix = asm.here();
        asm.emit(0);
        asm.emit(enc::and_imm_0xff(11, lhs_reg));
        asm.emit(enc::and_imm_0xff(12, rhs_reg));
        asm.emit(enc::cmp_imm12(11, 0x03));
        asm.emit_branch(BranchKind::Cond(Cond::Ne), BranchTarget::Cold(miss_cold));
        asm.emit(enc::cmp_imm12(12, 0x03));
        asm.emit_branch(BranchKind::Cond(Cond::Ne), BranchTarget::Cold(miss_cold));
        let lbl_nil = asm.here();
        asm.code[br_nil_symfix] = enc::b_cond_off(Cond::Eq, (lbl_nil - br_nil_symfix) as i32);
        asm.emit(enc::movz(dst_reg, 2, 0)); // Value::NIL
        done_branches.push(asm.here());
        asm.emit(0);
        let same = asm.here();
        asm.code[br_same] = enc::b_cond_off(Cond::Eq, (same - br_same) as i32);
        asm.emit(enc::movz(dst_reg, 2, 0));
        asm.emit(enc::movk(dst_reg, 1, 2)); // Value::T
        done_branches.push(asm.here());
        asm.emit(0);
        let next_chk = asm.here();
        asm.code[br_next] = enc::b_cond_off(Cond::Ne, (next_chk - br_next) as i32);
    }

    if builtins.equalp_id != u32::MAX {
        emit_cmp_w9_u32(asm, builtins.equalp_id);
        let br_next = asm.here();
        asm.emit(0);
        asm.emit(enc::cmp_reg(lhs_reg, rhs_reg));
        let br_same = asm.here();
        asm.emit(0);
        // Fast NIL when both are Fixnum (tag 0) or Symbol (tag 2).
        asm.emit(enc::movz(13, 5, 0));
        asm.emit(enc::and_reg(11, lhs_reg, 13));
        asm.emit(enc::and_reg(12, rhs_reg, 13));
        asm.emit(enc::orr_reg(11, 11, 12));
        asm.emit(enc::cmp_imm12(11, 0));
        let br_nil_symfix = asm.here();
        asm.emit(0);
        // ANSI-exact cross-tag fast NIL: if tags differ and either side is Cons (1),
        // Symbol (2), or Function (5), EQUALP is guaranteed NIL.
        asm.emit(enc::and_imm_0x7(11, lhs_reg));
        asm.emit(enc::and_imm_0x7(12, rhs_reg));
        asm.emit(enc::cmp_reg(11, 12));
        let br_same_tag = asm.here();
        asm.emit(0);
        asm.emit(enc::cmp_imm12(11, 1));
        let br_nil_l1 = asm.here();
        asm.emit(0);
        asm.emit(enc::cmp_imm12(11, 2));
        let br_nil_l2 = asm.here();
        asm.emit(0);
        asm.emit(enc::cmp_imm12(11, 5));
        let br_nil_l5 = asm.here();
        asm.emit(0);
        asm.emit(enc::cmp_imm12(12, 1));
        let br_nil_r1 = asm.here();
        asm.emit(0);
        asm.emit(enc::cmp_imm12(12, 2));
        let br_nil_r2 = asm.here();
        asm.emit(0);
        asm.emit(enc::cmp_imm12(12, 5));
        let br_nil_r5 = asm.here();
        asm.emit(0);
        let lbl_same_tag = asm.here();
        asm.code[br_same_tag] = enc::b_cond_off(Cond::Eq, (lbl_same_tag - br_same_tag) as i32);
        // Fast NIL for two Cons values (tag 1) whose CARs are trivially non-EQUALP.
        asm.emit(enc::cmp_imm12(11, 1));
        let br_not_cons = asm.here();
        asm.emit(0);
        // Load lhs.car into x11 (uses x9, x13 as scratch).
        asm.emit(enc::lsr_32(13, lhs_reg));
        asm.emit(enc::tst_imm16(lhs_reg)); // NURSERY_BIT (0x10)
        let br_l_old = asm.here();
        asm.emit(0);
        asm.emit(enc::ldr_uimm(9, 28, 0)); // nursery_ptr
        let br_l_base = asm.here();
        asm.emit(0);
        let l_old = asm.here();
        asm.code[br_l_old] = enc::b_cond_off(Cond::Eq, (l_old - br_l_old) as i32);
        asm.emit(enc::ldr_uimm(9, 28, 16)); // old_ptr
        let l_base = asm.here();
        asm.code[br_l_base] = enc::b_off((l_base - br_l_base) as i32);
        asm.emit(enc::add_lsl(9, 9, 13, 4));
        asm.emit(enc::ldr_uimm(11, 9, 0)); // x11 = lhs.car
        // Load rhs.car into x12 (uses x9, x13 as scratch).
        asm.emit(enc::lsr_32(13, rhs_reg));
        asm.emit(enc::tst_imm16(rhs_reg));
        let br_r_old = asm.here();
        asm.emit(0);
        asm.emit(enc::ldr_uimm(9, 28, 0));
        let br_r_base = asm.here();
        asm.emit(0);
        let r_old = asm.here();
        asm.code[br_r_old] = enc::b_cond_off(Cond::Eq, (r_old - br_r_old) as i32);
        asm.emit(enc::ldr_uimm(9, 28, 16));
        let r_base = asm.here();
        asm.code[br_r_base] = enc::b_off((r_base - br_r_base) as i32);
        asm.emit(enc::add_lsl(9, 9, 13, 4));
        asm.emit(enc::ldr_uimm(12, 9, 0)); // x12 = rhs.car
        // Equal cars -> need full recursive EQUALP.
        asm.emit(enc::cmp_reg(11, 12));
        asm.emit_branch(BranchKind::Cond(Cond::Eq), BranchTarget::Cold(miss_cold));
        // Both Fixnum (0) or Symbol (2) with different bits -> guaranteed NIL.
        asm.emit(enc::movz(13, 5, 0));
        asm.emit(enc::and_reg(9, 11, 13));
        asm.emit(enc::and_reg(13, 12, 13));
        asm.emit(enc::orr_reg(9, 9, 13));
        asm.emit(enc::cmp_imm12(9, 0));
        let br_car_nil_sf = asm.here();
        asm.emit(0);
        // Different tags with either side Cons (1), Symbol (2), or Function (5) -> NIL.
        asm.emit(enc::and_imm_0x7(9, 11));
        asm.emit(enc::and_imm_0x7(13, 12));
        asm.emit(enc::cmp_reg(9, 13));
        asm.emit_branch(BranchKind::Cond(Cond::Eq), BranchTarget::Cold(miss_cold));
        asm.emit(enc::cmp_imm12(9, 1));
        let br_car_nil_l1 = asm.here();
        asm.emit(0);
        asm.emit(enc::cmp_imm12(9, 2));
        let br_car_nil_l2 = asm.here();
        asm.emit(0);
        asm.emit(enc::cmp_imm12(9, 5));
        let br_car_nil_l5 = asm.here();
        asm.emit(0);
        asm.emit(enc::cmp_imm12(13, 1));
        let br_car_nil_r1 = asm.here();
        asm.emit(0);
        asm.emit(enc::cmp_imm12(13, 2));
        let br_car_nil_r2 = asm.here();
        asm.emit(0);
        asm.emit(enc::cmp_imm12(13, 5));
        let br_car_nil_r5 = asm.here();
        asm.emit(0);
        asm.emit_branch(BranchKind::UncondB, BranchTarget::Cold(miss_cold));
        let lbl_not_cons = asm.here();
        asm.code[br_not_cons] = enc::b_cond_off(Cond::Ne, (lbl_not_cons - br_not_cons) as i32);
        // Fast path for two ASCII Characters (low byte 0x03, bits >= 15 zero):
        // case-insensitive match iff `(lhs ^ rhs) == 0x2000` and lowercased byte is 'a'..='z'.
        asm.emit(enc::and_imm_0xff(11, lhs_reg));
        asm.emit(enc::and_imm_0xff(12, rhs_reg));
        asm.emit(enc::cmp_imm12(11, 0x03));
        let br_not_char = asm.here();
        asm.emit(0);
        asm.emit(enc::cmp_imm12(12, 0x03));
        asm.emit_branch(BranchKind::Cond(Cond::Ne), BranchTarget::Cold(miss_cold));
        asm.emit(enc::orr_reg(13, lhs_reg, rhs_reg));
        asm.emit(enc::lsr_imm(13, 13, 15));
        asm.emit(enc::cmp_imm12(13, 0));
        asm.emit_branch(BranchKind::Cond(Cond::Ne), BranchTarget::Cold(miss_cold));
        asm.emit(enc::eor_reg(13, lhs_reg, rhs_reg));
        asm.emit(enc::lsr_imm(13, 13, 8));
        asm.emit(enc::cmp_imm12(13, 0x20));
        let br_nil_char_diff = asm.here();
        asm.emit(0);
        asm.emit(enc::lsr_imm(13, lhs_reg, 8));
        asm.emit(enc::movz(11, 0x20, 0));
        asm.emit(enc::orr_reg(13, 13, 11));
        asm.emit(enc::sub_w_imm12(13, 13, b'a' as u16));
        asm.emit(enc::cmp_w_imm12(13, 25));
        let br_char_t = asm.here();
        asm.emit(0);
        let br_char_nil = asm.here();
        asm.emit(0);
        // Fast NIL for two ShortStr values (low byte 0x23) with different lengths (bits 8..16).
        let lbl_not_char = asm.here();
        asm.code[br_not_char] = enc::b_cond_off(Cond::Ne, (lbl_not_char - br_not_char) as i32);
        asm.emit(enc::cmp_imm12(11, 0x23));
        asm.emit_branch(BranchKind::Cond(Cond::Ne), BranchTarget::Cold(miss_cold));
        asm.emit(enc::cmp_imm12(12, 0x23));
        asm.emit_branch(BranchKind::Cond(Cond::Ne), BranchTarget::Cold(miss_cold));
        asm.emit(enc::eor_reg(13, lhs_reg, rhs_reg));
        asm.emit(enc::lsr_imm(13, 13, 8));
        asm.emit(enc::and_imm_0xff(13, 13));
        asm.emit(enc::cmp_imm12(13, 0));
        asm.emit_branch(BranchKind::Cond(Cond::Eq), BranchTarget::Cold(miss_cold));
        // Emit NIL
        let lbl_nil = asm.here();
        asm.code[br_nil_symfix] = enc::b_cond_off(Cond::Eq, (lbl_nil - br_nil_symfix) as i32);
        asm.code[br_nil_l1] = enc::b_cond_off(Cond::Eq, (lbl_nil - br_nil_l1) as i32);
        asm.code[br_nil_l2] = enc::b_cond_off(Cond::Eq, (lbl_nil - br_nil_l2) as i32);
        asm.code[br_nil_l5] = enc::b_cond_off(Cond::Eq, (lbl_nil - br_nil_l5) as i32);
        asm.code[br_nil_r1] = enc::b_cond_off(Cond::Eq, (lbl_nil - br_nil_r1) as i32);
        asm.code[br_nil_r2] = enc::b_cond_off(Cond::Eq, (lbl_nil - br_nil_r2) as i32);
        asm.code[br_nil_r5] = enc::b_cond_off(Cond::Eq, (lbl_nil - br_nil_r5) as i32);
        asm.code[br_car_nil_sf] = enc::b_cond_off(Cond::Eq, (lbl_nil - br_car_nil_sf) as i32);
        asm.code[br_car_nil_l1] = enc::b_cond_off(Cond::Eq, (lbl_nil - br_car_nil_l1) as i32);
        asm.code[br_car_nil_l2] = enc::b_cond_off(Cond::Eq, (lbl_nil - br_car_nil_l2) as i32);
        asm.code[br_car_nil_l5] = enc::b_cond_off(Cond::Eq, (lbl_nil - br_car_nil_l5) as i32);
        asm.code[br_car_nil_r1] = enc::b_cond_off(Cond::Eq, (lbl_nil - br_car_nil_r1) as i32);
        asm.code[br_car_nil_r2] = enc::b_cond_off(Cond::Eq, (lbl_nil - br_car_nil_r2) as i32);
        asm.code[br_car_nil_r5] = enc::b_cond_off(Cond::Eq, (lbl_nil - br_car_nil_r5) as i32);
        asm.code[br_nil_char_diff] =
            enc::b_cond_off(Cond::Ne, (lbl_nil - br_nil_char_diff) as i32);
        asm.code[br_char_nil] = enc::b_off((lbl_nil - br_char_nil) as i32);
        asm.emit(enc::movz(dst_reg, 2, 0)); // Value::NIL
        done_branches.push(asm.here());
        asm.emit(0);
        // Emit T
        let same = asm.here();
        asm.code[br_same] = enc::b_cond_off(Cond::Eq, (same - br_same) as i32);
        asm.code[br_char_t] = enc::b_cond_off(Cond::Ls, (same - br_char_t) as i32);
        asm.emit(enc::movz(dst_reg, 2, 0));
        asm.emit(enc::movk(dst_reg, 1, 2)); // Value::T
        done_branches.push(asm.here());
        asm.emit(0);
        let next_chk = asm.here();
        asm.code[br_next] = enc::b_cond_off(Cond::Ne, (next_chk - br_next) as i32);
    }

    asm.emit_branch(BranchKind::UncondB, BranchTarget::Cold(miss_cold));
    let after = asm.here();
    for br in done_branches {
        asm.code[br] = enc::b_off((after - br) as i32);
    }
}

/// Evaluate `Curry1` (`nc_regs.0 == 4`) or `RCurry1` (`nc_regs.0 == 5`) on `+` / `-` into `dst_reg`.
/// `nc_regs` is `(kind_reg, func_reg, fixed_reg)`.
/// Clobbers `x9`, `x11`, `x12`; branches to `miss_cold` on unsupported func, non-fixnum, or overflow.
fn emit_inline_curry_to_reg(
    asm: &mut Arm64Assembler,
    nc_regs: (u8, u8, u8),
    arg_reg: u8,
    dst_reg: u8,
    builtins: &FastBuiltinIds,
    miss_cold: usize,
) {
    let (kind_reg, func_reg, fixed_reg) = nc_regs;
    asm.emit(enc::and_imm_0xfff(11, func_reg));
    asm.emit(enc::cmp_imm12(11, 0x105));
    asm.emit_branch(BranchKind::Cond(Cond::Ne), BranchTarget::Cold(miss_cold));

    asm.emit(enc::tst_imm7(arg_reg));
    asm.emit_branch(BranchKind::Cond(Cond::Ne), BranchTarget::Cold(miss_cold));
    asm.emit(enc::tst_imm7(fixed_reg));
    asm.emit_branch(BranchKind::Cond(Cond::Ne), BranchTarget::Cold(miss_cold));

    asm.emit(enc::lsr_32(9, func_reg)); // w9 = sym_id
    let mut done_branches: Vec<usize> = Vec::new();

    if builtins.add_id != u32::MAX {
        emit_cmp_w9_u32(asm, builtins.add_id);
        let br_next = asm.here();
        asm.emit(0);
        asm.emit(enc::adds_reg(11, arg_reg, fixed_reg));
        asm.emit_branch(BranchKind::Cond(Cond::Vs), BranchTarget::Cold(miss_cold));
        if dst_reg != 11 {
            asm.emit(enc::mov_reg(dst_reg, 11));
        }
        done_branches.push(asm.here());
        asm.emit(0);
        let next_chk = asm.here();
        asm.code[br_next] = enc::b_cond_off(Cond::Ne, (next_chk - br_next) as i32);
    }

    if builtins.sub_id != u32::MAX {
        emit_cmp_w9_u32(asm, builtins.sub_id);
        let br_next = asm.here();
        asm.emit(0);
        // kind == 4 (Curry1): fixed - arg; kind == 5 (RCurry1): arg - fixed
        asm.emit(enc::cmp_imm12(kind_reg, 4));
        asm.emit(enc::csel(11, fixed_reg, arg_reg, Cond::Eq)); // lhs
        asm.emit(enc::csel(12, arg_reg, fixed_reg, Cond::Eq)); // rhs
        asm.emit(enc::subs_reg(11, 11, 12));
        asm.emit_branch(BranchKind::Cond(Cond::Vs), BranchTarget::Cold(miss_cold));
        if dst_reg != 11 {
            asm.emit(enc::mov_reg(dst_reg, 11));
        }
        done_branches.push(asm.here());
        asm.emit(0);
        let next_chk = asm.here();
        asm.code[br_next] = enc::b_cond_off(Cond::Ne, (next_chk - br_next) as i32);
    }

    asm.emit_branch(BranchKind::UncondB, BranchTarget::Cold(miss_cold));
    let after = asm.here();
    for br in done_branches {
        asm.code[br] = enc::b_off((after - br) as i32);
    }
}

/// Evaluate a 1-arg `0x105` BuiltinFn OR `0x405` `Curry1`/`RCurry1` in `fn_val_reg` on `arg_reg` into `dst_reg`.
/// Clobbers `x9`, `x11`, `x12`, and (for `0x405`) `x13`, `x14`, `x17`.
fn emit_inline_callable1_to_reg(
    asm: &mut Arm64Assembler,
    fn_val_reg: u8,
    arg_reg: u8,
    dst_reg: u8,
    builtins: &FastBuiltinIds,
    miss_cold: usize,
) {
    asm.emit(enc::and_imm_0xfff(11, fn_val_reg));
    asm.emit(enc::cmp_imm12(11, 0x105));
    let br_not_builtin = asm.here();
    asm.emit(0);

    asm.emit(enc::lsr_32(9, fn_val_reg));
    emit_inline_builtin1_sym_to_reg(asm, arg_reg, dst_reg, builtins, miss_cold);
    let br_done = asm.here();
    asm.emit(0);

    let try_nc = asm.here();
    asm.code[br_not_builtin] = enc::b_cond_off(Cond::Ne, (try_nc - br_not_builtin) as i32);
    asm.emit(enc::cmp_imm12(11, 0x405));
    asm.emit_branch(BranchKind::Cond(Cond::Ne), BranchTarget::Cold(miss_cold));
    asm.emit(enc::lsr_32(9, fn_val_reg)); // w9 = nc_idx
    asm.emit(enc::ldr_w_uimm(11, 28, 216)); // native_closures_len
    asm.emit(enc::cmp_w_reg(9, 11));
    asm.emit_branch(BranchKind::Cond(Cond::Hs), BranchTarget::Cold(miss_cold));
    asm.emit(enc::ldr_uimm(11, 28, 208)); // native_closures_ptr
    asm.emit(enc::add_lsl(11, 11, 9, 5)); // &native_closures[nc_idx] (32 bytes each)
    asm.emit(enc::ldr_uimm(17, 11, 0)); // kind
    asm.emit(enc::cmp_imm12(17, 4));
    let br_is_curry = asm.here();
    asm.emit(0);
    asm.emit(enc::cmp_imm12(17, 5));
    asm.emit_branch(BranchKind::Cond(Cond::Ne), BranchTarget::Cold(miss_cold));
    let is_curry = asm.here();
    asm.code[br_is_curry] = enc::b_cond_off(Cond::Eq, (is_curry - br_is_curry) as i32);
    asm.emit(enc::ldr_uimm(13, 11, 8)); // func
    asm.emit(enc::ldr_uimm(14, 11, 16)); // fixed_arg
    emit_inline_curry_to_reg(asm, (17, 13, 14), arg_reg, dst_reg, builtins, miss_cold);

    let done = asm.here();
    asm.code[br_done] = enc::b_off((done - br_done) as i32);
}

pub(crate) fn compile_arm64(
    program: &JitProgram,
    layout: &VerifiedLayout,
    min_arity: u16,
    safety_zero: bool,
    builtins: &FastBuiltinIds,
    float_pool: &[f64],
) -> Option<Arc<JitCode>> {
    // Frame capacity bound keeps `sub sp, sp, #frame_bytes` within imm12 (`<= 4080` bytes).
    if layout.max_slots > 450
        || min_arity > program.arity
        || (program.arity > 8 && (min_arity != program.arity || program.arity > 64))
    {
        return None;
    }

    let max_host_argc: u16 = program
        .ops
        .iter()
        .filter_map(|op| match op {
            JitOp::HostCall { argc, .. }
            | JitOp::CallExtern { argc, .. }
            | JitOp::CallExternPadded { argc, .. }
            | JitOp::CallGeneric { argc, .. } => Some(u16::from(*argc)),
            JitOp::CallIndirect(argc) | JitOp::CallDirectClosure { argc, .. } => {
                Some(u16::from(*argc) + 1)
            }
            JitOp::SetElem(_) => Some(3),
            JitOp::Subseq { has_end } => Some(if *has_end { 3 } else { 2 }),
            _ => None,
        })
        .max()
        .unwrap_or(0)
        .max(2);

    let (f64_slot_to_dreg, used_dregs, active_f64) = compute_unboxed_f64_plan(program, layout);
    let d_save_pairs = used_dregs.div_ceil(2);

    // Register-hoisted `(x26 = data_ptr, x27 = len)` for a pure single-entry `Schar` loop
    // when `layout.max_slots <= 7` (leaving callee-saved `x26` and `x27` completely unused).
    #[derive(Copy, Clone)]
    enum HoistedStrSrc {
        Local(u16),
        Global(u32),
        FlatUpval(u16),
        Upval(u16),
    }
    let mut hoisted_str: Option<(usize, usize, HoistedStrSrc)> = None; // (loop_start, loop_end, src)
    let mut hoisted_schar_pcs: Vec<bool> = Vec::new();
    if layout.max_slots <= 7 && program.ops.len() > 3 {
        let ops_len = program.ops.len();
        let mut loop_candidates: Vec<(usize, usize)> = Vec::new();
        for (end, &op) in program.ops.iter().enumerate() {
            if let Some(t) = op.branch_target() {
                let start = t as usize;
                if start < end && start < ops_len {
                    loop_candidates.push((start, end));
                }
            }
        }
        // Prefer innermost (tightest) loop first!
        loop_candidates.sort_by_key(|&(s, e)| e - s);
        'outer: for (start, end) in loop_candidates {
            if layout.depths[start].is_none() {
                continue;
            }
            // Reject loops with any external branch into `[start..=end]`.
            for (src, &src_op) in program.ops.iter().enumerate() {
                if src >= start && src <= end {
                    continue;
                }
                if let Some(t) = src_op.branch_target() {
                    let tu = t as usize;
                    if tu >= start && tu <= end {
                        continue 'outer;
                    }
                }
            }
            // Must be pure w.r.t. globals, calls, and vector mutation.
            for &lop in &program.ops[start..=end] {
                if matches!(
                    lop,
                    JitOp::SetGlobal(_)
                        | JitOp::BindDynamic(_)
                        | JitOp::UnbindDynamic(_)
                        | JitOp::CallExtern { .. }
                        | JitOp::CallExternPadded { .. }
                        | JitOp::CallIndirect(_)
                        | JitOp::CallDirectClosure { .. }
                        | JitOp::CallGeneric { .. }
                        | JitOp::CallSelf(_)
                        | JitOp::TailCallSelf(_)
                        | JitOp::HostCall { .. }
                        | JitOp::ClosSlotRead { .. }
                        | JitOp::InstanceSlotSet { .. }
                        | JitOp::SetElem(_)
                        | JitOp::TrimLocals(_)
                ) {
                    continue 'outer;
                }
            }
            let has_inner_target = |lo: usize, hi: usize| -> bool {
                program.ops[start..=end]
                    .iter()
                    .filter_map(JitOp::branch_target)
                    .any(|t| {
                        let tu = t as usize;
                        tu >= lo && tu <= hi
                    })
            };
            let schar_str_op = |ops: &[JitOp], pc: usize, start: usize| -> Option<JitOp> {
                if !matches!(ops[pc], JitOp::Schar) {
                    return None;
                }
                if pc >= start + 2
                    && !has_inner_target(pc - 1, pc)
                    && matches!(ops[pc - 1], JitOp::GetLocal(_) | JitOp::Const(_))
                {
                    return Some(ops[pc - 2]);
                }
                if pc >= start + 4
                    && !has_inner_target(pc - 3, pc)
                    && matches!(
                        ops[pc - 1],
                        JitOp::Logand2
                            | JitOp::Mod2
                            | JitOp::Rem2
                            | JitOp::Logior2
                            | JitOp::Add2
                            | JitOp::Sub2
                    )
                    && matches!(ops[pc - 2], JitOp::GetLocal(_) | JitOp::Const(_))
                    && matches!(ops[pc - 3], JitOp::GetLocal(_) | JitOp::Const(_))
                {
                    return Some(ops[pc - 4]);
                }
                None
            };
            // Look for `GetLocal(s)/GetGlobal(sym); <idx>; Schar` inside `[start..=end]`.
            for pc in (start + 2)..=end {
                let Some(str_op) = schar_str_op(&program.ops, pc, start) else {
                    continue;
                };
                let src = match str_op {
                    JitOp::GetLocal(slot) => {
                        let written = program.ops[start..=end].iter().any(|&lop| match lop {
                            JitOp::SetLocal(s)
                            | JitOp::PopSetLocal(s)
                            | JitOp::SetCellLocal(s) => s == slot,
                            JitOp::AddAssignLocal { dst, .. }
                            | JitOp::AddConstAssignLocal { dst, .. }
                            | JitOp::SubConstAssignLocal { dst, .. } => dst == slot,
                            JitOp::ConsStep {
                                cur_slot, var_slot, ..
                            } => cur_slot == slot || var_slot == slot,
                            _ => false,
                        });
                        if written || layout.depths[start].is_some_and(|d| slot >= d) {
                            continue;
                        }
                        HoistedStrSrc::Local(slot)
                    }
                    JitOp::GetGlobal(sym) => HoistedStrSrc::Global(sym),
                    JitOp::GetFlatUpval(up_idx) => HoistedStrSrc::FlatUpval(up_idx),
                    JitOp::GetUpval(up_idx) => {
                        let written = program.ops[start..=end].iter().any(|&lop| {
                            matches!(
                                lop,
                                JitOp::SetUpval(u) if u == up_idx
                            ) || matches!(
                                lop,
                                JitOp::SetCellLocal(_) | JitOp::AddConstUpval { .. }
                            )
                        });
                        if written {
                            continue;
                        }
                        HoistedStrSrc::Upval(up_idx)
                    }
                    _ => continue,
                };
                hoisted_schar_pcs.resize(ops_len, false);
                hoisted_schar_pcs[pc] = true;
                // Also match any other `Schar` in the same loop reading the exact same source.
                for (pc2, slot_flag) in hoisted_schar_pcs
                    .iter_mut()
                    .enumerate()
                    .take(end + 1)
                    .skip(start + 2)
                {
                    let Some(str_op2) = schar_str_op(&program.ops, pc2, start) else {
                        continue;
                    };
                    let same = match (src, str_op2) {
                        (HoistedStrSrc::Local(a), JitOp::GetLocal(b))
                        | (HoistedStrSrc::FlatUpval(a), JitOp::GetFlatUpval(b))
                        | (HoistedStrSrc::Upval(a), JitOp::GetUpval(b)) => a == b,
                        (HoistedStrSrc::Global(a), JitOp::GetGlobal(b)) => a == b,
                        _ => false,
                    };
                    if same {
                        *slot_flag = true;
                    }
                }
                hoisted_str = Some((start, end, src));
                break 'outer;
            }
        }
    }

    let reg_slots = if hoisted_str.is_some() {
        9
    } else {
        layout.max_slots.min(9)
    };
    let save_pairs = reg_slots.div_ceil(2);
    let d_save_base = 16 + save_pairs * 16;
    let host_out_off = d_save_base + d_save_pairs * 16;
    let host_args_base = host_out_off + 16;
    let host_args_bytes = (max_host_argc * 8).next_multiple_of(16);
    let spill_base = host_args_base + host_args_bytes;
    let spill_slots = layout.max_slots.saturating_sub(9);
    let frame_bytes = i32::from(spill_base + spill_slots.div_ceil(2) * 16);
    if frame_bytes > 4080 {
        return None;
    }

    let op_produces_mv = |op: JitOp| -> bool {
        matches!(
            op,
            JitOp::CallExtern { .. }
                | JitOp::CallExternPadded { .. }
                | JitOp::CallIndirect(_)
                | JitOp::CallDirectClosure { .. }
                | JitOp::CallGeneric { .. }
                | JitOp::CallSelf(_)
                | JitOp::TailCallSelf(_)
                | JitOp::Truncate2
                | JitOp::Floor2
        ) || matches!(op, JitOp::HostCall { kind, .. } if host_op::may_produce_mv(u32::from(kind)))
    };
    let may_produce_mv_locally = program.ops.iter().any(|&op| {
        !matches!(op, JitOp::CallSelf(_) | JitOp::TailCallSelf(_)) && op_produces_mv(op)
    });
    let has_self_call = program
        .ops
        .iter()
        .any(|op| matches!(op, JitOp::CallSelf(_) | JitOp::TailCallSelf(_)));
    let has_mv_consumer = program.ops.iter().any(|op| {
        matches!(
            op,
            JitOp::HostCall { kind, .. }
                if matches!(
                    u32::from(*kind),
                    host_op::COLLECT_MV
                        | host_op::NTH_VALUE_CONST
                        | host_op::BIND_MV_1
                        | host_op::BIND_MV_STASH
                        | host_op::BIND_MV_SLOT
                )
        )
    });
    let clear_mv_on_value_ops = may_produce_mv_locally || (has_self_call && has_mv_consumer);
    let clear_mv_on_entry = clear_mv_on_value_ops || (!may_produce_mv_locally && has_self_call && !has_mv_consumer);
    // Forward reachability: `mv_reachable_before[pc]` is true iff an MV-producing op can execute
    // before `pc`. Loops that execute before a trailing MV call (e.g. `(round acc)` after a loop)
    // emit ZERO `ctx.mv_active = 0` stores per iteration!
    let mut mv_reachable_before = vec![false; program.ops.len()];
    if clear_mv_on_value_ops {
        let mut changed = true;
        while changed {
            changed = false;
            for (i, &op) in program.ops.iter().enumerate() {
                if layout.depths[i].is_none() {
                    continue;
                }
                let out_dirty = mv_reachable_before[i] || op_produces_mv(op);
                if !out_dirty {
                    continue;
                }
                if let Some(t) = op.branch_target()
                    && (t as usize) < program.ops.len()
                    && !mv_reachable_before[t as usize]
                {
                    mv_reachable_before[t as usize] = true;
                    changed = true;
                }
                if !matches!(
                    op,
                    JitOp::Jump(_) | JitOp::Return | JitOp::TailCallSelf(_)
                ) && i + 1 < program.ops.len()
                    && !mv_reachable_before[i + 1]
                {
                    mv_reachable_before[i + 1] = true;
                    changed = true;
                }
            }
        }
    }

    let (slot_to_reg, slot_to_spill) = compute_slot_allocation(program, layout);
    let mut asm = Arm64Assembler::new(
        host_args_base,
        host_out_off,
        spill_base,
        clear_mv_on_value_ops,
        slot_to_reg,
        slot_to_spill,
    );

    // 1. C-ABI trampoline (`args_ptr: *const u64, ctx: *mut JitRuntimeCtx -> u64`).
    // Preserve host `x28` + `x30` once on entry and pin `x28 = ctx` for all inner JIT frames.
    asm.emit(enc::stp_pre_sp(28, 30, -16));
    asm.emit(enc::mov_reg(28, 1));
    if program.arity > 0 && program.arity <= 8 {
        asm.emit(enc::mov_reg(9, 0));
        for i in 0..program.arity {
            asm.emit(enc::ldr_uimm(i as u8, 9, i * 8));
        }
    }
    asm.emit_branch(BranchKind::CallBL, BranchTarget::InternalEntry);
    asm.emit(enc::ldp_post_sp(28, 30, 16));
    asm.emit(enc::ret());

    // 2. Internal recursive ABI entry (`x0..x(arity-1) -> x0`, or `x0 = args_ptr` when `arity > 8`).
    let internal_entry = asm.here();
    asm.emit(enc::sub_x_imm12(31, 31, frame_bytes as u16));
    asm.emit(enc::stp_base(29, 30, 31, 0));
    for p in 0..save_pairs {
        let r1 = 19 + (p * 2) as u8;
        let r2 = r1 + 1;
        asm.emit(enc::stp_sp(r1, r2, 16 + p * 16));
    }
    for p in 0..d_save_pairs {
        let d1 = 8 + (p * 2) as u8;
        let d2 = d1 + 1;
        asm.emit(enc::stp_d_sp(d1, d2, d_save_base + p * 16));
    }
    if clear_mv_on_entry {
        asm.emit(enc::str_w_uimm(31, 28, 76)); // ctx.mv_active = 0 on entry
    }

    let internal_loop = asm.here();
    if program.arity <= 8 {
        for i in 0..program.arity {
            asm.store_slot(i, i as u8);
        }
    } else {
        for i in 0..program.arity {
            asm.emit(enc::ldr_uimm(9, 0, i * 8));
            asm.store_slot(i, 9);
        }
    }

    // Collect incoming branch targets and reference counts so peepholes only fuse unreferenced blocks.
    let mut branch_targets = vec![false; program.ops.len()];
    let mut branch_target_counts = vec![0_u32; program.ops.len()];
    for (src, &op) in program.ops.iter().enumerate() {
        if layout.depths[src].is_none() {
            continue;
        }
        if let Some(t) = op.branch_target()
            && (t as usize) < program.ops.len()
        {
            branch_targets[t as usize] = true;
            branch_target_counts[t as usize] = branch_target_counts[t as usize].saturating_add(1);
        }
    }

    // 3. Emit body instructions.
    let mut op_offsets = vec![0_usize; program.ops.len()];
    let mut skip_remaining = 0_usize;
    for (pc, &op) in program.ops.iter().enumerate() {
        let pre_guards = if safety_zero {
            0
        } else {
            layout.preheader_fixnum_guards[pc]
        };
        if pre_guards != 0 && layout.depths[pc].is_some() {
            for s in 0..layout.max_slots.min(64) {
                if Arm64Assembler::is_known(pre_guards, s) {
                    let r = asm.load_slot(s, 9);
                    asm.guard_fixnum1(r, BranchTarget::Deopt);
                }
            }
        }

        if let Some((h_start, _h_end, h_src)) = hoisted_str
            && pc == h_start
            && layout.depths[pc].is_some()
        {
            // Preheader: cache `(x26 = data_ptr, x27 = len)` for heap ASCII string,
            // or `x26 = 0` sentinel if unbound / ShortStr / Unicode.
            asm.emit(enc::movz(26, 0, 0));
            let br_not_ascii = match h_src {
                HoistedStrSrc::Local(slot) => {
                    let ra = asm.load_slot(slot, 9);
                    asm.emit(enc::and_imm_0xf(15, ra));
                    asm.emit(enc::cmp_imm12(15, 4)); // TAG_VECTOR
                    let br1 = asm.here();
                    asm.emit(0);
                    asm.emit(enc::lsr_32(11, ra));
                    asm.emit(enc::ldr_uimm(14, 28, 88)); // vec_descs_ptr
                    asm.emit(enc::add_lsl(14, 14, 11, 4));
                    asm.emit(enc::ldp_w_base(11, 12, 14, 8)); // len, kind
                    asm.emit(enc::ldr_uimm(13, 14, 0)); // ptr
                    asm.emit(enc::and_w_imm_not4(15, 12));
                    asm.emit(enc::cmp_w_imm12(15, 2)); // KIND_ASCII_STR or KIND_ASCII_STR_RO
                    let br2 = asm.here();
                    asm.emit(0);
                    asm.emit(enc::mov_reg(26, 13));
                    asm.emit(enc::mov_w_reg(27, 11));
                    (None, br1, br2)
                }
                HoistedStrSrc::Global(sym_raw) => {
                    asm.emit_mov_imm64(9, u64::from(sym_raw));
                    asm.emit(enc::ldr_uimm(11, 28, 344)); // sym_values_ptr
                    asm.emit(enc::add_lsl(11, 11, 9, 3));
                    asm.emit(enc::ldr_uimm(9, 11, 0)); // sym_values[sym_raw]
                    asm.emit(enc::cmp_imm12(9, Value::UNBOUND.0 as u16));
                    let br0 = asm.here();
                    asm.emit(0);
                    asm.emit(enc::and_imm_0xf(15, 9));
                    asm.emit(enc::cmp_imm12(15, 4)); // TAG_VECTOR
                    let br1 = asm.here();
                    asm.emit(0);
                    asm.emit(enc::lsr_32(11, 9));
                    asm.emit(enc::ldr_uimm(14, 28, 88)); // vec_descs_ptr
                    asm.emit(enc::add_lsl(14, 14, 11, 4));
                    asm.emit(enc::ldp_w_base(11, 12, 14, 8)); // len, kind
                    asm.emit(enc::ldr_uimm(13, 14, 0)); // ptr
                    asm.emit(enc::and_w_imm_not4(15, 12));
                    asm.emit(enc::cmp_w_imm12(15, 2)); // KIND_ASCII_STR or KIND_ASCII_STR_RO
                    let br2 = asm.here();
                    asm.emit(0);
                    asm.emit(enc::mov_reg(26, 13));
                    asm.emit(enc::mov_w_reg(27, 11));
                    (Some(br0), br1, br2)
                }
                HoistedStrSrc::FlatUpval(up_idx) => {
                    asm.emit(enc::ldr_uimm(13, 28, 192)); // cur_upvals_ptr
                    if up_idx < 1024 {
                        asm.emit(enc::ldr_uimm(9, 13, up_idx * 8));
                    } else {
                        asm.emit(enc::movz(10, up_idx, 0));
                        asm.emit(enc::ldr_x_reg_lsl3(9, 13, 10));
                    }
                    asm.emit(enc::and_imm_0xf(15, 9));
                    asm.emit(enc::cmp_imm12(15, 4)); // TAG_VECTOR
                    let br1 = asm.here();
                    asm.emit(0);
                    asm.emit(enc::lsr_32(11, 9));
                    asm.emit(enc::ldr_uimm(14, 28, 88)); // vec_descs_ptr
                    asm.emit(enc::add_lsl(14, 14, 11, 4));
                    asm.emit(enc::ldp_w_base(11, 12, 14, 8)); // len, kind
                    asm.emit(enc::ldr_uimm(13, 14, 0)); // ptr
                    asm.emit(enc::and_w_imm_not4(15, 12));
                    asm.emit(enc::cmp_w_imm12(15, 2)); // KIND_ASCII_STR or KIND_ASCII_STR_RO
                    let br2 = asm.here();
                    asm.emit(0);
                    asm.emit(enc::mov_reg(26, 13));
                    asm.emit(enc::mov_w_reg(27, 11));
                    (None, br1, br2)
                }
                HoistedStrSrc::Upval(up_idx) => {
                    asm.emit(enc::ldr_w_uimm(15, 28, 152)); // lexical_cells_len
                    asm.emit(enc::cmp_w_imm12(15, 0));
                    let br0 = asm.here();
                    asm.emit(0);
                    asm.emit(enc::ldr_uimm(13, 28, 192)); // cur_upvals_ptr
                    asm.emit(enc::ldr_uimm(12, 28, 144)); // lexical_cells_ptr
                    if up_idx < 1024 {
                        asm.emit(enc::ldr_w_uimm(10, 13, up_idx * 4)); // x10 = cell_id
                    } else {
                        asm.emit(enc::movz(10, up_idx, 0));
                        asm.emit(enc::add_lsl(13, 13, 10, 2));
                        asm.emit(enc::ldr_w_uimm(10, 13, 0));
                    }
                    asm.emit(enc::ldr_x_reg_lsl3(9, 12, 10));
                    asm.emit(enc::and_imm_0xf(15, 9));
                    asm.emit(enc::cmp_imm12(15, 4)); // TAG_VECTOR
                    let br1 = asm.here();
                    asm.emit(0);
                    asm.emit(enc::lsr_32(11, 9));
                    asm.emit(enc::ldr_uimm(14, 28, 88)); // vec_descs_ptr
                    asm.emit(enc::add_lsl(14, 14, 11, 4));
                    asm.emit(enc::ldp_w_base(11, 12, 14, 8)); // len, kind
                    asm.emit(enc::ldr_uimm(13, 14, 0)); // ptr
                    asm.emit(enc::and_w_imm_not4(15, 12));
                    asm.emit(enc::cmp_w_imm12(15, 2)); // KIND_ASCII_STR or KIND_ASCII_STR_RO
                    let br2 = asm.here();
                    asm.emit(0);
                    asm.emit(enc::mov_reg(26, 13));
                    asm.emit(enc::mov_w_reg(27, 11));
                    (Some(br0), br1, br2)
                }
            };
            let lbl_done = asm.here();
            if let Some(br0) = br_not_ascii.0 {
                asm.code[br0] = enc::b_cond_off(Cond::Eq, (lbl_done - br0) as i32);
            }
            asm.code[br_not_ascii.1] =
                enc::b_cond_off(Cond::Ne, (lbl_done - br_not_ascii.1) as i32);
            asm.code[br_not_ascii.2] =
                enc::b_cond_off(Cond::Ne, (lbl_done - br_not_ascii.2) as i32);
        }

        op_offsets[pc] = asm.here();
        if skip_remaining > 0 {
            skip_remaining -= 1;
            continue;
        }
        let Some(d) = layout.depths[pc] else {
            continue;
        };
        asm.clear_mv_on_value_ops = clear_mv_on_value_ops && mv_reachable_before[pc];
        let fixnum_mask = if safety_zero {
            u64::MAX
        } else {
            layout.fixnum_masks[pc]
        };
        let non_nil_mask = layout.non_nil_masks[pc];
        let cons_mask = layout.cons_masks[pc];
        let cur_f64 = active_f64[pc];
        let next_f64 = active_f64.get(pc + 1).copied().unwrap_or(0);
        let next_d_mask = depth_mask(layout.depths.get(pc + 1).copied().flatten());
        let next_pc = (pc + 1) as u32;

        // SBCL-inspired ARM64 peepholes (pred.lisp / insts.lisp):
        // 1. Branchless `TST + FNEG + FCSEL` for `(if (zerop (logand x pow2)) a (- 0 b))`
        //    and `TST + FCSEL` for `(if (zerop (logand x pow2)) a b)` on unboxed f64 slots.
        if let JitOp::GetLocal(idx_slot) = op
            && idx_slot < 64
            && pc + 4 < program.ops.len()
            && (1..=4).all(|k| branch_target_counts[pc + k] == 0)
            && let JitOp::Const(mask_val) = program.ops[pc + 1]
            && let Some(mask_fix) = mask_val.as_fixnum()
            && mask_fix > 0
            && (mask_fix & (mask_fix - 1)) == 0
            && (mask_fix.trailing_zeros() + 3) < 64
            && matches!(program.ops[pc + 2], JitOp::Logand2)
            && matches!(program.ops[pc + 3], JitOp::Zerop)
        {
            let bit = (mask_fix.trailing_zeros() as u8) + 3;
            // 1a. 10-op negated f64 diamond -> TST + FNEG + FCSEL (3 insns, 0 branches!)
            if pc + 9 < program.ops.len()
                && d < 64
                && branch_target_counts[pc + 5] == 0
                && branch_target_counts[pc + 6] == 0
                && branch_target_counts[pc + 7] == 1
                && branch_target_counts[pc + 8] == 0
                && branch_target_counts[pc + 9] == 0
                && matches!(program.ops[pc + 4], JitOp::JumpIfNil(t) if t == (pc + 7) as u32)
                && let JitOp::GetLocal(then_slot) = program.ops[pc + 5]
                && then_slot < 64
                && (cur_f64 & (1_u64 << then_slot)) != 0
                && matches!(program.ops[pc + 6], JitOp::Jump(t) if t == (pc + 10) as u32)
                && matches!(program.ops[pc + 7], JitOp::Const(z) if z == Value::from_fixnum(0))
                && let JitOp::GetLocal(else_slot) = program.ops[pc + 8]
                && else_slot < 64
                && (cur_f64 & (1_u64 << else_slot)) != 0
                && matches!(program.ops[pc + 9], JitOp::Sub2)
                && let join_pc = pc + 10
                && let join_f64 = active_f64.get(join_pc).copied().unwrap_or(0)
                && (join_f64 & (1_u64 << d)) != 0
            {
                let r_idx = asm.load_slot(idx_slot, 9);
                if !Arm64Assembler::is_known(fixnum_mask, idx_slot) {
                    asm.guard_fixnum1(r_idx, BranchTarget::Deopt);
                }
                let d_then = f64_slot_to_dreg[usize::from(then_slot)].unwrap();
                let d_else = f64_slot_to_dreg[usize::from(else_slot)].unwrap();
                let d_dst = f64_slot_to_dreg[usize::from(d)].unwrap();
                asm.emit(enc::tst_imm_bit(r_idx, bit));
                asm.emit(enc::fneg_d(0, d_else));
                asm.emit(enc::fcsel_d(d_dst, d_then, 0, Cond::Eq));
                asm.clear_mv_if_needed();
                let join_d_mask = depth_mask(layout.depths.get(join_pc).copied().flatten());
                let drop_box = (cur_f64 & !join_f64 & join_d_mask) & !(1_u64 << d);
                if drop_box != 0 {
                    asm.emit_box_f64_mask(drop_box, &f64_slot_to_dreg);
                }
                skip_remaining = 9;
                continue;
            }
            // 1b. 8-op direct f64 diamond -> TST + FCSEL (2 insns, 0 branches!)
            if pc + 7 < program.ops.len()
                && d < 64
                && branch_target_counts[pc + 5] == 0
                && branch_target_counts[pc + 6] == 0
                && branch_target_counts[pc + 7] == 1
                && matches!(program.ops[pc + 4], JitOp::JumpIfNil(t) if t == (pc + 7) as u32)
                && let JitOp::GetLocal(then_slot) = program.ops[pc + 5]
                && then_slot < 64
                && (cur_f64 & (1_u64 << then_slot)) != 0
                && matches!(program.ops[pc + 6], JitOp::Jump(t) if t == (pc + 8) as u32)
                && let JitOp::GetLocal(else_slot) = program.ops[pc + 7]
                && else_slot < 64
                && (cur_f64 & (1_u64 << else_slot)) != 0
                && let join_pc = pc + 8
                && let join_f64 = active_f64.get(join_pc).copied().unwrap_or(0)
                && (join_f64 & (1_u64 << d)) != 0
            {
                let r_idx = asm.load_slot(idx_slot, 9);
                if !Arm64Assembler::is_known(fixnum_mask, idx_slot) {
                    asm.guard_fixnum1(r_idx, BranchTarget::Deopt);
                }
                let d_then = f64_slot_to_dreg[usize::from(then_slot)].unwrap();
                let d_else = f64_slot_to_dreg[usize::from(else_slot)].unwrap();
                let d_dst = f64_slot_to_dreg[usize::from(d)].unwrap();
                asm.emit(enc::tst_imm_bit(r_idx, bit));
                asm.emit(enc::fcsel_d(d_dst, d_then, d_else, Cond::Eq));
                asm.clear_mv_if_needed();
                let join_d_mask = depth_mask(layout.depths.get(join_pc).copied().flatten());
                let drop_box = (cur_f64 & !join_f64 & join_d_mask) & !(1_u64 << d);
                if drop_box != 0 {
                    asm.emit_box_f64_mask(drop_box, &f64_slot_to_dreg);
                }
                skip_remaining = 7;
                continue;
            }
            // 1c. General 5-op bit-test branch -> single TBNZ / TBZ!
            if Arm64Assembler::is_known(fixnum_mask, idx_slot)
                && let JitOp::JumpIfNil(target) | JitOp::JumpIfTruthy(target) = program.ops[pc + 4]
            {
                let fall_pc = pc + 5;
                let tgt_f64 = active_f64.get(target as usize).copied().unwrap_or(0);
                let tgt_d = depth_mask(layout.depths.get(target as usize).copied().flatten());
                let fall_f64 = active_f64.get(fall_pc).copied().unwrap_or(0);
                let fall_d = depth_mask(layout.depths.get(fall_pc).copied().flatten());
                if (cur_f64 & !tgt_f64 & tgt_d) == 0 && (cur_f64 & !fall_f64 & fall_d) == 0 {
                    let r_idx = asm.load_slot(idx_slot, 9);
                    let kind = match program.ops[pc + 4] {
                        JitOp::JumpIfNil(_) => BranchKind::Tbnz { rt: r_idx, bit },
                        JitOp::JumpIfTruthy(_) => BranchKind::Tbz { rt: r_idx, bit },
                        _ => unreachable!(),
                    };
                    asm.clear_mv_if_needed();
                    asm.emit_branch(kind, BranchTarget::Op(target));
                    skip_remaining = 4;
                    continue;
                }
            }
        }

        // 2. Standalone `Const(0); GetLocal(src_f64); Sub2` -> single `FNEG Dd, Ds`!
        if op == JitOp::Const(Value::from_fixnum(0))
            && d < 64
            && pc + 2 < program.ops.len()
            && branch_target_counts[pc + 1] == 0
            && branch_target_counts[pc + 2] == 0
            && let JitOp::GetLocal(src_slot) = program.ops[pc + 1]
            && src_slot < 64
            && (cur_f64 & (1_u64 << src_slot)) != 0
            && matches!(program.ops[pc + 2], JitOp::Sub2)
            && let after_pc = pc + 3
            && let after_f64 = active_f64.get(after_pc).copied().unwrap_or(0)
            && (after_f64 & (1_u64 << d)) != 0
        {
            let d_src = f64_slot_to_dreg[usize::from(src_slot)].unwrap();
            let d_dst = f64_slot_to_dreg[usize::from(d)].unwrap();
            asm.emit(enc::fneg_d(d_dst, d_src));
            asm.clear_mv_if_needed();
            let after_d_mask = depth_mask(layout.depths.get(after_pc).copied().flatten());
            let drop_box = (cur_f64 & !after_f64 & after_d_mask) & !(1_u64 << d);
            if drop_box != 0 {
                asm.emit_box_f64_mask(drop_box, &f64_slot_to_dreg);
            }
            skip_remaining = 2;
            continue;
        }

        // 2b. In-place f64 accumulate: `GetLocal(acc); Const(c_f64); GetLocal(x_f64); Add2|Sub2|Mul2; Add2|Sub2; (PopSetLocal(acc) | SetLocal(acc); [TrimLocals(_);] Pop)`
        // Eliminates the `FMOV D_tmp, D_acc` -> `FADD` -> `FMOV D_acc, D_tmp` critical-path copies
        // (on Apple Silicon, scalar `FMOV Dd, Dn` adds 2 cycles latency each -> +4 cycles per iter!).
        if let JitOp::GetLocal(acc_slot) = op
            && acc_slot < 64
            && (cur_f64 & (1_u64 << acc_slot)) != 0
            && pc + 5 < program.ops.len()
            && (1..=5).all(|k| branch_target_counts[pc + k] == 0)
            && let JitOp::Const(c_val) = program.ops[pc + 1]
            && matches!(c_val.as_heap_number(), Some((0, _)))
            && let JitOp::GetLocal(x_slot) = program.ops[pc + 2]
            && x_slot < 64
            && x_slot != acc_slot
            && (cur_f64 & (1_u64 << x_slot)) != 0
            && matches!(
                program.ops[pc + 3],
                JitOp::Add2 | JitOp::Sub2 | JitOp::Mul2
            )
            && matches!(program.ops[pc + 4], JitOp::Add2 | JitOp::Sub2)
        {
            let tail_skip = if matches!(program.ops[pc + 5], JitOp::PopSetLocal(a2) if a2 == acc_slot)
            {
                Some(5_usize)
            } else if pc + 6 < program.ops.len()
                && branch_target_counts[pc + 6] == 0
                && matches!(program.ops[pc + 5], JitOp::SetLocal(a2) if a2 == acc_slot)
                && matches!(program.ops[pc + 6], JitOp::Pop)
            {
                Some(6_usize)
            } else if pc + 7 < program.ops.len()
                && branch_target_counts[pc + 6] == 0
                && branch_target_counts[pc + 7] == 0
                && matches!(program.ops[pc + 5], JitOp::SetLocal(a2) if a2 == acc_slot)
                && matches!(program.ops[pc + 6], JitOp::TrimLocals(_))
                && matches!(program.ops[pc + 7], JitOp::Pop)
            {
                Some(7_usize)
            } else {
                None
            };
            if let Some(ts) = tail_skip {
                let after_pc = pc + ts + 1;
                let after_f64 = active_f64.get(after_pc).copied().unwrap_or(0);
                if (after_f64 & (1_u64 << acc_slot)) != 0 {
                    let d_acc = f64_slot_to_dreg[usize::from(acc_slot)].unwrap();
                    let d_x = f64_slot_to_dreg[usize::from(x_slot)].unwrap();
                    asm.emit_load_f64_const_to_dreg(c_val, 0, float_pool);
                    asm.emit(match program.ops[pc + 3] {
                        JitOp::Add2 => enc::fadd_d(0, 0, d_x),
                        JitOp::Sub2 => enc::fsub_d(0, 0, d_x),
                        JitOp::Mul2 => enc::fmul_d(0, 0, d_x),
                        _ => unreachable!(),
                    });
                    asm.emit(match program.ops[pc + 4] {
                        JitOp::Add2 => enc::fadd_d(d_acc, d_acc, 0),
                        JitOp::Sub2 => enc::fsub_d(d_acc, d_acc, 0),
                        _ => unreachable!(),
                    });
                    asm.clear_mv_if_needed();
                    let after_d_mask = depth_mask(layout.depths.get(after_pc).copied().flatten());
                    let drop_box = (cur_f64 & !after_f64 & after_d_mask) & !(1_u64 << acc_slot);
                    if drop_box != 0 {
                        asm.emit_box_f64_mask(drop_box, &f64_slot_to_dreg);
                    }
                    skip_remaining = ts;
                    continue;
                }
            }
        }

        // 3. Hoisted tight-loop specializations (with automatic fallthrough to general loop on guard miss):
        // 3a. SimpleVector stride-fill loop (e.g. sieve marking loop: 4-instruction ARM64 inner loop!)
        if cur_f64 == 0
            && let JitOp::JumpIfNotCmpLocal {
                cmp: cmp @ (JitCmp::Le | JitCmp::Lt),
                lhs: idx_slot,
                rhs: lim_slot,
                target: end_pc,
            } = op
            && pc + 7 < program.ops.len()
            && (1..=7).all(|k| branch_target_counts[pc + k] == 0)
            && let JitOp::GetLocal(vec_slot) = program.ops[pc + 1]
            && matches!(program.ops[pc + 2], JitOp::GetLocal(j2) if j2 == idx_slot)
            && let JitOp::Const(fill_val) = program.ops[pc + 3]
            && matches!(program.ops[pc + 4], JitOp::SetElem(0))
            && matches!(program.ops[pc + 5], JitOp::Pop)
            && let JitOp::AddAssignLocal {
                dst: j3,
                rhs: step_slot,
            } = program.ops[pc + 6]
            && j3 == idx_slot
            && step_slot != idx_slot
            && vec_slot != idx_slot
            && lim_slot != idx_slot
            && matches!(program.ops[pc + 7], JitOp::Jump(t) if t as usize == pc)
        {
            asm.emit_vec_stride_fill_fast_loop(
                vec_slot, idx_slot, lim_slot, step_slot, fill_val, cmp, end_pc,
            );
        }

        // 3b. SimpleVector fixnum sum loop (e.g. sieve prime counting loop)
        if cur_f64 == 0
            && let JitOp::JumpIfNotCmpLocal {
                cmp: JitCmp::Ge,
                lhs: idx_slot,
                rhs: lim_slot,
                target: t_body,
            } = op
            && t_body as usize == pc + 2
            && pc + 9 < program.ops.len()
            && branch_target_counts[pc + 1] == 0
            && branch_target_counts[pc + 2] == 1
            && (3..=9).all(|k| branch_target_counts[pc + k] == 0)
            && let JitOp::Jump(end_pc) = program.ops[pc + 1]
            && let JitOp::GetLocal(cnt_slot) = program.ops[pc + 2]
            && let JitOp::GetLocal(vec_slot) = program.ops[pc + 3]
            && matches!(program.ops[pc + 4], JitOp::GetLocal(i2) if i2 == idx_slot)
            && matches!(program.ops[pc + 5], JitOp::Aref)
            && matches!(program.ops[pc + 6], JitOp::Add2)
            && matches!(program.ops[pc + 7], JitOp::PopSetLocal(c2) if c2 == cnt_slot)
            && matches!(
                program.ops[pc + 8],
                JitOp::AddConstAssignLocal { dst: i3, imm }
                    if i3 == idx_slot && imm == Value::from_fixnum(1)
            )
            && matches!(program.ops[pc + 9], JitOp::Jump(t) if t as usize == pc)
            && cnt_slot != idx_slot
            && cnt_slot != vec_slot
            && cnt_slot != lim_slot
            && vec_slot != idx_slot
            && lim_slot != idx_slot
        {
            asm.emit_vec_sum_fast_loop(cnt_slot, vec_slot, idx_slot, lim_slot, end_pc);
        }

        // 3b2. SimpleVector count-equal loop (`dotimes (i lim cnt) (when (= (svref v i) k) (incf cnt))`)
        if cur_f64 == 0
            && let JitOp::JumpIfNotCmpLocal {
                cmp: JitCmp::Ge,
                lhs: idx_slot,
                rhs: lim_slot,
                target: t_body,
            } = op
            && t_body as usize == pc + 2
            && pc + 15 < program.ops.len()
            && branch_target_counts[pc + 1] == 0
            && branch_target_counts[pc + 2] == 1
            && (3..=11).all(|k| branch_target_counts[pc + k] == 0)
            && branch_target_counts[pc + 12] == 1
            && branch_target_counts[pc + 13] == 1
            && branch_target_counts[pc + 14] == 0
            && branch_target_counts[pc + 15] == 0
            && let JitOp::Jump(end_pc) = program.ops[pc + 1]
            && let JitOp::GetLocal(vec_slot) = program.ops[pc + 2]
            && matches!(program.ops[pc + 3], JitOp::GetLocal(i2) if i2 == idx_slot)
            && matches!(program.ops[pc + 4], JitOp::Aref)
            && let JitOp::Const(target_val) = program.ops[pc + 5]
            && target_val.as_fixnum().is_some()
            && matches!(program.ops[pc + 6], JitOp::Cmp2(JitCmp::NumEq))
            && matches!(program.ops[pc + 7], JitOp::JumpIfNil(t) if t as usize == pc + 12)
            && let JitOp::AddLocalConst {
                slot: cnt_slot,
                imm: inc_val,
            } = program.ops[pc + 8]
            && inc_val == Value::from_fixnum(1)
            && matches!(program.ops[pc + 9], JitOp::SetLocal(c2) if c2 == cnt_slot)
            && matches!(program.ops[pc + 10], JitOp::ClearMV)
            && matches!(program.ops[pc + 11], JitOp::Jump(t) if t as usize == pc + 13)
            && matches!(program.ops[pc + 12], JitOp::Nil)
            && matches!(program.ops[pc + 13], JitOp::Pop)
            && matches!(
                program.ops[pc + 14],
                JitOp::AddConstAssignLocal { dst: i3, imm }
                    if i3 == idx_slot && imm == Value::from_fixnum(1)
            )
            && matches!(program.ops[pc + 15], JitOp::Jump(t) if t as usize == pc)
            && cnt_slot != idx_slot
            && cnt_slot != vec_slot
            && cnt_slot != lim_slot
            && vec_slot != idx_slot
            && lim_slot != idx_slot
        {
            asm.emit_vec_count_eq_fast_loop(
                cnt_slot, vec_slot, idx_slot, lim_slot, target_val, end_pc,
            );
        }

        // 3d. 2x-unrolled inverted exact-IEEE-754 alternating-step f64 loop
        if cur_f64 != 0
            && let JitOp::JumpIfNotCmpLocal {
                cmp: JitCmp::Ge,
                lhs: idx_slot,
                rhs: lim_slot,
                target: t_body,
            } = op
            && t_body as usize == pc + 2
            && pc + 22 < program.ops.len()
            && branch_target_counts[pc + 1] == 0
            && branch_target_counts[pc + 2] == 1
            && (3..=8).all(|k| branch_target_counts[pc + k] == 0)
            && branch_target_counts[pc + 9] == 1
            && branch_target_counts[pc + 10] == 0
            && branch_target_counts[pc + 11] == 0
            && branch_target_counts[pc + 12] == 1
            && (13..=22).all(|k| branch_target_counts[pc + k] == 0)
            && let JitOp::Jump(end_pc) = program.ops[pc + 1]
            && matches!(program.ops[pc + 2], JitOp::GetLocal(i2) if i2 == idx_slot)
            && matches!(program.ops[pc + 3], JitOp::Const(v) if v == Value::from_fixnum(1))
            && matches!(program.ops[pc + 4], JitOp::Logand2)
            && matches!(program.ops[pc + 5], JitOp::Zerop)
            && matches!(program.ops[pc + 6], JitOp::JumpIfNil(t) if t as usize == pc + 9)
            && let JitOp::GetLocal(step_slot) = program.ops[pc + 7]
            && step_slot < 64
            && (cur_f64 & (1_u64 << step_slot)) != 0
            && matches!(program.ops[pc + 8], JitOp::Jump(t) if t as usize == pc + 12)
            && matches!(program.ops[pc + 9], JitOp::Const(z) if z == Value::from_fixnum(0))
            && matches!(program.ops[pc + 10], JitOp::GetLocal(s2) if s2 == step_slot)
            && matches!(program.ops[pc + 11], JitOp::Sub2)
            && let JitOp::GetLocal(acc_slot) = program.ops[pc + 12]
            && acc_slot < 64
            && acc_slot != step_slot
            && (cur_f64 & (1_u64 << acc_slot)) != 0
            && let JitOp::Const(c_base_val) = program.ops[pc + 13]
            && matches!(c_base_val.as_heap_number(), Some((0, _)))
            && matches!(program.ops[pc + 14], JitOp::GetLocal(ds) if ds == d)
            && matches!(program.ops[pc + 15], JitOp::Add2)
            && matches!(program.ops[pc + 16], JitOp::Add2)
            && matches!(program.ops[pc + 17], JitOp::SetLocal(a2) if a2 == acc_slot)
            && matches!(program.ops[pc + 18], JitOp::ClearMV)
            && matches!(program.ops[pc + 19], JitOp::TrimLocals(_))
            && matches!(program.ops[pc + 20], JitOp::Pop)
            && matches!(
                program.ops[pc + 21],
                JitOp::AddConstAssignLocal { dst: i3, imm }
                    if i3 == idx_slot && imm == Value::from_fixnum(1)
            )
            && matches!(program.ops[pc + 22], JitOp::Jump(t) if t as usize == pc)
            && let end_f64 = active_f64.get(end_pc as usize).copied().unwrap_or(0)
            && let end_d = depth_mask(layout.depths.get(end_pc as usize).copied().flatten())
            && (end_f64 & (1_u64 << acc_slot)) != 0
            && (cur_f64 & !end_f64 & end_d) == 0
        {
            let d_acc = f64_slot_to_dreg[usize::from(acc_slot)].unwrap();
            let d_step = f64_slot_to_dreg[usize::from(step_slot)].unwrap();
            asm.emit_f64_alt_step_fast_loop(
                idx_slot, lim_slot, d_acc, d_step, c_base_val, float_pool, end_pc,
            );
        }

        // 3e. 4x-unrolled modular fixnum accumulation loop:
        // `dotimes (i lim) (setq acc (logand (+ acc i c) mask))` where `mask = (1<<k)-1`.
        if cur_f64 == 0
            && let JitOp::JumpIfNotCmpLocal {
                cmp: JitCmp::Ge,
                lhs: idx_slot,
                rhs: lim_slot,
                target: t_body,
            } = op
            && t_body as usize == pc + 2
            && pc + 9 < program.ops.len()
            && branch_target_counts[pc + 1] == 0
            && branch_target_counts[pc + 2] == 1
            && (3..=9).all(|k| branch_target_counts[pc + k] == 0)
            && let JitOp::Jump(end_pc) = program.ops[pc + 1]
            && let JitOp::AddLocalLocal { lhs: a1, rhs: a2 } = program.ops[pc + 2]
            && let Some(acc_slot) = (if a1 == idx_slot && a2 != idx_slot {
                Some(a2)
            } else if a2 == idx_slot && a1 != idx_slot {
                Some(a1)
            } else {
                None
            })
            && acc_slot != lim_slot
            && idx_slot != lim_slot
            && let JitOp::Const(c_val) = program.ops[pc + 3]
            && let Some(c_int) = c_val.as_fixnum()
            && matches!(program.ops[pc + 4], JitOp::Add2)
            && let JitOp::Const(mask_val) = program.ops[pc + 5]
            && let Some(mask_int) = mask_val.as_fixnum()
            && mask_int > 0
            && (mask_int & (mask_int + 1)) == 0
            && matches!(program.ops[pc + 6], JitOp::Logand2)
            && matches!(program.ops[pc + 7], JitOp::PopSetLocal(dst) if dst == acc_slot)
            && matches!(
                program.ops[pc + 8],
                JitOp::AddConstAssignLocal { dst: i3, imm }
                    if i3 == idx_slot && imm == Value::from_fixnum(1)
            )
            && matches!(program.ops[pc + 9], JitOp::Jump(t) if t as usize == pc)
        {
            asm.emit_fixnum_mod_add_fast_loop(
                acc_slot, idx_slot, lim_slot, c_int, mask_int, end_pc,
            );
        }

        // 3c. Cons-list fixnum sum loop (`loop while cur do (setq acc [(logand] (+ acc (car cur)) [mask)]) (setq cur (cdr cur))`)
        if cur_f64 == 0
            && let JitOp::GetLocal(cur_slot) = op
            && pc + 10 < program.ops.len()
            && let JitOp::JumpIfNil(end_pc) = program.ops[pc + 1]
            && let JitOp::GetLocal(acc_slot) = program.ops[pc + 2]
            && acc_slot != cur_slot
            && matches!(program.ops[pc + 3], JitOp::GetLocal(c2) if c2 == cur_slot)
            && matches!(program.ops[pc + 4], JitOp::Car)
            && matches!(program.ops[pc + 5], JitOp::Add2)
        {
            // Unmasked 11-op form: PopSetLocal(acc); GetLocal(cur); Cdr; PopSetLocal(cur); Jump(pc)
            if (1..=10).all(|k| branch_target_counts[pc + k] == 0)
                && matches!(program.ops[pc + 6], JitOp::PopSetLocal(a2) if a2 == acc_slot)
                && matches!(program.ops[pc + 7], JitOp::GetLocal(c3) if c3 == cur_slot)
                && matches!(program.ops[pc + 8], JitOp::Cdr)
                && matches!(program.ops[pc + 9], JitOp::PopSetLocal(c4) if c4 == cur_slot)
                && matches!(program.ops[pc + 10], JitOp::Jump(t) if t as usize == pc)
            {
                asm.emit_cons_sum_fast_loop(acc_slot, cur_slot, None, end_pc);
            } else if pc + 12 < program.ops.len()
                && (1..=12).all(|k| branch_target_counts[pc + k] == 0)
                && let JitOp::Const(mask_val) = program.ops[pc + 6]
                && mask_val.as_fixnum().is_some()
                && matches!(program.ops[pc + 7], JitOp::Logand2)
                && matches!(program.ops[pc + 8], JitOp::PopSetLocal(a2) if a2 == acc_slot)
                && matches!(program.ops[pc + 9], JitOp::GetLocal(c3) if c3 == cur_slot)
                && matches!(program.ops[pc + 10], JitOp::Cdr)
                && matches!(program.ops[pc + 11], JitOp::PopSetLocal(c4) if c4 == cur_slot)
                && matches!(program.ops[pc + 12], JitOp::Jump(t) if t as usize == pc)
            {
                asm.emit_cons_sum_fast_loop(acc_slot, cur_slot, Some(mask_val), end_pc);
            }
        }

        if cur_f64 != 0 || next_f64 != 0 {
            let mut handled_f64 = false;
            match op {
                JitOp::Const(v)
                    if matches!(v.as_heap_number(), Some((0, _)))
                        && d < 64
                        && (next_f64 & (1_u64 << d)) != 0 =>
                {
                    let dd = f64_slot_to_dreg[usize::from(d)].unwrap();
                    asm.emit_load_f64_const_to_dreg(v, dd, float_pool);
                    asm.clear_mv_if_needed();
                    let drop_box = (cur_f64 & !next_f64 & next_d_mask) & !(1_u64 << d);
                    if drop_box != 0 {
                        asm.emit_box_f64_mask(drop_box, &f64_slot_to_dreg);
                    }
                    handled_f64 = true;
                }
                JitOp::GetLocal(slot) if slot < 64 && (cur_f64 & (1_u64 << slot)) != 0 => {
                    let ds = f64_slot_to_dreg[usize::from(slot)].unwrap();
                    if d < 64 && (next_f64 & (1_u64 << d)) != 0 {
                        let dd = f64_slot_to_dreg[usize::from(d)].unwrap();
                        if dd != ds {
                            asm.emit(enc::fmov_d(dd, ds));
                        }
                    } else {
                        asm.emit_box_f64_to_slot(ds, d);
                    }
                    asm.clear_mv_if_needed();
                    let drop_box = (cur_f64 & !next_f64 & next_d_mask)
                        & !(if d < 64 { 1_u64 << d } else { 0 });
                    if drop_box != 0 {
                        asm.emit_box_f64_mask(drop_box, &f64_slot_to_dreg);
                    }
                    handled_f64 = true;
                }
                JitOp::Dup if d >= 1 && (d - 1) < 64 && (cur_f64 & (1_u64 << (d - 1))) != 0 => {
                    let ds = f64_slot_to_dreg[usize::from(d - 1)].unwrap();
                    if d < 64 && (next_f64 & (1_u64 << d)) != 0 {
                        let dd = f64_slot_to_dreg[usize::from(d)].unwrap();
                        if dd != ds {
                            asm.emit(enc::fmov_d(dd, ds));
                        }
                    } else {
                        asm.emit_box_f64_to_slot(ds, d);
                    }
                    asm.clear_mv_if_needed();
                    let drop_box = (cur_f64 & !next_f64 & next_d_mask)
                        & !(if d < 64 { 1_u64 << d } else { 0 });
                    if drop_box != 0 {
                        asm.emit_box_f64_mask(drop_box, &f64_slot_to_dreg);
                    }
                    handled_f64 = true;
                }
                JitOp::SetLocal(slot) | JitOp::PopSetLocal(slot)
                    if d >= 1 && (d - 1) < 64 && (cur_f64 & (1_u64 << (d - 1))) != 0 =>
                {
                    let ds = f64_slot_to_dreg[usize::from(d - 1)].unwrap();
                    if slot < 64 && (next_f64 & (1_u64 << slot)) != 0 {
                        let dd = f64_slot_to_dreg[usize::from(slot)].unwrap();
                        if dd != ds {
                            asm.emit(enc::fmov_d(dd, ds));
                        }
                    } else {
                        asm.emit_box_f64_to_slot(ds, slot);
                    }
                    if matches!(op, JitOp::SetLocal(_)) {
                        asm.clear_mv_if_needed();
                    }
                    let drop_box = (cur_f64 & !next_f64 & next_d_mask)
                        & !(if slot < 64 { 1_u64 << slot } else { 0 });
                    if drop_box != 0 {
                        asm.emit_box_f64_mask(drop_box, &f64_slot_to_dreg);
                    }
                    handled_f64 = true;
                }
                JitOp::TrimLocals(keep)
                    if d >= 1 && (d - 1) < 64 && (cur_f64 & (1_u64 << (d - 1))) != 0 =>
                {
                    let ds = f64_slot_to_dreg[usize::from(d - 1)].unwrap();
                    if keep < 64 && (next_f64 & (1_u64 << keep)) != 0 {
                        let dd = f64_slot_to_dreg[usize::from(keep)].unwrap();
                        if dd != ds {
                            asm.emit(enc::fmov_d(dd, ds));
                        }
                    } else {
                        asm.emit_box_f64_to_slot(ds, keep);
                    }
                    let drop_box = (cur_f64 & !next_f64 & next_d_mask)
                        & !(if keep < 64 { 1_u64 << keep } else { 0 });
                    if drop_box != 0 {
                        asm.emit_box_f64_mask(drop_box, &f64_slot_to_dreg);
                    }
                    handled_f64 = true;
                }
                JitOp::Add2 | JitOp::Sub2 | JitOp::Mul2
                    if d >= 2 && (d - 2) < 64 && (next_f64 & (1_u64 << (d - 2))) != 0 =>
                {
                    let da = asm.emit_load_operand_as_unboxed_f64(
                        d - 2,
                        cur_f64,
                        &f64_slot_to_dreg,
                        0,
                    );
                    let db = asm.emit_load_operand_as_unboxed_f64(
                        d - 1,
                        cur_f64,
                        &f64_slot_to_dreg,
                        1,
                    );
                    let dd = f64_slot_to_dreg[usize::from(d - 2)].unwrap();
                    asm.emit(match op {
                        JitOp::Add2 => enc::fadd_d(dd, da, db),
                        JitOp::Sub2 => enc::fsub_d(dd, da, db),
                        JitOp::Mul2 => enc::fmul_d(dd, da, db),
                        _ => unreachable!(),
                    });
                    asm.clear_mv_if_needed();
                    let drop_box = (cur_f64 & !next_f64 & next_d_mask) & !(1_u64 << (d - 2));
                    if drop_box != 0 {
                        asm.emit_box_f64_mask(drop_box, &f64_slot_to_dreg);
                    }
                    handled_f64 = true;
                }
                JitOp::AddLocalLocal { lhs, rhs } | JitOp::SubLocalLocal { lhs, rhs }
                    if d < 64 && (next_f64 & (1_u64 << d)) != 0 =>
                {
                    let da = asm.emit_load_operand_as_unboxed_f64(
                        lhs,
                        cur_f64,
                        &f64_slot_to_dreg,
                        0,
                    );
                    let db = asm.emit_load_operand_as_unboxed_f64(
                        rhs,
                        cur_f64,
                        &f64_slot_to_dreg,
                        1,
                    );
                    let dd = f64_slot_to_dreg[usize::from(d)].unwrap();
                    asm.emit(match op {
                        JitOp::AddLocalLocal { .. } => enc::fadd_d(dd, da, db),
                        JitOp::SubLocalLocal { .. } => enc::fsub_d(dd, da, db),
                        _ => unreachable!(),
                    });
                    asm.clear_mv_if_needed();
                    let drop_box = (cur_f64 & !next_f64 & next_d_mask) & !(1_u64 << d);
                    if drop_box != 0 {
                        asm.emit_box_f64_mask(drop_box, &f64_slot_to_dreg);
                    }
                    handled_f64 = true;
                }
                JitOp::AddAssignLocal { dst, rhs }
                    if dst < 64 && (next_f64 & (1_u64 << dst)) != 0 =>
                {
                    let da = asm.emit_load_operand_as_unboxed_f64(
                        dst,
                        cur_f64,
                        &f64_slot_to_dreg,
                        0,
                    );
                    let db = asm.emit_load_operand_as_unboxed_f64(
                        rhs,
                        cur_f64,
                        &f64_slot_to_dreg,
                        1,
                    );
                    let dd = f64_slot_to_dreg[usize::from(dst)].unwrap();
                    asm.emit(enc::fadd_d(dd, da, db));
                    let drop_box = (cur_f64 & !next_f64 & next_d_mask) & !(1_u64 << dst);
                    if drop_box != 0 {
                        asm.emit_box_f64_mask(drop_box, &f64_slot_to_dreg);
                    }
                    handled_f64 = true;
                }
                JitOp::AddLocalConst { slot, imm } | JitOp::SubLocalConst { slot, imm }
                    if d < 64 && (next_f64 & (1_u64 << d)) != 0 =>
                {
                    let da = asm.emit_load_operand_as_unboxed_f64(
                        slot,
                        cur_f64,
                        &f64_slot_to_dreg,
                        0,
                    );
                    if matches!(imm.as_heap_number(), Some((0, _))) {
                        asm.emit_load_f64_const_to_dreg(imm, 1, float_pool);
                    } else {
                        asm.emit_mov_imm64(14, imm.as_fixnum().unwrap_or(0) as u64);
                        asm.emit(enc::scvtf_d_from_x(1, 14));
                    }
                    let dd = f64_slot_to_dreg[usize::from(d)].unwrap();
                    asm.emit(match op {
                        JitOp::AddLocalConst { .. } => enc::fadd_d(dd, da, 1),
                        JitOp::SubLocalConst { .. } => enc::fsub_d(dd, da, 1),
                        _ => unreachable!(),
                    });
                    asm.clear_mv_if_needed();
                    let drop_box = (cur_f64 & !next_f64 & next_d_mask) & !(1_u64 << d);
                    if drop_box != 0 {
                        asm.emit_box_f64_mask(drop_box, &f64_slot_to_dreg);
                    }
                    handled_f64 = true;
                }
                JitOp::AddConstAssignLocal { dst, imm } | JitOp::SubConstAssignLocal { dst, imm }
                    if dst < 64 && (next_f64 & (1_u64 << dst)) != 0 =>
                {
                    let da = asm.emit_load_operand_as_unboxed_f64(
                        dst,
                        cur_f64,
                        &f64_slot_to_dreg,
                        0,
                    );
                    if matches!(imm.as_heap_number(), Some((0, _))) {
                        asm.emit_load_f64_const_to_dreg(imm, 1, float_pool);
                    } else {
                        asm.emit_mov_imm64(14, imm.as_fixnum().unwrap_or(0) as u64);
                        asm.emit(enc::scvtf_d_from_x(1, 14));
                    }
                    let dd = f64_slot_to_dreg[usize::from(dst)].unwrap();
                    asm.emit(match op {
                        JitOp::AddConstAssignLocal { .. } => enc::fadd_d(dd, da, 1),
                        JitOp::SubConstAssignLocal { .. } => enc::fsub_d(dd, da, 1),
                        _ => unreachable!(),
                    });
                    let drop_box = (cur_f64 & !next_f64 & next_d_mask) & !(1_u64 << dst);
                    if drop_box != 0 {
                        asm.emit_box_f64_mask(drop_box, &f64_slot_to_dreg);
                    }
                    handled_f64 = true;
                }
                JitOp::Jump(target) => {
                    let td_mask = depth_mask(layout.depths[target as usize]);
                    let to_box = cur_f64 & !active_f64[target as usize] & td_mask;
                    if to_box != 0 {
                        asm.emit_box_f64_mask(to_box, &f64_slot_to_dreg);
                    }
                    if target as usize != pc + 1 {
                        asm.emit_branch(BranchKind::UncondB, BranchTarget::Op(target));
                    }
                    handled_f64 = true;
                }
                _ => {
                    asm.emit_box_f64_inputs_for_op(op, d, cur_f64, &f64_slot_to_dreg);
                    if !matches!(
                        op,
                        JitOp::Return | JitOp::TailCallSelf(_) | JitOp::Jump(_)
                    ) {
                        let drop_box = cur_f64 & !next_f64 & next_d_mask;
                        if drop_box != 0 {
                            asm.emit_box_f64_mask(drop_box, &f64_slot_to_dreg);
                        }
                    }
                }
            }
            if handled_f64 {
                continue;
            }
        }

        match op {
            JitOp::Const(v) => {
                let rd = asm.dst_reg(d, 9);
                asm.emit_mov_imm64(rd, v.0);
                asm.finish_slot_write(d, rd);
                asm.clear_mv_if_needed();
            }
            JitOp::Nil => {
                let rd = asm.dst_reg(d, 9);
                asm.emit(enc::movz(rd, 2, 0));
                asm.finish_slot_write(d, rd);
                asm.clear_mv_if_needed();
            }
            JitOp::True => {
                let rd = asm.dst_reg(d, 9);
                asm.emit(enc::movz(rd, 2, 0));
                asm.emit(enc::movk(rd, 1, 2));
                asm.finish_slot_write(d, rd);
                asm.clear_mv_if_needed();
            }
            JitOp::Dup => {
                let r = asm.load_slot(d - 1, 9);
                asm.store_slot(d, r);
                asm.clear_mv_if_needed();
            }
            JitOp::Pop | JitOp::Truncate(_) => {}
            JitOp::GetLocal(slot) => {
                let r = asm.load_slot(slot, 9);
                asm.store_slot(d, r);
                asm.clear_mv_if_needed();
            }
            JitOp::SetLocal(slot) => {
                let r = asm.load_slot(d - 1, 9);
                asm.store_slot(slot, r);
                asm.clear_mv_if_needed();
            }
            JitOp::PopSetLocal(slot) => {
                let r = asm.load_slot(d - 1, 9);
                asm.store_slot(slot, r);
            }
            JitOp::Jump(target) => {
                if target as usize != pc + 1 {
                    asm.emit_branch(BranchKind::UncondB, BranchTarget::Op(target));
                }
            }
            JitOp::JumpIfNil(target) => {
                let r = asm.load_slot(d - 1, 9);
                asm.emit(enc::cmp_imm12(r, 2));
                asm.emit_branch(BranchKind::Cond(Cond::Eq), BranchTarget::Op(target));
            }
            JitOp::JumpIfTruthy(target) => {
                let r = asm.load_slot(d - 1, 9);
                asm.emit(enc::cmp_imm12(r, 2));
                asm.emit_branch(BranchKind::Cond(Cond::Ne), BranchTarget::Op(target));
            }
            JitOp::JumpIfBound { slot, target } => {
                let r = asm.load_slot(slot, 9);
                asm.emit(enc::cmp_imm12(r, Value::UNBOUND.0 as u16));
                asm.emit_branch(BranchKind::Cond(Cond::Ne), BranchTarget::Op(target));
            }
            JitOp::Add2 => {
                asm.emit_arith_regs(FloatArithOp::Add, d - 2, d - 2, d - 1, fixnum_mask, next_pc);
                asm.clear_mv_if_needed();
            }
            JitOp::Sub2 => {
                asm.emit_arith_regs(FloatArithOp::Sub, d - 2, d - 2, d - 1, fixnum_mask, next_pc);
                asm.clear_mv_if_needed();
            }
            JitOp::Mul2 => {
                let ra = asm.load_slot(d - 2, 9);
                let rb = asm.load_slot(d - 1, 10);
                let fallback_target = asm.push_fallback(
                    host_op::FALLBACK_MUL2,
                    FallbackArg::Slot(d - 2),
                    Some(FallbackArg::Slot(d - 1)),
                    d - 2,
                    next_pc,
                );
                let cold_id = asm.push_cold(ColdStub::FloatBin {
                    kind: FloatBinKind::Arith(FloatArithOp::Mul),
                    dst_slot: d - 2,
                    lhs_slot: d - 2,
                    rhs: FloatRhs::Slot(d - 1),
                    fallback_target,
                    return_pc: next_pc,
                });
                asm.guard_fixnum2_or_target(
                    ra,
                    d - 2,
                    rb,
                    d - 1,
                    fixnum_mask,
                    BranchTarget::Cold(cold_id),
                );
                asm.emit(enc::asr_imm(11, ra, 3));
                asm.emit(enc::mul(12, 11, rb));
                asm.emit(enc::smulh(13, 11, rb));
                asm.emit(enc::asr_imm(14, 12, 63));
                asm.emit(enc::cmp_reg(13, 14));
                asm.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
                asm.store_slot(d - 2, 12);
                asm.clear_mv_if_needed();
            }
            JitOp::Div2 => {
                let ra = asm.load_slot(d - 2, 9);
                let rb = asm.load_slot(d - 1, 10);
                let fallback_target = asm.push_fallback(
                    host_op::FALLBACK_DIV2,
                    FallbackArg::Slot(d - 2),
                    Some(FallbackArg::Slot(d - 1)),
                    d - 2,
                    next_pc,
                );
                let cold_id = asm.push_cold(ColdStub::FloatBin {
                    kind: FloatBinKind::Arith(FloatArithOp::Div),
                    dst_slot: d - 2,
                    lhs_slot: d - 2,
                    rhs: FloatRhs::Slot(d - 1),
                    fallback_target,
                    return_pc: next_pc,
                });
                asm.guard_fixnum2_or_target(
                    ra,
                    d - 2,
                    rb,
                    d - 1,
                    fixnum_mask,
                    BranchTarget::Cold(cold_id),
                );
                let rd = asm.dst_reg(d - 2, 11);
                asm.emit(enc::asr_imm(12, ra, 3));
                asm.emit(enc::asr_imm(13, rb, 3));
                asm.emit(enc::cmp_imm12(13, 0));
                asm.emit_branch(BranchKind::Cond(Cond::Eq), fallback_target);
                asm.emit(enc::sdiv(14, 12, 13));
                asm.emit(enc::msub(15, 14, 13, 12));
                asm.emit(enc::cmp_imm12(15, 0));
                asm.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
                asm.emit(enc::lsl_imm(15, 14, 3));
                asm.emit(enc::asr_imm(12, 15, 3));
                asm.emit(enc::cmp_reg(12, 14));
                asm.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
                asm.emit(enc::mov_reg(rd, 15));
                asm.finish_slot_write(d - 2, rd);
                asm.clear_mv_if_needed();
            }
            JitOp::Ash => {
                let ra = asm.load_slot(d - 2, 9);
                let rb = asm.load_slot(d - 1, 10);
                let fallback_target = asm.push_fallback(
                    host_op::FALLBACK_ASH,
                    FallbackArg::Slot(d - 2),
                    Some(FallbackArg::Slot(d - 1)),
                    d - 2,
                    next_pc,
                );
                asm.guard_fixnum2_or_target(ra, d - 2, rb, d - 1, fixnum_mask, fallback_target);
                asm.emit(enc::asr_imm(12, rb, 3)); // shift count
                asm.emit(enc::cmp_imm12(12, 0));
                let br_ge = asm.here();
                asm.emit(0);

                // Right shift: x12 < 0
                asm.emit(enc::neg_reg(12, 12));
                asm.emit(enc::cmp_imm12(12, 64));
                let br_shr_huge = asm.here();
                asm.emit(0);
                asm.emit(enc::asrv(13, ra, 12));
                let br_shr_mask = asm.here();
                asm.emit(0);
                let lbl_shr_huge = asm.here();
                asm.code[br_shr_huge] =
                    enc::b_cond_off(Cond::Hs, (lbl_shr_huge - br_shr_huge) as i32);
                asm.emit(enc::asr_imm(13, ra, 63));
                let lbl_shr_mask = asm.here();
                asm.code[br_shr_mask] = enc::b_off((lbl_shr_mask - br_shr_mask) as i32);
                let rd_shr = asm.dst_reg(d - 2, 11);
                asm.emit(enc::and_imm_not7(rd_shr, 13));
                asm.finish_slot_write(d - 2, rd_shr);
                let br_done_shr = asm.here();
                asm.emit(0);

                // Left shift: x12 >= 0
                let lbl_shl = asm.here();
                asm.code[br_ge] = enc::b_cond_off(Cond::Ge, (lbl_shl - br_ge) as i32);
                asm.emit(enc::cmp_imm12(12, 61));
                let br_shl_small = asm.here();
                asm.emit(0);
                asm.emit(enc::cmp_imm12(ra, 0));
                asm.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
                let rd_zero = asm.dst_reg(d - 2, 11);
                asm.emit(enc::movz(rd_zero, 0, 0));
                asm.finish_slot_write(d - 2, rd_zero);
                let br_done_zero = asm.here();
                asm.emit(0);

                let lbl_shl_small = asm.here();
                asm.code[br_shl_small] =
                    enc::b_cond_off(Cond::Lt, (lbl_shl_small - br_shl_small) as i32);
                asm.emit(enc::lslv(13, ra, 12));
                asm.emit(enc::asrv(14, 13, 12));
                asm.emit(enc::cmp_reg(14, ra));
                asm.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
                asm.store_slot(d - 2, 13);

                let done = asm.here();
                asm.code[br_done_shr] = enc::b_off((done - br_done_shr) as i32);
                asm.code[br_done_zero] = enc::b_off((done - br_done_zero) as i32);
                asm.clear_mv_if_needed();
            }
            JitOp::Logand2 | JitOp::Logior2 | JitOp::Logxor2 => {
                let ra = asm.load_slot(d - 2, 9);
                let rb = asm.load_slot(d - 1, 10);
                let fb_kind = match op {
                    JitOp::Logand2 => host_op::FALLBACK_LOGAND2,
                    JitOp::Logior2 => host_op::FALLBACK_LOGIOR2,
                    JitOp::Logxor2 => host_op::FALLBACK_LOGXOR2,
                    _ => unreachable!(),
                };
                let fallback_target = asm.push_fallback(
                    fb_kind,
                    FallbackArg::Slot(d - 2),
                    Some(FallbackArg::Slot(d - 1)),
                    d - 2,
                    next_pc,
                );
                asm.guard_fixnum2_or_target(ra, d - 2, rb, d - 1, fixnum_mask, fallback_target);
                let rd = asm.dst_reg(d - 2, 11);
                asm.emit(match op {
                    JitOp::Logand2 => enc::and_reg(rd, ra, rb),
                    JitOp::Logior2 => enc::orr_reg(rd, ra, rb),
                    JitOp::Logxor2 => enc::eor_reg(rd, ra, rb),
                    _ => unreachable!(),
                });
                asm.finish_slot_write(d - 2, rd);
                asm.clear_mv_if_needed();
            }
            JitOp::Mod2 => {
                let ra = asm.load_slot(d - 2, 9);
                let fallback_target = asm.push_fallback(
                    host_op::FALLBACK_MOD2,
                    FallbackArg::Slot(d - 2),
                    Some(FallbackArg::Slot(d - 1)),
                    d - 2,
                    next_pc,
                );
                let pow2_divisor = if pc > 0 && !branch_targets[pc] {
                    if let JitOp::Const(v) = program.ops[pc - 1]
                        && v.0.trailing_zeros() >= 3
                    {
                        let k = (v.0 as i64) >> 3;
                        if k > 0 && (k as u64).is_power_of_two() {
                            Some(k as u64)
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                } else {
                    None
                };
                if let Some(k) = pow2_divisor {
                    if !Arm64Assembler::is_known(fixnum_mask, d - 2) {
                        asm.guard_fixnum1(ra, fallback_target);
                    }
                    let rd = asm.dst_reg(d - 2, 11);
                    if k == 1 {
                        asm.emit(enc::movz(rd, 0, 0));
                    } else {
                        let mask = (k - 1) << 3;
                        asm.emit_mov_imm64(11, mask);
                        asm.emit(enc::and_reg(rd, ra, 11));
                    }
                    asm.finish_slot_write(d - 2, rd);
                    asm.clear_mv_if_needed();
                } else {
                    let rb = asm.load_slot(d - 1, 10);
                    asm.guard_fixnum2_or_target(ra, d - 2, rb, d - 1, fixnum_mask, fallback_target);
                    asm.emit(enc::asr_imm(11, ra, 3));
                    asm.emit(enc::asr_imm(12, rb, 3));
                    asm.emit(enc::cmp_imm12(12, 0));
                    asm.emit_branch(BranchKind::Cond(Cond::Eq), fallback_target);
                    asm.emit(enc::sdiv(13, 11, 12));
                    asm.emit(enc::msub(14, 13, 12, 11));
                    asm.emit(enc::cmp_imm12(14, 0));
                    let br_zero = asm.here();
                    asm.emit(0);
                    asm.emit(enc::eor_reg(15, 14, 12));
                    asm.emit(enc::cmp_imm12(15, 0));
                    let br_same = asm.here();
                    asm.emit(0);
                    asm.emit(enc::adds_reg(14, 14, 12));
                    let lbl_done = asm.here();
                    asm.code[br_zero] = enc::b_cond_off(Cond::Eq, (lbl_done - br_zero) as i32);
                    asm.code[br_same] = enc::b_cond_off(Cond::Ge, (lbl_done - br_same) as i32);
                    let rd = asm.dst_reg(d - 2, 11);
                    asm.emit(enc::lsl_imm(rd, 14, 3));
                    asm.finish_slot_write(d - 2, rd);
                    asm.clear_mv_if_needed();
                }
            }
            JitOp::Rem2 => {
                let ra = asm.load_slot(d - 2, 9);
                let rb = asm.load_slot(d - 1, 10);
                let fallback_target = asm.push_fallback(
                    host_op::FALLBACK_REM2,
                    FallbackArg::Slot(d - 2),
                    Some(FallbackArg::Slot(d - 1)),
                    d - 2,
                    next_pc,
                );
                asm.guard_fixnum2_or_target(ra, d - 2, rb, d - 1, fixnum_mask, fallback_target);
                asm.emit(enc::asr_imm(11, ra, 3));
                asm.emit(enc::asr_imm(12, rb, 3));
                asm.emit(enc::cmp_imm12(12, 0));
                asm.emit_branch(BranchKind::Cond(Cond::Eq), fallback_target);
                asm.emit(enc::sdiv(13, 11, 12));
                asm.emit(enc::msub(14, 13, 12, 11));
                let rd = asm.dst_reg(d - 2, 11);
                asm.emit(enc::lsl_imm(rd, 14, 3));
                asm.finish_slot_write(d - 2, rd);
                asm.clear_mv_if_needed();
            }
            JitOp::Truncate2 => {
                let ra = asm.load_slot(d - 2, 9);
                let rb = asm.load_slot(d - 1, 10);
                let fallback_target = asm.push_fallback(
                    host_op::FALLBACK_TRUNCATE2,
                    FallbackArg::Slot(d - 2),
                    Some(FallbackArg::Slot(d - 1)),
                    d - 2,
                    next_pc,
                );
                asm.guard_fixnum2_or_target(ra, d - 2, rb, d - 1, fixnum_mask, fallback_target);
                asm.emit(enc::asr_imm(11, ra, 3));
                asm.emit(enc::asr_imm(12, rb, 3));
                asm.emit(enc::cmp_imm12(12, 0));
                asm.emit_branch(BranchKind::Cond(Cond::Eq), fallback_target);
                asm.emit(enc::sdiv(13, 11, 12)); // q
                asm.emit(enc::msub(14, 13, 12, 11)); // r
                let rd = asm.dst_reg(d - 2, 11);
                asm.emit(enc::lsl_imm(rd, 13, 3));
                asm.finish_slot_write(d - 2, rd);
                asm.emit(enc::lsl_imm(14, 14, 3));
                asm.emit(enc::str_uimm(14, 28, 224)); // ctx.mv_val1 = rem
                asm.emit(enc::movz(11, 2, 0));
                asm.emit(enc::str_w_uimm(11, 28, 76)); // ctx.mv_active = 2
            }
            JitOp::Floor2 => {
                let ra = asm.load_slot(d - 2, 9);
                let fallback_target = asm.push_fallback(
                    host_op::FALLBACK_FLOOR2,
                    FallbackArg::Slot(d - 2),
                    Some(FallbackArg::Slot(d - 1)),
                    d - 2,
                    next_pc,
                );
                let pow2_divisor = if pc > 0 && !branch_targets[pc] {
                    if let JitOp::Const(v) = program.ops[pc - 1]
                        && v.0.trailing_zeros() >= 3
                    {
                        let k = (v.0 as i64) >> 3;
                        if k > 0 && (k as u64).is_power_of_two() {
                            Some(k as u64)
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                } else {
                    None
                };
                if let Some(k) = pow2_divisor {
                    if !Arm64Assembler::is_known(fixnum_mask, d - 2) {
                        asm.guard_fixnum1(ra, fallback_target);
                    }
                    let shift = k.trailing_zeros() as u8;
                    if shift == 0 {
                        let rd = asm.dst_reg(d - 2, 11);
                        if rd != ra {
                            asm.emit(enc::mov_reg(rd, ra));
                        }
                        asm.finish_slot_write(d - 2, rd);
                        asm.emit(enc::movz(14, 0, 0));
                    } else {
                        let mask = (k - 1) << 3;
                        asm.emit_mov_imm64(12, mask);
                        asm.emit(enc::and_reg(14, ra, 12)); // r_tagged (compute before rd may alias ra)
                        asm.emit(enc::asr_imm(11, ra, shift));
                        let rd = asm.dst_reg(d - 2, 11);
                        asm.emit(enc::and_imm_not7(rd, 11)); // q_tagged
                        asm.finish_slot_write(d - 2, rd);
                    }
                    asm.emit(enc::str_uimm(14, 28, 224)); // ctx.mv_val1 = rem
                    asm.emit(enc::movz(11, 2, 0));
                    asm.emit(enc::str_w_uimm(11, 28, 76)); // ctx.mv_active = 2
                } else {
                    let rb = asm.load_slot(d - 1, 10);
                    asm.guard_fixnum2_or_target(ra, d - 2, rb, d - 1, fixnum_mask, fallback_target);
                    asm.emit(enc::asr_imm(11, ra, 3));
                    asm.emit(enc::asr_imm(12, rb, 3));
                    asm.emit(enc::cmp_imm12(12, 0));
                    asm.emit_branch(BranchKind::Cond(Cond::Eq), fallback_target);
                    asm.emit(enc::sdiv(13, 11, 12)); // q
                    asm.emit(enc::msub(14, 13, 12, 11)); // r
                    asm.emit(enc::cmp_imm12(14, 0));
                    let br_zero = asm.here();
                    asm.emit(0);
                    asm.emit(enc::eor_reg(15, 14, 12));
                    asm.emit(enc::cmp_imm12(15, 0));
                    let br_same = asm.here();
                    asm.emit(0);
                    asm.emit(enc::subs_imm12(13, 13, 1)); // q -= 1
                    asm.emit(enc::adds_reg(14, 14, 12)); // r += b
                    let lbl_done = asm.here();
                    asm.code[br_zero] = enc::b_cond_off(Cond::Eq, (lbl_done - br_zero) as i32);
                    asm.code[br_same] = enc::b_cond_off(Cond::Ge, (lbl_done - br_same) as i32);
                    let rd = asm.dst_reg(d - 2, 11);
                    asm.emit(enc::lsl_imm(rd, 13, 3));
                    asm.finish_slot_write(d - 2, rd);
                    asm.emit(enc::lsl_imm(14, 14, 3));
                    asm.emit(enc::str_uimm(14, 28, 224)); // ctx.mv_val1 = rem
                    asm.emit(enc::movz(11, 2, 0));
                    asm.emit(enc::str_w_uimm(11, 28, 76)); // ctx.mv_active = 2
                }
            }
            JitOp::Logbitp => {
                let ra = asm.load_slot(d - 2, 9);
                let rb = asm.load_slot(d - 1, 10);
                let fused = peek_fused_bool_branch(program, &branch_targets, pc, Cond::Ne);
                let fb_target = if let Some((is_truthy, _, br_target, skip)) = fused {
                    let fb_id = asm.push_cold(ColdStub::HostFallback {
                        kind: host_op::FALLBACK_LOGBITP,
                        op_arg: 0,
                        arg0: Some(FallbackArg::Slot(d - 2)),
                        arg1: Some(FallbackArg::Slot(d - 1)),
                        arg_base_range: None,
                        dst_slot: None,
                        branch_after: Some(if is_truthy {
                            FallbackBranch::JumpIfTrue(br_target)
                        } else {
                            FallbackBranch::JumpIfFalse(br_target)
                        }),
                        return_pc: (pc + 1 + skip) as u32,
                    });
                    BranchTarget::Cold(fb_id)
                } else {
                    asm.push_fallback(
                        host_op::FALLBACK_LOGBITP,
                        FallbackArg::Slot(d - 2),
                        Some(FallbackArg::Slot(d - 1)),
                        d - 2,
                        next_pc,
                    )
                };
                asm.guard_fixnum2_or_target(ra, d - 2, rb, d - 1, fixnum_mask, fb_target);
                asm.emit(enc::cmp_imm12(ra, 0));
                asm.emit_branch(BranchKind::Cond(Cond::Lt), fb_target);
                asm.emit(enc::asr_imm(12, ra, 3));
                asm.emit(enc::asr_imm(13, rb, 3));
                asm.emit(enc::cmp_imm12(12, 64));
                asm.emit(enc::movz(14, 63, 0));
                asm.emit(enc::csel(12, 12, 14, Cond::Lo));
                asm.emit(enc::asrv(14, 13, 12));
                asm.emit(enc::tst_imm1(14));
                if let Some((_, br_cond, br_target, skip)) = fused {
                    asm.clear_mv_if_needed();
                    asm.emit_branch(BranchKind::Cond(br_cond), BranchTarget::Op(br_target));
                    skip_remaining = skip;
                } else {
                    asm.emit_select_bool(d - 2, Cond::Ne);
                    asm.clear_mv_if_needed();
                }
            }
            JitOp::CharCode => {
                let ra = asm.load_slot(d - 1, 9);
                let fallback_target = asm.push_fallback(
                    host_op::FALLBACK_CHAR_CODE,
                    FallbackArg::Slot(d - 1),
                    None,
                    d - 1,
                    next_pc,
                );
                asm.emit(enc::and_imm_0xff(15, ra));
                asm.emit(enc::cmp_imm12(15, 0x03));
                asm.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
                let rd = asm.dst_reg(d - 1, 11);
                asm.emit(enc::lsr_imm(rd, ra, 5));
                asm.finish_slot_write(d - 1, rd);
                asm.clear_mv_if_needed();
            }
            JitOp::CodeChar => {
                let ra = asm.load_slot(d - 1, 9);
                let fallback_target = asm.push_fallback(
                    host_op::FALLBACK_CODE_CHAR,
                    FallbackArg::Slot(d - 1),
                    None,
                    d - 1,
                    next_pc,
                );
                if !Arm64Assembler::is_known(fixnum_mask, d - 1) {
                    asm.guard_fixnum1(ra, fallback_target);
                }
                asm.emit(enc::asr_imm(11, ra, 3));
                asm.emit(enc::movz(12, 0xd800, 0));
                asm.emit(enc::cmp_reg(11, 12));
                asm.emit_branch(BranchKind::Cond(Cond::Hs), fallback_target);
                let rd = asm.dst_reg(d - 1, 11);
                asm.emit(enc::lsl_imm(11, 11, 8));
                asm.emit(enc::add_x_imm12(rd, 11, 0x03));
                asm.finish_slot_write(d - 1, rd);
                asm.clear_mv_if_needed();
            }
            JitOp::CharEq2 => {
                let ra = asm.load_slot(d - 2, 9);
                let rb = asm.load_slot(d - 1, 10);
                let rhs_is_const_char = pc > 0
                    && !branch_targets[pc]
                    && matches!(program.ops[pc - 1], JitOp::Const(v) if (v.0 & 0xff) == 0x03);
                skip_remaining = emit_bin_eq_with_fallback(
                    &mut asm,
                    program,
                    &branch_targets,
                    pc,
                    d,
                    host_op::FALLBACK_CHAR_EQ2,
                    |asm, fallback_target| {
                        asm.emit(enc::and_imm_0xff(15, ra));
                        asm.emit(enc::cmp_imm12(15, 0x03));
                        asm.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
                        if !rhs_is_const_char {
                            asm.emit(enc::and_imm_0xff(15, rb));
                            asm.emit(enc::cmp_imm12(15, 0x03));
                            asm.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
                        }
                        asm.emit(enc::cmp_reg(ra, rb));
                    },
                );
            }
            JitOp::StrEq2 => {
                let ra = asm.load_slot(d - 2, 9);
                let rb = asm.load_slot(d - 1, 10);
                skip_remaining = emit_bin_eq_with_fallback(
                    &mut asm,
                    program,
                    &branch_targets,
                    pc,
                    d,
                    host_op::FALLBACK_STR_EQ2,
                    |asm, fallback_target| {
                        asm.emit(enc::and_imm_0xff(15, ra));
                        asm.emit(enc::cmp_imm12(15, 0x23));
                        let br_chk_heap = asm.here();
                        asm.emit(0);
                        asm.emit(enc::and_imm_0xff(15, rb));
                        asm.emit(enc::cmp_imm12(15, 0x23));
                        asm.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
                        asm.emit(enc::cmp_reg(ra, rb));
                        let br_done_short = asm.here();
                        asm.emit(0);

                        let chk_heap = asm.here();
                        asm.code[br_chk_heap] =
                            enc::b_cond_off(Cond::Ne, (chk_heap - br_chk_heap) as i32);
                        // Both must be heap vector subtype=1 (0x0104).
                        asm.emit(enc::and_imm_0xfff(15, ra));
                        asm.emit(enc::cmp_imm12(15, 0x104));
                        asm.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
                        asm.emit(enc::cmp_reg(ra, rb));
                        let br_heap_eq_ptr = asm.here();
                        asm.emit(0);
                        asm.emit(enc::and_imm_0xfff(15, rb));
                        asm.emit(enc::cmp_imm12(15, 0x104));
                        asm.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);

                        // Load JitVecDesc for ra -> (x13 = ptr1, w11 = len1, w12 = kind1)
                        asm.emit(enc::ldr_uimm(16, 28, 88)); // vec_descs_ptr
                        asm.emit(enc::lsr_32(14, ra));
                        asm.emit(enc::add_lsl(14, 16, 14, 4));
                        asm.emit(enc::ldp_w_base(11, 12, 14, 8)); // len1, kind1
                        asm.emit(enc::ldr_uimm(13, 14, 0)); // ptr1
                        asm.emit(enc::and_w_imm_not4(12, 12));
                        asm.emit(enc::cmp_w_imm12(12, 2)); // ASCII or ASCII_RO
                        asm.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);

                        // Load JitVecDesc for rb -> (x15 = ptr2, w14 = len2, w12 = kind2)
                        asm.emit(enc::lsr_32(14, rb));
                        asm.emit(enc::add_lsl(14, 16, 14, 4));
                        asm.emit(enc::ldp_w_base(17, 12, 14, 8)); // len2, kind2
                        asm.emit(enc::ldr_uimm(15, 14, 0)); // ptr2
                        asm.emit(enc::and_w_imm_not4(12, 12));
                        asm.emit(enc::cmp_w_imm12(12, 2)); // ASCII or ASCII_RO
                        asm.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);

                        // Different lengths => immediately unequal (NZCV = Ne).
                        asm.emit(enc::cmp_w_reg(11, 17));
                        let br_done_neq = asm.here();
                        asm.emit(0);

                        // Same length: 8-byte word compare loop + byte tail.
                        asm.emit(enc::movz(12, 0, 0)); // i = 0
                        let lbl_wloop = asm.here();
                        asm.emit(enc::add_x_imm12(17, 12, 8));
                        asm.emit(enc::cmp_reg(17, 11));
                        let br_wloop_done = asm.here();
                        asm.emit(0);
                        asm.emit(enc::ldr_x_reg(14, 13, 12));
                        asm.emit(enc::ldr_x_reg(16, 15, 12));
                        asm.emit(enc::cmp_reg(14, 16));
                        let br_word_ne = asm.here();
                        asm.emit(0);
                        asm.emit(enc::add_x_imm12(12, 12, 8));
                        let br_wback = asm.here();
                        asm.emit(0);
                        asm.code[br_wback] = enc::b_off((lbl_wloop as i32) - (br_wback as i32));

                        let lbl_bloop = asm.here();
                        asm.code[br_wloop_done] =
                            enc::b_cond_off(Cond::Hi, (lbl_bloop - br_wloop_done) as i32);
                        asm.emit(enc::cmp_reg(12, 11));
                        let br_all_eq = asm.here();
                        asm.emit(0);
                        asm.emit(enc::ldrb_reg(14, 13, 12));
                        asm.emit(enc::ldrb_reg(16, 15, 12));
                        asm.emit(enc::cmp_w_reg(14, 16));
                        let br_byte_ne = asm.here();
                        asm.emit(0);
                        asm.emit(enc::add_x_imm12(12, 12, 1));
                        let br_bback = asm.here();
                        asm.emit(0);
                        asm.code[br_bback] = enc::b_off((lbl_bloop as i32) - (br_bback as i32));

                        let done = asm.here();
                        asm.code[br_done_short] = enc::b_off((done - br_done_short) as i32);
                        asm.code[br_heap_eq_ptr] =
                            enc::b_cond_off(Cond::Eq, (done - br_heap_eq_ptr) as i32);
                        asm.code[br_done_neq] =
                            enc::b_cond_off(Cond::Ne, (done - br_done_neq) as i32);
                        asm.code[br_word_ne] =
                            enc::b_cond_off(Cond::Ne, (done - br_word_ne) as i32);
                        asm.code[br_all_eq] =
                            enc::b_cond_off(Cond::Hs, (done - br_all_eq) as i32);
                        asm.code[br_byte_ne] =
                            enc::b_cond_off(Cond::Ne, (done - br_byte_ne) as i32);
                    },
                );
            }
            JitOp::Zerop | JitOp::Minusp | JitOp::Plusp => {
                let (cmp, cond, fb_kind) = match op {
                    JitOp::Zerop => (JitCmp::NumEq, Cond::Eq, host_op::FALLBACK_ZEROP),
                    JitOp::Minusp => (JitCmp::Lt, Cond::Lt, host_op::FALLBACK_MINUSP),
                    JitOp::Plusp => (JitCmp::Gt, Cond::Gt, host_op::FALLBACK_PLUSP),
                    _ => unreachable!(),
                };
                let ra = asm.load_slot(d - 1, 9);
                if !Arm64Assembler::is_known(fixnum_mask, d - 1) {
                    asm.emit(enc::tst_imm7(ra));
                    let fallback_target =
                        asm.push_fallback(fb_kind, FallbackArg::Slot(d - 1), None, d - 1, next_pc);
                    let cold_id = asm.push_cold(ColdStub::FloatBin {
                        kind: FloatBinKind::Cmp(cmp),
                        dst_slot: d - 1,
                        lhs_slot: d - 1,
                        rhs: FloatRhs::ConstVal(Value::from_fixnum(0)),
                        fallback_target,
                        return_pc: next_pc,
                    });
                    asm.emit_branch(BranchKind::Cond(Cond::Ne), BranchTarget::Cold(cold_id));
                }
                asm.emit(enc::cmp_imm12(ra, 0));
                asm.emit_select_bool(d - 1, cond);
                asm.clear_mv_if_needed();
            }
            JitOp::Max2 | JitOp::Min2 => {
                let is_max = matches!(op, JitOp::Max2);
                let ra = asm.load_slot(d - 2, 9);
                let rb = asm.load_slot(d - 1, 10);
                let fallback_target = asm.push_fallback(
                    if is_max {
                        host_op::FALLBACK_MAX2
                    } else {
                        host_op::FALLBACK_MIN2
                    },
                    FallbackArg::Slot(d - 2),
                    Some(FallbackArg::Slot(d - 1)),
                    d - 2,
                    next_pc,
                );
                asm.clear_mv_if_needed();
                asm.guard_fixnum2_or_target(ra, d - 2, rb, d - 1, fixnum_mask, fallback_target);
                asm.emit(enc::cmp_reg(ra, rb));
                let rd = asm.dst_reg(d - 2, 9);
                asm.emit(enc::csel(
                    rd,
                    ra,
                    rb,
                    if is_max { Cond::Gt } else { Cond::Lt },
                ));
                asm.finish_slot_write(d - 2, rd);
            }
            JitOp::Cmp2(cmp) => {
                let ra = asm.load_slot(d - 2, 9);
                let rb = asm.load_slot(d - 1, 10);
                if let Some((is_truthy, br_cond, br_target, skip)) =
                    peek_fused_bool_branch(program, &branch_targets, pc, cmp.to_cond())
                {
                    let kind = if is_truthy {
                        FloatBinKind::BranchCmpDirect {
                            cmp,
                            true_target: br_target,
                        }
                    } else {
                        FloatBinKind::BranchNotCmp {
                            cmp,
                            fail_target: br_target,
                        }
                    };
                    let cold_ret = (pc + 1 + skip) as u32;
                    let fallback_target = asm.push_float_bin_fallback(
                        kind,
                        0,
                        d - 2,
                        FloatRhs::Slot(d - 1),
                        cold_ret,
                    );
                    let cold_id = asm.push_cold(ColdStub::FloatBin {
                        kind,
                        dst_slot: 0,
                        lhs_slot: d - 2,
                        rhs: FloatRhs::Slot(d - 1),
                        fallback_target,
                        return_pc: cold_ret,
                    });
                    asm.clear_mv_if_needed();
                    asm.guard_fixnum2_or_target(
                        ra,
                        d - 2,
                        rb,
                        d - 1,
                        fixnum_mask,
                        BranchTarget::Cold(cold_id),
                    );
                    asm.emit(enc::cmp_reg(ra, rb));
                    asm.emit_branch(BranchKind::Cond(br_cond), BranchTarget::Op(br_target));
                    skip_remaining = skip;
                } else {
                    let kind = FloatBinKind::Cmp(cmp);
                    let fallback_target = asm.push_float_bin_fallback(
                        kind,
                        d - 2,
                        d - 2,
                        FloatRhs::Slot(d - 1),
                        next_pc,
                    );
                    let cold_id = asm.push_cold(ColdStub::FloatBin {
                        kind,
                        dst_slot: d - 2,
                        lhs_slot: d - 2,
                        rhs: FloatRhs::Slot(d - 1),
                        fallback_target,
                        return_pc: next_pc,
                    });
                    asm.guard_fixnum2_or_target(
                        ra,
                        d - 2,
                        rb,
                        d - 1,
                        fixnum_mask,
                        BranchTarget::Cold(cold_id),
                    );
                    asm.emit(enc::cmp_reg(ra, rb));
                    asm.emit_select_bool(d - 2, cmp.to_cond());
                    asm.clear_mv_if_needed();
                }
            }
            JitOp::Eq2 => {
                let ra = asm.load_slot(d - 2, 9);
                let rb = asm.load_slot(d - 1, 10);
                asm.emit(enc::cmp_reg(ra, rb));
                if let Some((_, br_cond, br_target, skip)) =
                    peek_fused_bool_branch(program, &branch_targets, pc, Cond::Eq)
                {
                    asm.clear_mv_if_needed();
                    asm.emit_branch(BranchKind::Cond(br_cond), BranchTarget::Op(br_target));
                    skip_remaining = skip;
                } else {
                    asm.emit_select_bool(d - 2, Cond::Eq);
                    asm.clear_mv_if_needed();
                }
            }
            JitOp::Eql2 => {
                asm.emit_eql2(d - 2, d - 1, d - 2, next_pc);
                asm.clear_mv_if_needed();
            }
            JitOp::Not => {
                let ra = asm.load_slot(d - 1, 9);
                asm.emit(enc::cmp_imm12(ra, 2));
                if let Some((_, br_cond, br_target, skip)) =
                    peek_fused_bool_branch(program, &branch_targets, pc, Cond::Eq)
                {
                    asm.clear_mv_if_needed();
                    asm.emit_branch(BranchKind::Cond(br_cond), BranchTarget::Op(br_target));
                    skip_remaining = skip;
                } else {
                    asm.emit_select_bool(d - 1, Cond::Eq);
                    asm.clear_mv_if_needed();
                }
            }
            JitOp::AddLocalLocal { lhs, rhs } => {
                asm.emit_arith_regs(FloatArithOp::Add, d, lhs, rhs, fixnum_mask, next_pc);
                asm.clear_mv_if_needed();
            }
            JitOp::SubLocalLocal { lhs, rhs } => {
                asm.emit_arith_regs(FloatArithOp::Sub, d, lhs, rhs, fixnum_mask, next_pc);
                asm.clear_mv_if_needed();
            }
            JitOp::AddLocalConst { slot, imm } => {
                asm.emit_add_imm(d, slot, imm, false, fixnum_mask, next_pc);
                asm.clear_mv_if_needed();
            }
            JitOp::SubLocalConst { slot, imm } => {
                asm.emit_add_imm(d, slot, imm, true, fixnum_mask, next_pc);
                asm.clear_mv_if_needed();
            }
            JitOp::AddAssignLocal { dst, rhs } => {
                asm.emit_arith_regs(FloatArithOp::Add, dst, dst, rhs, fixnum_mask, next_pc);
            }
            JitOp::FusedArefMulAddLocal {
                acc,
                vec_a,
                vec_b,
                idx,
            } => {
                let fb_id = asm.push_cold(ColdStub::FusedArefMulAdd {
                    acc,
                    vec_a,
                    vec_b,
                    idx,
                    return_pc: next_pc,
                });
                let fb = BranchTarget::Cold(fb_id);
                let ra = asm.load_slot(vec_a, 9);
                let rb = asm.load_slot(idx, 10);
                asm.emit_load_vec_desc(ra, fb);
                asm.emit(enc::cmp_w_imm12(12, 5)); // KIND_F64
                asm.emit_branch(BranchKind::Cond(Cond::Ne), fb);
                asm.emit(enc::tst_imm7(rb));
                asm.emit_branch(BranchKind::Cond(Cond::Ne), fb);
                asm.emit(enc::asr_imm(10, rb, 3));
                asm.emit(enc::cmp_reg(10, 11));
                asm.emit_branch(BranchKind::Cond(Cond::Hs), fb);
                asm.emit(enc::add_lsl(14, 13, 10, 3));
                asm.emit(enc::ldr_d_uimm(0, 14, 0));

                let rc = asm.load_slot(vec_b, 9);
                asm.emit_load_vec_desc(rc, fb);
                asm.emit(enc::cmp_w_imm12(12, 5)); // KIND_F64
                asm.emit_branch(BranchKind::Cond(Cond::Ne), fb);
                asm.emit(enc::cmp_reg(10, 11));
                asm.emit_branch(BranchKind::Cond(Cond::Hs), fb);
                asm.emit(enc::add_lsl(14, 13, 10, 3));
                asm.emit(enc::ldr_d_uimm(1, 14, 0));

                let r_acc = asm.load_slot(acc, 9);
                asm.emit(enc::and_imm_0xffff(15, r_acc));
                asm.emit(enc::cmp_imm12(15, 0x0007));
                asm.emit_branch(BranchKind::Cond(Cond::Ne), fb);
                asm.emit(enc::lsr_32(14, r_acc));
                asm.emit(enc::ldr_w_uimm(11, 28, 48)); // floats_len
                asm.emit(enc::cmp_w_reg(14, 11));
                asm.emit_branch(BranchKind::Cond(Cond::Hs), fb);
                asm.emit(enc::ldr_w_uimm(12, 28, 52)); // floats_cap
                asm.emit(enc::cmp_w_reg(11, 12));
                asm.emit_branch(BranchKind::Cond(Cond::Hs), fb);
                asm.emit(enc::ldr_uimm(13, 28, 40)); // floats_ptr
                asm.emit(enc::add_lsl(15, 13, 14, 3));
                asm.emit(enc::ldr_d_uimm(2, 15, 0));
                asm.emit(enc::fmadd_d(2, 0, 1, 2));
                asm.emit(enc::add_lsl(15, 13, 11, 3));
                asm.emit(enc::str_d_uimm(2, 15, 0));
                asm.emit(enc::add_w_imm12(12, 11, 1));
                asm.emit(enc::str_w_uimm(12, 28, 48));
                asm.emit(enc::lsl_32(11, 11));
                asm.emit(enc::add_x_imm12(11, 11, 0x0007));
                asm.store_slot(acc, 11);
            }
            JitOp::AddConstAssignLocal { dst, imm } => {
                asm.emit_add_imm(dst, dst, imm, false, fixnum_mask, next_pc);
            }
            JitOp::SubConstAssignLocal { dst, imm } => {
                asm.emit_add_imm(dst, dst, imm, true, fixnum_mask, next_pc);
            }
            JitOp::JumpIfNotCmpLocal {
                cmp,
                lhs,
                rhs,
                target,
            } => {
                // Fast NEON 2x-unrolled dot-product loop for `dotimes` / `do` over `F64` vectors!
                let neon_dot = if matches!(cmp, JitCmp::Ge)
                    && target as usize == pc + 2
                    && pc + 4 < program.ops.len()
                    && !branch_targets[pc + 1]
                    && !branch_targets[pc + 3]
                    && !branch_targets[pc + 4]
                    && let JitOp::Jump(end_pc) = program.ops[pc + 1]
                    && let JitOp::FusedArefMulAddLocal {
                        acc,
                        vec_a,
                        vec_b,
                        idx,
                    } = program.ops[pc + 2]
                    && idx == lhs
                    && acc != lhs
                    && acc != rhs
                    && vec_a != acc
                    && vec_b != acc
                    && matches!(
                        program.ops[pc + 3],
                        JitOp::AddConstAssignLocal { dst, imm }
                            if dst == lhs && imm.as_fixnum() == Some(1)
                    )
                    && matches!(program.ops[pc + 4], JitOp::Jump(back) if back as usize == pc)
                {
                    Some((acc, vec_a, vec_b, end_pc))
                } else if matches!(cmp, JitCmp::Ge)
                    && target as usize == pc + 3
                    && pc + 5 < program.ops.len()
                    && !branch_targets[pc + 1]
                    && !branch_targets[pc + 2]
                    && !branch_targets[pc + 3]
                    && !branch_targets[pc + 4]
                    && !branch_targets[pc + 5]
                    && matches!(program.ops[pc + 1], JitOp::Nil)
                    && let JitOp::Jump(end_pc) = program.ops[pc + 2]
                    && let JitOp::FusedArefMulAddLocal {
                        acc,
                        vec_a,
                        vec_b,
                        idx,
                    } = program.ops[pc + 3]
                    && idx == lhs
                    && acc != lhs
                    && acc != rhs
                    && vec_a != acc
                    && vec_b != acc
                    && matches!(
                        program.ops[pc + 4],
                        JitOp::AddConstAssignLocal { dst, imm }
                            if dst == lhs && imm.as_fixnum() == Some(1)
                    )
                    && matches!(program.ops[pc + 5], JitOp::Jump(back) if back as usize == pc)
                {
                    let _ = end_pc;
                    Some((acc, vec_a, vec_b, (pc + 1) as u32))
                } else if matches!(cmp, JitCmp::Lt)
                    && pc + 3 < program.ops.len()
                    && !branch_targets[pc + 1]
                    && !branch_targets[pc + 2]
                    && !branch_targets[pc + 3]
                    && let JitOp::FusedArefMulAddLocal {
                        acc,
                        vec_a,
                        vec_b,
                        idx,
                    } = program.ops[pc + 1]
                    && idx == lhs
                    && acc != lhs
                    && acc != rhs
                    && vec_a != acc
                    && vec_b != acc
                    && matches!(
                        program.ops[pc + 2],
                        JitOp::AddConstAssignLocal { dst, imm }
                            if dst == lhs && imm.as_fixnum() == Some(1)
                    )
                    && matches!(program.ops[pc + 3], JitOp::Jump(back) if back as usize == pc)
                {
                    Some((acc, vec_a, vec_b, target))
                } else {
                    None
                };
                if let Some((acc, vec_a, vec_b, end_pc)) = neon_dot {
                    asm.emit_neon_f64_dot_loop(acc, vec_a, vec_b, lhs, rhs, end_pc);
                }

                let fused_jump_end = if target as usize == pc + 2
                    && pc + 1 < program.ops.len()
                    && !branch_targets[pc + 1]
                {
                    if let JitOp::Jump(end_target) = program.ops[pc + 1] {
                        Some(end_target)
                    } else {
                        None
                    }
                } else {
                    None
                };

                let ra = asm.load_slot(lhs, 9);
                let rb = asm.load_slot(rhs, 10);
                let (cold_kind, cold_ret) = match fused_jump_end {
                    Some(end_target) => (
                        FloatBinKind::BranchCmpDirect {
                            cmp,
                            true_target: end_target,
                        },
                        (pc + 2) as u32,
                    ),
                    None => (
                        FloatBinKind::BranchNotCmp {
                            cmp,
                            fail_target: target,
                        },
                        next_pc,
                    ),
                };
                let fallback_target =
                    asm.push_float_bin_fallback(cold_kind, 0, lhs, FloatRhs::Slot(rhs), cold_ret);
                let cold_id = asm.push_cold(ColdStub::FloatBin {
                    kind: cold_kind,
                    dst_slot: 0,
                    lhs_slot: lhs,
                    rhs: FloatRhs::Slot(rhs),
                    fallback_target,
                    return_pc: cold_ret,
                });
                asm.guard_fixnum2_or_target(
                    ra,
                    lhs,
                    rb,
                    rhs,
                    fixnum_mask,
                    BranchTarget::Cold(cold_id),
                );
                asm.emit(enc::cmp_reg(ra, rb));
                if let Some(end_target) = fused_jump_end {
                    asm.emit_branch(
                        BranchKind::Cond(cmp.to_cond()),
                        BranchTarget::Op(end_target),
                    );
                    skip_remaining = 1;
                } else {
                    asm.emit_branch(
                        BranchKind::Cond(cmp.to_inverted_cond()),
                        BranchTarget::Op(target),
                    );
                }
            }
            JitOp::ConsStep {
                cur_slot,
                var_slot,
                target,
            } => {
                let r_cur = asm.load_slot(cur_slot, 9);
                asm.emit(enc::and_imm_0xf(15, r_cur));
                asm.emit(enc::cmp_imm12(15, 1));
                asm.emit_branch(BranchKind::Cond(Cond::Ne), BranchTarget::Op(target));
                let r_var_dst = asm.dst_reg(var_slot, 10);
                let r_cur_dst = asm.dst_reg(cur_slot, 9);
                let br_old = asm.here();
                asm.emit(0); // TBZ r_cur, #4, old_lbl (1 insn vs TST + B.EQ)
                // Nursery fast path
                asm.emit(enc::ldp_base(11, 12, 28, 0));
                asm.emit(enc::lsr_32(10, r_cur));
                asm.emit(enc::cmp_w_reg(10, 12));
                asm.emit_branch(BranchKind::Cond(Cond::Hs), BranchTarget::Deopt);
                asm.emit(enc::add_lsl(7, 11, 10, 4));
                asm.emit(enc::ldp_base(r_var_dst, r_cur_dst, 7, 0));
                asm.finish_slot_write(var_slot, r_var_dst);
                asm.finish_slot_write(cur_slot, r_cur_dst);
                let br_done = asm.here();
                asm.emit(0);
                // Old-Gen path
                let old_lbl = asm.here();
                asm.code[br_old] = enc::tbz(r_cur, 4, (old_lbl - br_old) as i32);
                asm.emit(enc::ldp_base(13, 14, 28, 16));
                asm.emit(enc::lsr_32(10, r_cur));
                asm.emit(enc::cmp_w_reg(10, 14));
                asm.emit_branch(BranchKind::Cond(Cond::Hs), BranchTarget::Deopt);
                asm.emit(enc::add_lsl(7, 13, 10, 4));
                asm.emit(enc::ldp_base(r_var_dst, r_cur_dst, 7, 0));
                asm.finish_slot_write(var_slot, r_var_dst);
                asm.finish_slot_write(cur_slot, r_cur_dst);
                let done_lbl = asm.here();
                asm.code[br_done] = enc::b_off((done_lbl - br_done) as i32);
                asm.clear_mv_if_needed();
            }
            JitOp::JumpIfNotCmpLocalConst {
                cmp,
                lhs,
                imm,
                target,
            } => {
                let fused_jump_end = if target as usize == pc + 2
                    && pc + 1 < program.ops.len()
                    && !branch_targets[pc + 1]
                {
                    if let JitOp::Jump(end_target) = program.ops[pc + 1] {
                        Some(end_target)
                    } else {
                        None
                    }
                } else {
                    None
                };
                let (cold_kind, cold_ret) = match fused_jump_end {
                    Some(end_target) => (
                        FloatBinKind::BranchCmpDirect {
                            cmp,
                            true_target: end_target,
                        },
                        (pc + 2) as u32,
                    ),
                    None => (
                        FloatBinKind::BranchNotCmp {
                            cmp,
                            fail_target: target,
                        },
                        next_pc,
                    ),
                };
                let fallback_target = asm.push_float_bin_fallback(
                    cold_kind,
                    0,
                    lhs,
                    FloatRhs::ConstVal(imm),
                    cold_ret,
                );

                if imm.as_f32().is_some() || imm.as_heap_number().is_some_and(|(k, _)| k == 0) {
                    asm.emit_float_bin_body(
                        cold_kind,
                        0,
                        lhs,
                        FloatRhs::ConstVal(imm),
                        fallback_target,
                    );
                    if fused_jump_end.is_some() {
                        skip_remaining = 1;
                    }
                } else if imm.as_fixnum().is_none() {
                    asm.emit_branch(BranchKind::UncondB, fallback_target);
                    if fused_jump_end.is_some() {
                        skip_remaining = 1;
                    }
                } else {
                    let ra = asm.load_slot(lhs, 9);
                    if !Arm64Assembler::is_known(fixnum_mask, lhs) {
                        asm.emit(enc::tst_imm7(ra));
                        let cold_id = asm.push_cold(ColdStub::FloatBin {
                            kind: cold_kind,
                            dst_slot: 0,
                            lhs_slot: lhs,
                            rhs: FloatRhs::ConstVal(imm),
                            fallback_target,
                            return_pc: cold_ret,
                        });
                        asm.emit_branch(BranchKind::Cond(Cond::Ne), BranchTarget::Cold(cold_id));
                    }
                    if imm.0 <= 4095 {
                        asm.emit(enc::cmp_imm12(ra, imm.0 as u16));
                    } else {
                        asm.emit_mov_imm64(10, imm.0);
                        asm.emit(enc::cmp_reg(ra, 10));
                    }
                    if let Some(end_target) = fused_jump_end {
                        asm.emit_branch(
                            BranchKind::Cond(cmp.to_cond()),
                            BranchTarget::Op(end_target),
                        );
                        skip_remaining = 1;
                    } else {
                        asm.emit_branch(
                            BranchKind::Cond(cmp.to_inverted_cond()),
                            BranchTarget::Op(target),
                        );
                    }
                }
            }
            JitOp::CallSelf(argc) => {
                let arg_base = d - u16::from(argc);
                asm.emit_setup_args(arg_base, argc);
                for pad_i in u16::from(argc)..program.arity {
                    asm.emit(enc::movz(pad_i as u8, Value::UNBOUND.0 as u16, 0));
                }
                asm.clear_mv_if_needed();
                asm.emit_branch(BranchKind::CallBL, BranchTarget::InternalEntry);
                asm.emit_call_return_check(arg_base, None);
            }
            JitOp::TailCallSelf(argc) => {
                let arg_base = d - u16::from(argc);
                asm.emit_setup_args(arg_base, argc);
                for pad_i in u16::from(argc)..program.arity {
                    asm.emit(enc::movz(pad_i as u8, Value::UNBOUND.0 as u16, 0));
                }
                asm.clear_mv_if_needed();
                asm.emit_branch(BranchKind::UncondB, BranchTarget::InternalLoop);
            }
            JitOp::CallExtern { callee_idx, argc } => {
                let arg_base = d - u16::from(argc);
                let miss_cold = asm.push_cold(ColdStub::HostFallback {
                    kind: host_op::CALL_BC,
                    op_arg: u64::from(callee_idx),
                    arg0: None,
                    arg1: None,
                    arg_base_range: Some((arg_base, argc)),
                    dst_slot: Some(arg_base),
                    branch_after: None,
                    return_pc: next_pc,
                });
                asm.emit_setup_args(arg_base, argc);
                asm.emit(enc::movz(9, callee_idx, 0));
                asm.emit(enc::ldr_w_uimm(10, 28, 28)); // jit_entries_len
                asm.emit(enc::cmp_w_reg(9, 10));
                asm.emit_branch(BranchKind::Cond(Cond::Hs), BranchTarget::Cold(miss_cold));
                asm.emit(enc::ldr_uimm(15, 28, 32)); // jit_entries_ptr
                asm.emit(enc::ldr_x_reg_lsl3(15, 15, 9));
                asm.emit(enc::cmp_imm12(15, 0));
                asm.emit_branch(BranchKind::Cond(Cond::Eq), BranchTarget::Cold(miss_cold));
                asm.clear_mv_if_needed();
                let next_pc_usize = next_pc as usize;
                let is_tail_extern = argc <= 8
                    && next_pc_usize < program.ops.len()
                    && matches!(program.ops[next_pc_usize], JitOp::Return)
                    && !branch_targets[next_pc_usize];
                if is_tail_extern {
                    for p in 0..d_save_pairs {
                        let d1 = 8 + (p * 2) as u8;
                        let d2 = d1 + 1;
                        asm.emit(enc::ldp_d_sp(d1, d2, d_save_base + p * 16));
                    }
                    for p in 0..save_pairs {
                        let r1 = 19 + (p * 2) as u8;
                        let r2 = r1 + 1;
                        asm.emit(enc::ldp_sp(r1, r2, 16 + p * 16));
                    }
                    asm.emit(enc::ldp_base(29, 30, 31, 0));
                    asm.emit(enc::add_x_imm12(31, 31, frame_bytes as u16));
                    asm.emit(enc::br_reg(15));
                } else {
                    asm.emit(enc::blr_reg(15));
                    asm.emit_call_return_check(arg_base, Some(BranchTarget::Cold(miss_cold)));
                }
            }
            JitOp::CallExternPadded {
                callee_idx,
                argc,
                pad_to,
            } => {
                let arg_base = d - u16::from(argc);
                let miss_cold = asm.push_cold(ColdStub::HostFallback {
                    kind: host_op::CALL_BC,
                    op_arg: u64::from(callee_idx),
                    arg0: None,
                    arg1: None,
                    arg_base_range: Some((arg_base, argc)),
                    dst_slot: Some(arg_base),
                    branch_after: None,
                    return_pc: next_pc,
                });
                asm.emit_setup_args(arg_base, argc);
                for pad_i in u16::from(argc)..u16::from(pad_to) {
                    asm.emit(enc::movz(pad_i as u8, Value::UNBOUND.0 as u16, 0));
                }
                asm.emit(enc::movz(9, callee_idx, 0));
                asm.emit(enc::ldr_w_uimm(10, 28, 28)); // jit_entries_len
                asm.emit(enc::cmp_w_reg(9, 10));
                asm.emit_branch(BranchKind::Cond(Cond::Hs), BranchTarget::Cold(miss_cold));
                asm.emit(enc::ldr_uimm(15, 28, 32)); // jit_entries_ptr
                asm.emit(enc::ldr_x_reg_lsl3(15, 15, 9));
                asm.emit(enc::cmp_imm12(15, 0));
                asm.emit_branch(BranchKind::Cond(Cond::Eq), BranchTarget::Cold(miss_cold));
                asm.clear_mv_if_needed();
                asm.emit(enc::blr_reg(15));
                asm.emit_call_return_check(arg_base, Some(BranchTarget::Cold(miss_cold)));
            }
            JitOp::CallDirectClosure { argc, c_idx } => {
                let fn_slot = d - 1 - u16::from(argc);
                let arg_base = d - u16::from(argc);
                let miss_cold = asm.push_cold(ColdStub::HostFallback {
                    kind: host_op::CALL_INDIRECT,
                    op_arg: 0,
                    arg0: None,
                    arg1: None,
                    arg_base_range: Some((fn_slot, argc + 1)),
                    dst_slot: Some(fn_slot),
                    branch_after: None,
                    return_pc: next_pc,
                });
                asm.emit_mov_imm64(9, u64::from(c_idx));
                asm.emit(enc::ldr_uimm(11, 28, 312)); // closure_descs_ptr
                asm.emit(enc::add_lsl(11, 11, 9, 5)); // &descs[c_idx]
                asm.emit(enc::ldp_base(15, 13, 11, 0)); // x15 = entry_addr, x13 = upvals_ptr
                asm.emit(enc::cmp_imm12(15, 0));
                asm.emit_branch(BranchKind::Cond(Cond::Eq), BranchTarget::Cold(miss_cold));
                let next_pc_usize = next_pc as usize;
                let is_tail_closure_call = argc <= 8
                    && next_pc_usize < program.ops.len()
                    && matches!(program.ops[next_pc_usize], JitOp::Return)
                    && !branch_targets[next_pc_usize];
                if is_tail_closure_call {
                    asm.emit(enc::str_w_uimm(9, 28, 80));
                    asm.emit(enc::str_uimm(13, 28, 192));
                    asm.emit_setup_args(arg_base, argc);
                    asm.clear_mv_if_needed();
                    for p in 0..d_save_pairs {
                        let d1 = 8 + (p * 2) as u8;
                        let d2 = d1 + 1;
                        asm.emit(enc::ldp_d_sp(d1, d2, d_save_base + p * 16));
                    }
                    for p in 0..save_pairs {
                        let r1 = 19 + (p * 2) as u8;
                        let r2 = r1 + 1;
                        asm.emit(enc::ldp_sp(r1, r2, 16 + p * 16));
                    }
                    asm.emit(enc::ldp_base(29, 30, 31, 0));
                    asm.emit(enc::add_x_imm12(31, 31, frame_bytes as u16));
                    asm.emit(enc::br_reg(15));
                } else {
                    asm.emit(enc::ldr_w_uimm(10, 28, 80));
                    asm.emit(enc::ldr_uimm(14, 28, 192));
                    asm.emit(enc::stp_base(10, 14, 31, asm.host_out_off));
                    asm.emit(enc::str_w_uimm(9, 28, 80));
                    asm.emit(enc::str_uimm(13, 28, 192));
                    asm.emit_setup_args(arg_base, argc);
                    asm.clear_mv_if_needed();
                    asm.emit(enc::blr_reg(15));
                    asm.emit(enc::ldp_base(10, 14, 31, asm.host_out_off));
                    asm.emit(enc::str_w_uimm(10, 28, 80));
                    asm.emit(enc::str_uimm(14, 28, 192));
                    asm.emit_call_return_check(fn_slot, Some(BranchTarget::Cold(miss_cold)));
                }
            }
            JitOp::CallIndirect(argc) => {
                let fn_slot = d - 1 - u16::from(argc);
                let arg_base = d - u16::from(argc);
                let miss_cold = asm.push_cold(ColdStub::HostFallback {
                    kind: host_op::CALL_INDIRECT,
                    op_arg: 0,
                    arg0: None,
                    arg1: None,
                    arg_base_range: Some((fn_slot, argc + 1)),
                    dst_slot: Some(fn_slot),
                    branch_after: None,
                    return_pc: next_pc,
                });
                let fn_reg = asm.load_slot(fn_slot, 9);
                asm.emit(enc::and_imm_0xfff(10, fn_reg));

                // Kind 0 (0x005) capturing closures FIRST for zero-taken-branch hops in
                // higher-order code & `cl-ppcre` scanner chains!
                asm.emit(enc::cmp_imm12(10, 0x005));
                let br_not_closure = asm.here();
                asm.emit(0);

                asm.emit(enc::lsr_32(9, fn_reg)); // w9 = c_idx
                // Single-cache-line flat JitClosureDesc lookup (SBCL-style).
                // Invariant: `closure_descs` covers every live `0x005` closure index in JIT.
                asm.emit(enc::ldr_uimm(11, 28, 312)); // closure_descs_ptr
                asm.emit(enc::add_lsl(11, 11, 9, 5)); // &descs[c_idx] (32 bytes each)
                asm.emit(enc::ldp_base(15, 13, 11, 0)); // x15 = entry_addr, x13 = upvals_ptr
                asm.emit(enc::ldr_w_uimm(10, 11, 16)); // w10 = arity_packed
                // Invariant: `packed_arity != 0` implies `entry_addr != 0` (bytecode.rs).
                // For `argc >= 1`, exact match against `(argc | (argc << 16))` proves `entry_addr != 0`
                // with zero extra `cmp x15, #0; b.eq` on the hot path.
                if argc == 0 {
                    asm.emit(enc::cmp_imm12(15, 0));
                    asm.emit_branch(BranchKind::Cond(Cond::Eq), BranchTarget::Cold(miss_cold));
                    asm.emit(enc::cmp_w_imm12(10, 0));
                } else {
                    let a = u16::from(argc);
                    asm.emit(enc::movz(11, a, 0));
                    asm.emit(enc::movk(11, a, 1));
                    asm.emit(enc::cmp_w_reg(10, 11));
                }
                let br_arity_ok = asm.here();
                asm.emit(0);
                // Variadic fallback range check (only executed when min_arity != max_arity).
                if argc > 0 {
                    asm.emit(enc::cmp_imm12(15, 0));
                    asm.emit_branch(BranchKind::Cond(Cond::Eq), BranchTarget::Cold(miss_cold));
                }
                asm.emit(enc::and_imm_0xffff(14, 10)); // min_arity
                asm.emit(enc::lsr_imm(10, 10, 16)); // max_arity
                asm.emit(enc::movz(11, u16::from(argc), 0));
                asm.emit(enc::cmp_w_reg(11, 14));
                asm.emit_branch(BranchKind::Cond(Cond::Lo), BranchTarget::Cold(miss_cold));
                asm.emit(enc::cmp_w_reg(11, 10));
                asm.emit_branch(BranchKind::Cond(Cond::Hi), BranchTarget::Cold(miss_cold));
                for pad_i in u16::from(argc)..8 {
                    asm.emit(enc::movz(pad_i as u8, Value::UNBOUND.0 as u16, 0));
                }
                let next_pc_usize = next_pc as usize;
                let caller_is_closure = program.ops.iter().any(|op| {
                    matches!(
                        op,
                        JitOp::GetUpval(_)
                            | JitOp::GetFlatUpval(_)
                            | JitOp::SetUpval(_)
                            | JitOp::AddConstUpval { .. }
                    )
                });
                let is_tail_closure_call = caller_is_closure
                    && argc <= 8
                    && next_pc_usize < program.ops.len()
                    && matches!(program.ops[next_pc_usize], JitOp::Return)
                    && !branch_targets[next_pc_usize];
                let is_tail_kind2_call = argc <= 8
                    && next_pc_usize < program.ops.len()
                    && matches!(program.ops[next_pc_usize], JitOp::Return)
                    && !branch_targets[next_pc_usize];
                let lbl_arity_ok = asm.here();
                asm.code[br_arity_ok] =
                    enc::b_cond_off(Cond::Eq, (lbl_arity_ok - br_arity_ok) as i32);

                if is_tail_closure_call {
                    // True indirect tail-call (`BR x15`): skips caller (cur_closure_idx, cur_upvals_ptr)
                    // save/restore, skips `Value::UNBOUND` padding for fixed-arity calls, reuses frame,
                    // and returns directly to the outer caller (which restores its own closure context).
                    asm.emit(enc::str_w_uimm(9, 28, 80));
                    asm.emit(enc::str_uimm(13, 28, 192));
                    asm.emit_setup_args(arg_base, argc);
                    asm.clear_mv_if_needed();
                    for p in 0..d_save_pairs {
                        let d1 = 8 + (p * 2) as u8;
                        let d2 = d1 + 1;
                        asm.emit(enc::ldp_d_sp(d1, d2, d_save_base + p * 16));
                    }
                    for p in 0..save_pairs {
                        let r1 = 19 + (p * 2) as u8;
                        let r2 = r1 + 1;
                        asm.emit(enc::ldp_sp(r1, r2, 16 + p * 16));
                    }
                    asm.emit(enc::ldp_base(29, 30, 31, 0));
                    asm.emit(enc::add_x_imm12(31, 31, frame_bytes as u16));
                    asm.emit(enc::br_reg(15));
                    // Fallthrough target for variadic / non-closure paths below:
                } else {
                    // Save caller's (cur_closure_idx, cur_upvals_ptr) with a single paired STP.
                    asm.emit(enc::ldr_w_uimm(10, 28, 80));
                    asm.emit(enc::ldr_uimm(14, 28, 192));
                    asm.emit(enc::stp_base(10, 14, 31, asm.host_out_off));

                    // Install callee's (cur_closure_idx, cur_upvals_ptr).
                    asm.emit(enc::str_w_uimm(9, 28, 80));
                    asm.emit(enc::str_uimm(13, 28, 192));
                    // Exact fixed-arity fast path: skip `Value::UNBOUND` padding on x{argc}..x7!
                    asm.emit_setup_args(arg_base, argc);
                    asm.clear_mv_if_needed();
                    asm.emit(enc::blr_reg(15));
                    // Unconditionally restore caller's closure context with a single paired LDP.
                    asm.emit(enc::ldp_base(10, 14, 31, asm.host_out_off));
                    asm.emit(enc::str_w_uimm(10, 28, 80));
                    asm.emit(enc::str_uimm(14, 28, 192));
                }

                let check_ret = asm.here();
                asm.emit_call_return_check(fn_slot, Some(BranchTarget::Cold(miss_cold)));
                let br_call_done = asm.here();
                asm.emit(0);

                let has_fast_builtins1 = argc == 1
                    && [
                        builtins.evenp,
                        builtins.oddp,
                        builtins.plusp,
                        builtins.minusp,
                        builtins.zerop,
                        builtins.null_id,
                        builtins.not_id,
                        builtins.inc1,
                        builtins.dec1,
                        builtins.identity_id,
                        builtins.consp_id,
                        builtins.atom_id,
                        builtins.listp_id,
                        builtins.symbolp_id,
                        builtins.abs_id,
                        builtins.car_id,
                        builtins.cdr_id,
                    ]
                    .iter()
                    .any(|&id| id != u32::MAX);
                let has_fast_builtins2 = argc == 2
                    && [
                        builtins.add_id,
                        builtins.sub_id,
                        builtins.eq_id,
                        builtins.eql_id,
                        builtins.equalp_id,
                    ]
                    .iter()
                    .any(|&id| id != u32::MAX);
                let has_fast_builtins3 = argc == 3 && builtins.subseq_id != u32::MAX;
                let has_fast_builtins =
                    argc == 0 || has_fast_builtins1 || has_fast_builtins2 || has_fast_builtins3;

                // Kind 2 (0x205): stateless bytecode function.
                let try_kind2 = asm.here();
                asm.code[br_not_closure] =
                    enc::b_cond_off(Cond::Ne, (try_kind2 - br_not_closure) as i32);
                asm.emit(enc::cmp_imm12(10, 0x205));
                let br_not_kind2 = if has_fast_builtins {
                    let pos = asm.here();
                    asm.emit(0);
                    Some(pos)
                } else {
                    asm.emit_branch(BranchKind::Cond(Cond::Ne), BranchTarget::Cold(miss_cold));
                    None
                };
                asm.emit(enc::lsr_32(9, fn_reg)); // x9 = bc_idx
                asm.emit_indirect_bc_entry_check(9, argc, BranchTarget::Cold(miss_cold));
                if is_tail_kind2_call {
                    asm.emit_setup_args(arg_base, argc);
                    if argc < 8 {
                        asm.emit(enc::cmp_w_reg(13, 14));
                        let br_fixed = asm.here();
                        asm.emit(0);
                        for pad_i in u16::from(argc)..8 {
                            asm.emit(enc::movz(pad_i as u8, Value::UNBOUND.0 as u16, 0));
                        }
                        let skip_pad = asm.here();
                        asm.code[br_fixed] = enc::b_cond_off(Cond::Eq, (skip_pad - br_fixed) as i32);
                    }
                    asm.clear_mv_if_needed();
                    for p in 0..d_save_pairs {
                        let d1 = 8 + (p * 2) as u8;
                        let d2 = d1 + 1;
                        asm.emit(enc::ldp_d_sp(d1, d2, d_save_base + p * 16));
                    }
                    for p in 0..save_pairs {
                        let r1 = 19 + (p * 2) as u8;
                        let r2 = r1 + 1;
                        asm.emit(enc::ldp_sp(r1, r2, 16 + p * 16));
                    }
                    asm.emit(enc::ldp_base(29, 30, 31, 0));
                    asm.emit(enc::add_x_imm12(31, 31, frame_bytes as u16));
                    asm.emit(enc::br_reg(15));
                } else {
                    asm.emit_indirect_call_args_and_blr_fast(arg_base, argc);
                    let br_kind2_back = asm.here();
                    asm.emit(enc::b_off((check_ret as i32) - (br_kind2_back as i32)));
                }

                let mut fast_done_branches: Vec<usize> = vec![br_call_done];
                if let Some(br_not_closure) = br_not_kind2 {

                    if argc == 0 {
                        // Kind 4 (`0x405`) Constantly (`kind == 6`): return `a` (`x13`).
                        let try_nc0 = asm.here();
                        asm.code[br_not_closure] =
                            enc::b_cond_off(Cond::Ne, (try_nc0 - br_not_closure) as i32);
                        asm.emit(enc::cmp_imm12(10, 0x405));
                        asm.emit_branch(BranchKind::Cond(Cond::Ne), BranchTarget::Cold(miss_cold));
                        asm.emit(enc::lsr_32(9, fn_reg)); // w9 = nc_idx
                        asm.emit(enc::ldr_w_uimm(11, 28, 216)); // native_closures_len
                        asm.emit(enc::cmp_w_reg(9, 11));
                        asm.emit_branch(BranchKind::Cond(Cond::Hs), BranchTarget::Cold(miss_cold));
                        asm.emit(enc::ldr_uimm(11, 28, 208)); // native_closures_ptr
                        asm.emit(enc::add_lsl(11, 11, 9, 5));
                        asm.emit(enc::ldr_uimm(12, 11, 0)); // kind
                        asm.emit(enc::cmp_imm12(12, 6)); // KIND_CONSTANTLY
                        asm.emit_branch(BranchKind::Cond(Cond::Ne), BranchTarget::Cold(miss_cold));
                        asm.emit(enc::ldr_uimm(13, 11, 8)); // val
                        asm.store_slot(fn_slot, 13);
                        asm.clear_mv_if_needed();
                    } else if argc == 2 {
                        // Kind 1: 2-arg BuiltinFn (`0x105` + `builtin_idx` in upper 32 bits).
                        let try_builtin2 = asm.here();
                        asm.code[br_not_closure] =
                            enc::b_cond_off(Cond::Ne, (try_builtin2 - br_not_closure) as i32);
                        asm.emit(enc::cmp_imm12(10, 0x105));
                        asm.emit_branch(BranchKind::Cond(Cond::Ne), BranchTarget::Cold(miss_cold));
                        asm.emit(enc::lsr_32(9, fn_reg)); // w9 = builtin_idx
                        let lhs_reg = asm.load_slot(arg_base, 10);
                        let rhs_reg = asm.load_slot(arg_base + 1, 14);
                        emit_inline_builtin2_sym_to_reg(
                            &mut asm, lhs_reg, rhs_reg, 15, builtins, miss_cold,
                        );
                        asm.store_slot(fn_slot, 15);
                        asm.clear_mv_if_needed();
                    } else if argc == 3 {
                        // Kind 1: 3-arg `SUBSEQ` -> route straight to `host_op::SUBSEQ` (`ConsAndFloats` refresh, not `Full`).
                        let try_builtin3 = asm.here();
                        asm.code[br_not_closure] =
                            enc::b_cond_off(Cond::Ne, (try_builtin3 - br_not_closure) as i32);
                        asm.emit(enc::cmp_imm12(10, 0x105));
                        asm.emit_branch(BranchKind::Cond(Cond::Ne), BranchTarget::Cold(miss_cold));
                        asm.emit(enc::lsr_32(9, fn_reg)); // w9 = builtin_idx
                        asm.emit_mov_imm64(10, u64::from(builtins.subseq_id));
                        asm.emit(enc::cmp_w_reg(9, 10));
                        asm.emit_branch(BranchKind::Cond(Cond::Ne), BranchTarget::Cold(miss_cold));
                        asm.emit_subseq(
                            arg_base,
                            arg_base + 1,
                            Some(arg_base + 2),
                            fn_slot,
                            next_pc,
                        );
                        asm.clear_mv_if_needed();
                    } else {
                        // Kind 1: 1-arg BuiltinFn (`0x105` + `builtin_idx` in upper 32 bits).
                        let try_builtin = asm.here();
                        asm.code[br_not_closure] =
                            enc::b_cond_off(Cond::Ne, (try_builtin - br_not_closure) as i32);
                        asm.emit(enc::cmp_imm12(10, 0x105));
                        let br_not_builtin = asm.here();
                        asm.emit(0);

                        asm.emit(enc::lsr_32(9, fn_reg)); // w9 = builtin_idx
                        let arg_reg = asm.load_slot(arg_base, 10);
                        emit_inline_builtin1_sym_to_reg(
                            &mut asm, arg_reg, 15, builtins, miss_cold,
                        );
                        asm.store_slot(fn_slot, 15);
                        asm.clear_mv_if_needed();
                        fast_done_branches.push(asm.here());
                        asm.emit(0);

                        // Kind 4: NativeClosure (`0x405` + `nc_idx` in upper 32 bits).
                        let try_nc = asm.here();
                        asm.code[br_not_builtin] =
                            enc::b_cond_off(Cond::Ne, (try_nc - br_not_builtin) as i32);
                        asm.emit(enc::cmp_imm12(10, 0x405));
                        asm.emit_branch(BranchKind::Cond(Cond::Ne), BranchTarget::Cold(miss_cold));

                        asm.emit(enc::lsr_32(9, fn_reg)); // w9 = nc_idx
                        asm.emit(enc::ldr_w_uimm(11, 28, 216)); // native_closures_len
                        asm.emit(enc::cmp_w_reg(9, 11));
                        asm.emit_branch(BranchKind::Cond(Cond::Hs), BranchTarget::Cold(miss_cold));
                        asm.emit(enc::ldr_uimm(11, 28, 208)); // native_closures_ptr
                        asm.emit(enc::add_lsl(11, 11, 9, 5)); // &jit_native_closures[nc_idx]
                        asm.emit(enc::ldr_uimm(12, 11, 0)); // kind
                        asm.emit(enc::ldr_uimm(13, 11, 8)); // a
                        asm.emit(enc::ldr_uimm(14, 11, 16)); // b

                        // Constantly (kind == 6): return `a` (`x13`).
                        asm.emit(enc::cmp_imm12(12, 6));
                        let br_not_constantly = asm.here();
                        asm.emit(0);
                        asm.store_slot(fn_slot, 13);
                        asm.clear_mv_if_needed();
                        fast_done_branches.push(asm.here());
                        asm.emit(0);

                        let check_arg_nc = asm.here();
                        asm.code[br_not_constantly] =
                            enc::b_cond_off(Cond::Ne, (check_arg_nc - br_not_constantly) as i32);
                        let arg_r = asm.load_slot(arg_base, 10);
                        if arg_r != 10 {
                            asm.emit(enc::mov_reg(10, arg_r));
                        }

                        // Conjoin2 (kind == 1): `a` = p1, `b` = p2.
                        asm.emit(enc::cmp_imm12(12, 1));
                        let br_not_conjoin = asm.here();
                        asm.emit(0);
                        asm.emit(enc::mov_reg(16, 14)); // save p2
                        emit_inline_callable1_to_reg(&mut asm, 13, 10, 15, builtins, miss_cold);
                        asm.emit(enc::cmp_imm12(15, 2)); // NIL?
                        let br_conjoin_nil = asm.here();
                        asm.emit(0);
                        emit_inline_callable1_to_reg(&mut asm, 16, 10, 15, builtins, miss_cold);
                        let br_conjoin_store = asm.here();
                        asm.emit(0);

                        // Disjoin2 (kind == 2): `a` = p1, `b` = p2.
                        let try_disjoin = asm.here();
                        asm.code[br_not_conjoin] =
                            enc::b_cond_off(Cond::Ne, (try_disjoin - br_not_conjoin) as i32);
                        asm.emit(enc::cmp_imm12(12, 2));
                        let br_not_disjoin = asm.here();
                        asm.emit(0);
                        asm.emit(enc::mov_reg(16, 14)); // save p2
                        emit_inline_callable1_to_reg(&mut asm, 13, 10, 15, builtins, miss_cold);
                        asm.emit(enc::cmp_imm12(15, 2)); // NIL?
                        let br_disjoin_truthy = asm.here();
                        asm.emit(0);
                        emit_inline_callable1_to_reg(&mut asm, 16, 10, 15, builtins, miss_cold);
                        let br_disjoin_store = asm.here();
                        asm.emit(0);

                        // Compose2 (kind == 3): `a` = outer, `b` = inner.
                        let try_compose = asm.here();
                        asm.code[br_not_disjoin] =
                            enc::b_cond_off(Cond::Ne, (try_compose - br_not_disjoin) as i32);
                        asm.emit(enc::cmp_imm12(12, 3));
                        let br_not_compose = asm.here();
                        asm.emit(0);
                        asm.emit(enc::mov_reg(16, 13)); // save outer
                        emit_inline_callable1_to_reg(&mut asm, 14, 10, 10, builtins, miss_cold);
                        emit_inline_callable1_to_reg(&mut asm, 16, 10, 15, builtins, miss_cold);
                        let br_compose_store = asm.here();
                        asm.emit(0);

                        // Curry1 / RCurry1 (kind == 4 or 5): `a` = func, `b` = fixed_arg.
                        let try_curry = asm.here();
                        asm.code[br_not_compose] =
                            enc::b_cond_off(Cond::Ne, (try_curry - br_not_compose) as i32);
                        asm.emit(enc::cmp_imm12(12, 4));
                        let br_is_curry = asm.here();
                        asm.emit(0);
                        asm.emit(enc::cmp_imm12(12, 5));
                        asm.emit_branch(BranchKind::Cond(Cond::Ne), BranchTarget::Cold(miss_cold));
                        let is_curry = asm.here();
                        asm.code[br_is_curry] =
                            enc::b_cond_off(Cond::Eq, (is_curry - br_is_curry) as i32);
                        emit_inline_curry_to_reg(
                            &mut asm,
                            (12, 13, 14),
                            10,
                            15,
                            builtins,
                            miss_cold,
                        );

                        let store_x15 = asm.here();
                        asm.code[br_conjoin_nil] =
                            enc::b_cond_off(Cond::Eq, (store_x15 - br_conjoin_nil) as i32);
                        asm.code[br_conjoin_store] =
                            enc::b_off((store_x15 - br_conjoin_store) as i32);
                        asm.code[br_disjoin_truthy] =
                            enc::b_cond_off(Cond::Ne, (store_x15 - br_disjoin_truthy) as i32);
                        asm.code[br_disjoin_store] =
                            enc::b_off((store_x15 - br_disjoin_store) as i32);
                        asm.code[br_compose_store] =
                            enc::b_off((store_x15 - br_compose_store) as i32);
                        asm.store_slot(fn_slot, 15);
                        asm.clear_mv_if_needed();
                    }

                    let after_fast = asm.here();
                    for br in fast_done_branches {
                        asm.code[br] = enc::b_off((after_fast - br) as i32);
                    }
                } else {
                    let after_fast = asm.here();
                    asm.code[br_call_done] = enc::b_off((after_fast - br_call_done) as i32);
                }
            }
            JitOp::CallGeneric {
                argc,
                expected_cid0,
                callee_bc0,
                expected_cid1,
                callee_bc1,
                sym_raw,
            } => {
                let arg_base = d - u16::from(argc);
                let miss_cold = asm.push_cold(ColdStub::HostFallback {
                    kind: host_op::CALL_GLOBAL,
                    op_arg: u64::from(sym_raw),
                    arg0: None,
                    arg1: None,
                    arg_base_range: Some((arg_base, argc)),
                    dst_slot: Some(arg_base),
                    branch_after: None,
                    return_pc: next_pc,
                });
                let arg_reg = asm.load_slot(arg_base, 9);
                if expected_cid0 == 0x8000_0005 {
                    // Built-in `FUNCTION` specializer: 2-instruction Tag::Function (5) check.
                    asm.emit(enc::and_imm_0x7(9, arg_reg));
                    asm.emit(enc::cmp_imm12(9, 5));
                    asm.emit_branch(BranchKind::Cond(Cond::Ne), BranchTarget::Cold(miss_cold));
                    asm.emit(enc::movz(9, callee_bc0, 0));
                } else {
                    asm.emit(enc::mov_w_reg(9, arg_reg));
                    asm.emit_mov_imm64(10, (u64::from(expected_cid0) << 8) | 0x06);
                    asm.emit(enc::cmp_reg(9, 10));
                    if expected_cid1 == u32::MAX {
                        asm.emit_branch(BranchKind::Cond(Cond::Ne), BranchTarget::Cold(miss_cold));
                        asm.emit(enc::movz(9, callee_bc0, 0));
                    } else {
                        let br_hit0 = asm.here();
                        asm.emit(0); // b.eq hit0
                        asm.emit_mov_imm64(10, (u64::from(expected_cid1) << 8) | 0x06);
                        asm.emit(enc::cmp_reg(9, 10));
                        let br_hit1 = asm.here();
                        asm.emit(0); // b.eq hit1
                        asm.emit_branch(BranchKind::UncondB, BranchTarget::Cold(miss_cold));

                        let hit1_lbl = asm.here();
                        asm.code[br_hit1] = enc::b_cond_off(Cond::Eq, (hit1_lbl - br_hit1) as i32);
                        asm.emit(enc::movz(9, callee_bc1, 0));
                        let br_call1 = asm.here();
                        asm.emit(0); // b dispatch_ok

                        let hit0_lbl = asm.here();
                        asm.code[br_hit0] = enc::b_cond_off(Cond::Eq, (hit0_lbl - br_hit0) as i32);
                        asm.emit(enc::movz(9, callee_bc0, 0));
                        let dispatch_ok = asm.here();
                        asm.code[br_call1] = enc::b_off((dispatch_ok - br_call1) as i32);
                    }
                }

                asm.emit(enc::ldr_w_uimm(10, 28, 28)); // jit_entries_len
                asm.emit(enc::cmp_w_reg(9, 10));
                asm.emit_branch(BranchKind::Cond(Cond::Hs), BranchTarget::Cold(miss_cold));
                asm.emit(enc::ldr_uimm(15, 28, 32)); // jit_entries_ptr
                asm.emit(enc::ldr_x_reg_lsl3(15, 15, 9));
                asm.emit(enc::cmp_imm12(15, 0));
                asm.emit_branch(BranchKind::Cond(Cond::Eq), BranchTarget::Cold(miss_cold));

                asm.emit_setup_args(arg_base, argc);
                asm.clear_mv_if_needed();
                let next_pc_usize = next_pc as usize;
                let is_tail_generic = argc <= 8
                    && next_pc_usize < program.ops.len()
                    && matches!(program.ops[next_pc_usize], JitOp::Return)
                    && !branch_targets[next_pc_usize];
                if is_tail_generic {
                    for p in 0..d_save_pairs {
                        let d1 = 8 + (p * 2) as u8;
                        let d2 = d1 + 1;
                        asm.emit(enc::ldp_d_sp(d1, d2, d_save_base + p * 16));
                    }
                    for p in 0..save_pairs {
                        let r1 = 19 + (p * 2) as u8;
                        let r2 = r1 + 1;
                        asm.emit(enc::ldp_sp(r1, r2, 16 + p * 16));
                    }
                    asm.emit(enc::ldp_base(29, 30, 31, 0));
                    asm.emit(enc::add_x_imm12(31, 31, frame_bytes as u16));
                    asm.emit(enc::br_reg(15));
                } else {
                    asm.emit(enc::blr_reg(15));
                    asm.emit_call_return_check(arg_base, Some(BranchTarget::Cold(miss_cold)));
                }
            }
            JitOp::HostCall {
                kind,
                argc,
                pushes,
                arg,
            } => {
                let arg_base = d - u16::from(argc);
                if u32::from(kind) == host_op::GETHASH && (argc == 2 || argc == 3) && pushes == 1 {
                    let cold_id = asm.push_cold(ColdStub::HostFallback {
                        kind: host_op::GETHASH,
                        op_arg: arg,
                        arg0: None,
                        arg1: None,
                        arg_base_range: Some((arg_base, argc)),
                        dst_slot: Some(arg_base),
                        branch_after: None,
                        return_pc: next_pc,
                    });
                    let gethash_needs_mv = has_mv_consumer || {
                        let mut k = pc + 1;
                        while k < program.ops.len()
                            && matches!(program.ops[k], JitOp::TrimLocals(_))
                        {
                            k += 1;
                        }
                        matches!(program.ops.get(k), Some(JitOp::Return))
                    };
                    asm.emit_inline_gethash(
                        arg_base,
                        arg_base + 1,
                        if argc == 3 { Some(arg_base + 2) } else { None },
                        arg_base,
                        gethash_needs_mv,
                        BranchTarget::Cold(cold_id),
                    );
                } else if u32::from(kind) == host_op::SET_GETHASH && argc == 3 && pushes == 1 {
                    let cold_id = asm.push_cold(ColdStub::HostFallback {
                        kind: host_op::SET_GETHASH,
                        op_arg: arg,
                        arg0: None,
                        arg1: None,
                        arg_base_range: Some((arg_base, 3)),
                        dst_slot: Some(arg_base),
                        branch_after: None,
                        return_pc: next_pc,
                    });
                    asm.emit_inline_set_gethash(
                        arg_base,
                        arg_base + 1,
                        arg_base + 2,
                        arg_base,
                        BranchTarget::Cold(cold_id),
                    );
                } else if u32::from(kind) == host_op::GET_GLOBAL_FN && argc == 0 && pushes == 1 {
                    let fb_id = asm.push_cold(ColdStub::HostFallback {
                        kind: host_op::GET_GLOBAL_FN,
                        op_arg: arg,
                        arg0: None,
                        arg1: None,
                        arg_base_range: None,
                        dst_slot: Some(arg_base),
                        branch_after: None,
                        return_pc: next_pc,
                    });
                    asm.emit_mov_imm64(9, arg);
                    asm.emit(enc::ldr_uimm(11, 28, 184)); // symbols_ptr
                    asm.emit(enc::add_lsl(11, 11, 9, 6)); // &symbols[sym_raw] (64 bytes each)
                    let rd = asm.dst_reg(arg_base, 14);
                    asm.emit(enc::ldr_uimm(rd, 11, 0)); // symbols[sym_raw].function (offset 0)
                    asm.emit(enc::cmp_imm12(rd, Value::UNBOUND.0 as u16));
                    asm.emit_branch(BranchKind::Cond(Cond::Eq), BranchTarget::Cold(fb_id));
                    asm.store_slot(arg_base, rd);
                } else if u32::from(kind) == host_op::CALL_BUILTIN
                    && argc == 3
                    && pushes == 1
                    && builtins.make_array_id != u32::MAX
                    && arg == u64::from(builtins.make_array_id)
                    && builtins.kw_init_elem_id != u32::MAX
                {
                    // Multi-bucket exact-length inline ARM64 `(make-array n :initial-element fill)`
                    // for `0 <= n < 16`: zero `host_call` on hit, no alternating-length thrashing.
                    let fb_id = asm.push_cold(ColdStub::HostFallback {
                        kind: host_op::CALL_BUILTIN,
                        op_arg: arg,
                        arg0: None,
                        arg1: None,
                        arg_base_range: Some((arg_base, 3)),
                        dst_slot: Some(arg_base),
                        branch_after: None,
                        return_pc: next_pc,
                    });
                    let r_n = asm.load_slot(arg_base, 9);
                    asm.guard_fixnum1(r_n, BranchTarget::Cold(fb_id));
                    asm.emit(enc::asr_imm(9, r_n, 3)); // untagged n
                    asm.emit(enc::cmp_imm12(9, 16));
                    asm.emit_branch(BranchKind::Cond(Cond::Hs), BranchTarget::Cold(fb_id));
                    let r_kw = asm.load_slot(arg_base + 1, 10);
                    asm.emit_mov_imm64(11, Value::from_symbol_raw(builtins.kw_init_elem_id).0);
                    asm.emit(enc::cmp_reg(r_kw, 11));
                    asm.emit_branch(BranchKind::Cond(Cond::Ne), BranchTarget::Cold(fb_id));

                    asm.emit(enc::ldr_w_uimm(11, 28, 336)); // vec_pool_buckets_len
                    asm.emit(enc::cmp_w_reg(9, 11));
                    asm.emit_branch(BranchKind::Cond(Cond::Hs), BranchTarget::Cold(fb_id));
                    asm.emit(enc::ldr_uimm(12, 28, 328)); // vec_pool_buckets_ptr
                    asm.emit(enc::add_lsl(12, 12, 9, 4)); // &buckets[n] (16 bytes each)
                    asm.emit(enc::ldr_w_uimm(11, 12, 8)); // bucket.len
                    asm.emit(enc::cmp_w_imm12(11, 0));
                    asm.emit_branch(BranchKind::Cond(Cond::Eq), BranchTarget::Cold(fb_id));
                    asm.emit(enc::sub_w_imm12(11, 11, 1));
                    asm.emit(enc::ldr_uimm(13, 12, 0)); // bucket.ptr
                    asm.emit(enc::add_lsl(13, 13, 11, 4)); // &slots[len - 1] (16 bytes each)
                    asm.emit(enc::ldr_uimm(14, 13, 0)); // data_ptr
                    asm.emit(enc::ldr_w_uimm(15, 13, 8)); // vec_idx
                    asm.emit(enc::str_w_uimm(11, 12, 8)); // bucket.len -= 1

                    // Slots are pre-filled with Value::NIL; only loop when fill != NIL.
                    let r_fill = asm.load_slot(arg_base + 2, 10);
                    asm.emit(enc::cmp_imm12(r_fill, Value::NIL.0 as u16));
                    let br_fill_done = asm.here();
                    asm.emit(0);
                    asm.emit(enc::cmp_w_imm12(9, 0));
                    let br_fill_zero = asm.here();
                    asm.emit(0);
                    let lbl_fill = asm.here();
                    asm.emit(enc::str_uimm(r_fill, 14, 0));
                    asm.emit(enc::add_x_imm12(14, 14, 8));
                    asm.emit(enc::sub_w_imm12(9, 9, 1));
                    asm.emit(enc::cmp_w_imm12(9, 0));
                    asm.emit(enc::b_cond_off(Cond::Ne, (lbl_fill as i32) - (asm.here() as i32)));
                    let lbl_fill_done = asm.here();
                    asm.code[br_fill_done] =
                        enc::b_cond_off(Cond::Eq, (lbl_fill_done - br_fill_done) as i32);
                    asm.code[br_fill_zero] =
                        enc::b_cond_off(Cond::Eq, (lbl_fill_done - br_fill_zero) as i32);

                    // Assemble Value::from_vector(0, vec_idx) = (vec_idx << 32) | 4.
                    asm.emit(enc::lsl_imm(15, 15, 32));
                    asm.emit(enc::movz(14, Value::from_vector(0, 0).0 as u16, 0));
                    asm.emit(enc::orr_reg(15, 15, 14));
                    asm.store_slot(arg_base, 15);
                    asm.clear_mv_if_needed();
                } else if u32::from(kind) == host_op::CALL_BUILTIN
                    && argc == 1
                    && pushes == 1
                    && builtins.parse_integer_id != u32::MAX
                    && arg == u64::from(builtins.parse_integer_id)
                {
                    let fb_id = asm.push_cold(ColdStub::HostFallback {
                        kind: host_op::CALL_BUILTIN,
                        op_arg: arg,
                        arg0: None,
                        arg1: None,
                        arg_base_range: Some((arg_base, 1)),
                        dst_slot: Some(arg_base),
                        branch_after: None,
                        return_pc: next_pc,
                    });
                    let rv = asm.load_slot(arg_base, 9);
                    asm.emit(enc::movz(13, 0, 0)); // acc = 0
                    asm.emit(enc::movz(14, 10, 0)); // radix = 10
                    asm.emit(enc::and_imm_0xff(10, rv));
                    asm.emit(enc::cmp_imm12(10, 0x23)); // ShortStr?
                    let br_not_short = asm.here();
                    asm.emit(0);

                    // ShortStr path (1..=6 bytes packed at bits 16..64).
                    asm.emit(enc::lsr_imm(12, rv, 8));
                    asm.emit(enc::and_imm_0xff(12, 12)); // w12 = len
                    asm.emit(enc::cmp_w_imm12(12, 1));
                    asm.emit_branch(BranchKind::Cond(Cond::Lo), BranchTarget::Cold(fb_id));
                    asm.emit(enc::cmp_w_imm12(12, 6));
                    asm.emit_branch(BranchKind::Cond(Cond::Hi), BranchTarget::Cold(fb_id));
                    asm.emit(enc::lsr_imm(11, rv, 16)); // bytes
                    asm.emit(enc::movz(15, 0, 0)); // i = 0
                    let loop_short = asm.here();
                    asm.emit(enc::and_imm_0xff(16, 11));
                    asm.emit(enc::sub_w_imm12(16, 16, 48));
                    asm.emit(enc::cmp_w_imm12(16, 9));
                    asm.emit_branch(BranchKind::Cond(Cond::Hi), BranchTarget::Cold(fb_id));
                    asm.emit(enc::mul_reg(13, 13, 14));
                    asm.emit(enc::add_reg(13, 13, 16));
                    asm.emit(enc::lsr_imm(11, 11, 8));
                    asm.emit(enc::add_w_imm12(15, 15, 1));
                    asm.emit(enc::cmp_w_reg(15, 12));
                    let br_short_loop = asm.here();
                    asm.emit(enc::b_cond_off(
                        Cond::Lo,
                        loop_short as i32 - br_short_loop as i32,
                    ));
                    let br_short_done = asm.here();
                    asm.emit(0);

                    // Heap String vector path (1..=15 ASCII bytes).
                    let lbl_heap = asm.here();
                    asm.code[br_not_short] =
                        enc::b_cond_off(Cond::Ne, (lbl_heap - br_not_short) as i32);
                    asm.emit(enc::and_imm_0xffff(10, rv));
                    asm.emit(enc::cmp_imm12(10, 0x0104)); // String vector (subtype=1, TAG_VECTOR=4)
                    asm.emit_branch(BranchKind::Cond(Cond::Ne), BranchTarget::Cold(fb_id));
                    asm.emit(enc::lsr_32(10, rv)); // w10 = vec_idx
                    asm.emit(enc::ldr_uimm(11, 28, 88)); // vec_descs_ptr
                    asm.emit(enc::add_lsl(11, 11, 10, 4)); // &vec_descs[vec_idx]
                    asm.emit(enc::ldr_w_uimm(10, 11, 12)); // kind
                    asm.emit(enc::and_w_imm_not4(10, 10));
                    asm.emit(enc::cmp_w_imm12(10, 2)); // KIND_ASCII_STR or KIND_ASCII_STR_RO
                    asm.emit_branch(BranchKind::Cond(Cond::Ne), BranchTarget::Cold(fb_id));
                    asm.emit(enc::ldr_w_uimm(12, 11, 8)); // w12 = len
                    asm.emit(enc::cmp_w_imm12(12, 1));
                    asm.emit_branch(BranchKind::Cond(Cond::Lo), BranchTarget::Cold(fb_id));
                    asm.emit(enc::cmp_w_imm12(12, 15));
                    asm.emit_branch(BranchKind::Cond(Cond::Hi), BranchTarget::Cold(fb_id));
                    asm.emit(enc::ldr_uimm(11, 11, 0)); // x11 = ptr
                    asm.emit(enc::movz(15, 0, 0)); // i = 0
                    let loop_heap = asm.here();
                    asm.emit(enc::ldrb_reg(16, 11, 15));
                    asm.emit(enc::sub_w_imm12(16, 16, 48));
                    asm.emit(enc::cmp_w_imm12(16, 9));
                    asm.emit_branch(BranchKind::Cond(Cond::Hi), BranchTarget::Cold(fb_id));
                    asm.emit(enc::mul_reg(13, 13, 14));
                    asm.emit(enc::add_reg(13, 13, 16));
                    asm.emit(enc::add_w_imm12(15, 15, 1));
                    asm.emit(enc::cmp_w_reg(15, 12));
                    let br_heap_loop = asm.here();
                    asm.emit(enc::b_cond_off(
                        Cond::Lo,
                        loop_heap as i32 - br_heap_loop as i32,
                    ));

                    let lbl_done = asm.here();
                    asm.code[br_short_done] = enc::b_off((lbl_done - br_short_done) as i32);
                    asm.emit(enc::lsl_imm(13, 13, 3)); // Fixnum(acc)
                    asm.store_slot(arg_base, 13);
                    asm.emit(enc::lsl_imm(12, 12, 3)); // Fixnum(len)
                    asm.emit(enc::str_uimm(12, 28, 224)); // ctx.mv_val1 = len
                    asm.emit(enc::movz(11, 2, 0));
                    asm.emit(enc::str_w_uimm(11, 28, 76)); // ctx.mv_active = 2
                } else if u32::from(kind) == host_op::CALL_BUILTIN
                    && argc == 1
                    && pushes == 1
                    && builtins.simple_string_p_id != u32::MAX
                    && arg == u64::from(builtins.simple_string_p_id)
                {
                    let fb_id = asm.push_cold(ColdStub::HostFallback {
                        kind: host_op::CALL_BUILTIN,
                        op_arg: arg,
                        arg0: None,
                        arg1: None,
                        arg_base_range: Some((arg_base, 1)),
                        dst_slot: Some(arg_base),
                        branch_after: None,
                        return_pc: next_pc,
                    });
                    let rv = asm.load_slot(arg_base, 9);
                    asm.emit(enc::and_imm_0xff(10, rv));
                    asm.emit(enc::cmp_imm12(10, 0x23)); // inline ShortStr (0..=6 bytes)
                    let br_is_str_short = asm.here();
                    asm.emit(0);
                    asm.emit(enc::and_imm_0xffff(10, rv));
                    asm.emit(enc::cmp_imm12(10, 0x0104)); // heap String vector (subtype=1, TAG_VECTOR=4)
                    let br_not_str = asm.here();
                    asm.emit(0);
                    asm.emit(enc::lsr_32(11, rv)); // w11 = vec_idx
                    asm.emit(enc::ldr_w_uimm(12, 28, 108)); // vec_fps_len
                    asm.emit(enc::cmp_w_reg(11, 12));
                    asm.emit_branch(BranchKind::Cond(Cond::Hs), BranchTarget::Cold(fb_id));
                    asm.emit(enc::ldr_uimm(12, 28, 112)); // vec_fps_ptr
                    asm.emit(enc::add_lsl(12, 12, 11, 2)); // &vec_fps[idx] (i32)
                    asm.emit(enc::ldr_w_uimm(12, 12, 0));
                    asm.emit(enc::cmn_w_imm1(12)); // -1 => no fill pointer (simple!)
                    asm.emit_branch(BranchKind::Cond(Cond::Ne), BranchTarget::Cold(fb_id));
                    let lbl_true = asm.here();
                    asm.code[br_is_str_short] =
                        enc::b_cond_off(Cond::Eq, (lbl_true - br_is_str_short) as i32);
                    let rd_t = asm.dst_reg(arg_base, 14);
                    asm.emit_mov_imm64(rd_t, Value::T.0);
                    asm.store_slot(arg_base, rd_t);
                    let br_done = asm.here();
                    asm.emit(0);
                    let lbl_false = asm.here();
                    asm.code[br_not_str] =
                        enc::b_cond_off(Cond::Ne, (lbl_false - br_not_str) as i32);
                    let rd_f = asm.dst_reg(arg_base, 14);
                    asm.emit_mov_imm64(rd_f, Value::NIL.0);
                    asm.store_slot(arg_base, rd_f);
                    let lbl_done = asm.here();
                    asm.code[br_done] = enc::b_off((lbl_done - br_done) as i32);
                } else if u32::from(kind) == host_op::CALL_BUILTIN
                    && argc == 2
                    && pushes == 1
                    && builtins.char_equal_id != u32::MAX
                    && arg == u64::from(builtins.char_equal_id)
                {
                    let fused = peek_fused_bool_branch(program, &branch_targets, pc, Cond::Eq);
                    let (branch_after, fallback_branch, skip) = match fused {
                        Some((is_truthy, br_cond, br_target, sk)) => (
                            Some((br_cond, br_target)),
                            Some(if is_truthy {
                                FallbackBranch::JumpIfTrue(br_target)
                            } else {
                                FallbackBranch::JumpIfFalse(br_target)
                            }),
                            sk,
                        ),
                        None => (None, None, 0),
                    };
                    let ret_pc = (pc + 1 + skip) as u32;
                    let fb_id = asm.push_cold(ColdStub::HostFallback {
                        kind: host_op::CALL_BUILTIN,
                        op_arg: arg,
                        arg0: None,
                        arg1: None,
                        arg_base_range: Some((arg_base, 2)),
                        dst_slot: Some(arg_base),
                        branch_after: fallback_branch,
                        return_pc: ret_pc,
                    });
                    let ra = asm.load_slot(arg_base, 9);
                    let rb = asm.load_slot(arg_base + 1, 10);
                    asm.emit(enc::and_imm_0xff(15, ra));
                    asm.emit(enc::cmp_imm12(15, 0x03)); // IMM_CHAR
                    asm.emit_branch(BranchKind::Cond(Cond::Ne), BranchTarget::Cold(fb_id));
                    asm.emit(enc::and_imm_0xff(15, rb));
                    asm.emit(enc::cmp_imm12(15, 0x03)); // IMM_CHAR
                    asm.emit_branch(BranchKind::Cond(Cond::Ne), BranchTarget::Cold(fb_id));
                    asm.emit(enc::lsr_imm(11, ra, 8));
                    asm.emit(enc::lsr_imm(12, rb, 8));
                    asm.emit(enc::orr_reg(15, 11, 12));
                    asm.emit(enc::cmp_imm12(15, 128));
                    asm.emit_branch(BranchKind::Cond(Cond::Hs), BranchTarget::Cold(fb_id));
                    // Fold ASCII 'A'..='Z' -> 'a'..='z' branchlessly.
                    asm.emit(enc::sub_w_imm12(15, 11, 65));
                    asm.emit(enc::cmp_w_imm12(15, 25));
                    asm.emit(enc::add_w_imm12(14, 11, 32));
                    asm.emit(enc::csel(11, 14, 11, Cond::Ls));
                    asm.emit(enc::sub_w_imm12(15, 12, 65));
                    asm.emit(enc::cmp_w_imm12(15, 25));
                    asm.emit(enc::add_w_imm12(14, 12, 32));
                    asm.emit(enc::csel(12, 14, 12, Cond::Ls));
                    asm.emit(enc::cmp_w_reg(11, 12));
                    if let Some((br_cond, br_target)) = branch_after {
                        asm.clear_mv_if_needed();
                        asm.emit_branch(BranchKind::Cond(br_cond), BranchTarget::Op(br_target));
                        skip_remaining = skip;
                    } else {
                        asm.emit_select_bool(arg_base, Cond::Eq);
                        asm.clear_mv_if_needed();
                    }
                } else if u32::from(kind) == host_op::CALL_BUILTIN
                    && argc == 2
                    && pushes == 1
                    && builtins.equal_id != u32::MAX
                    && arg == u64::from(builtins.equal_id)
                {
                    let fused = peek_fused_bool_branch(program, &branch_targets, pc, Cond::Eq);
                    let (branch_after, fallback_branch, skip) = match fused {
                        Some((is_truthy, br_cond, br_target, sk)) => (
                            Some((br_cond, br_target)),
                            Some(if is_truthy {
                                FallbackBranch::JumpIfTrue(br_target)
                            } else {
                                FallbackBranch::JumpIfFalse(br_target)
                            }),
                            sk,
                        ),
                        None => (None, None, 0),
                    };
                    let ret_pc = (pc + 1 + skip) as u32;
                    let fb_id = asm.push_cold(ColdStub::HostFallback {
                        kind: host_op::CALL_BUILTIN,
                        op_arg: arg,
                        arg0: None,
                        arg1: None,
                        arg_base_range: Some((arg_base, 2)),
                        dst_slot: Some(arg_base),
                        branch_after: fallback_branch,
                        return_pc: ret_pc,
                    });
                    let ra = asm.load_slot(arg_base, 9);
                    let rb = asm.load_slot(arg_base + 1, 10);
                    // 1. EQ fast path (symbols, fixnums, chars, NIL, T, ShortStr, same object).
                    asm.emit(enc::cmp_reg(ra, rb));
                    let br_eq_fast = asm.here();
                    asm.emit(0);
                    // 2. Non-EQ: if both are heap ASCII strings, compare 8 bytes at a time.
                    asm.emit(enc::and_imm_0xfff(15, ra));
                    asm.emit(enc::cmp_imm12(15, 0x104));
                    asm.emit_branch(BranchKind::Cond(Cond::Ne), BranchTarget::Cold(fb_id));
                    asm.emit(enc::and_imm_0xfff(15, rb));
                    asm.emit(enc::cmp_imm12(15, 0x104));
                    asm.emit_branch(BranchKind::Cond(Cond::Ne), BranchTarget::Cold(fb_id));

                    asm.emit(enc::ldr_uimm(16, 28, 88)); // vec_descs_ptr
                    asm.emit(enc::lsr_32(14, ra));
                    asm.emit(enc::add_lsl(14, 16, 14, 4));
                    asm.emit(enc::ldp_w_base(11, 12, 14, 8)); // len1, kind1
                    asm.emit(enc::ldr_uimm(13, 14, 0)); // ptr1
                    asm.emit(enc::and_w_imm_not4(12, 12));
                    asm.emit(enc::cmp_w_imm12(12, 2)); // ASCII or ASCII_RO
                    asm.emit_branch(BranchKind::Cond(Cond::Ne), BranchTarget::Cold(fb_id));

                    asm.emit(enc::lsr_32(14, rb));
                    asm.emit(enc::add_lsl(14, 16, 14, 4));
                    asm.emit(enc::ldp_w_base(17, 12, 14, 8)); // len2, kind2
                    asm.emit(enc::ldr_uimm(15, 14, 0)); // ptr2
                    asm.emit(enc::and_w_imm_not4(12, 12));
                    asm.emit(enc::cmp_w_imm12(12, 2)); // ASCII or ASCII_RO
                    asm.emit_branch(BranchKind::Cond(Cond::Ne), BranchTarget::Cold(fb_id));

                    asm.emit(enc::cmp_w_reg(11, 17));
                    let br_len_neq = asm.here();
                    asm.emit(0);

                    asm.emit(enc::movz(12, 0, 0)); // i = 0
                    let lbl_wloop = asm.here();
                    asm.emit(enc::add_x_imm12(17, 12, 8));
                    asm.emit(enc::cmp_w_reg(17, 11));
                    let br_wloop_done = asm.here();
                    asm.emit(0);
                    asm.emit(enc::ldr_x_reg(14, 13, 12));
                    asm.emit(enc::ldr_x_reg(16, 15, 12));
                    asm.emit(enc::cmp_reg(14, 16));
                    let br_word_neq = asm.here();
                    asm.emit(0);
                    asm.emit(enc::mov_reg(12, 17));
                    asm.emit(enc::b_off(-((asm.here() - lbl_wloop) as i32)));

                    let lbl_tail = asm.here();
                    asm.code[br_wloop_done] =
                        enc::b_cond_off(Cond::Hi, (lbl_tail - br_wloop_done) as i32);
                    asm.emit(enc::cmp_w_reg(12, 11));
                    let br_eq_tail = asm.here();
                    asm.emit(0);
                    asm.emit(enc::ldrb_reg(14, 13, 12));
                    asm.emit(enc::ldrb_reg(16, 15, 12));
                    asm.emit(enc::cmp_w_reg(14, 16));
                    let br_byte_neq = asm.here();
                    asm.emit(0);
                    asm.emit(enc::add_w_imm12(12, 12, 1));
                    asm.emit(enc::b_off(-((asm.here() - lbl_tail) as i32)));

                    let lbl_done = asm.here();
                    asm.code[br_eq_fast] = enc::b_cond_off(Cond::Eq, (lbl_done - br_eq_fast) as i32);
                    asm.code[br_len_neq] = enc::b_cond_off(Cond::Ne, (lbl_done - br_len_neq) as i32);
                    asm.code[br_word_neq] =
                        enc::b_cond_off(Cond::Ne, (lbl_done - br_word_neq) as i32);
                    asm.code[br_eq_tail] = enc::b_cond_off(Cond::Eq, (lbl_done - br_eq_tail) as i32);
                    asm.code[br_byte_neq] =
                        enc::b_cond_off(Cond::Ne, (lbl_done - br_byte_neq) as i32);

                    if let Some((br_cond, br_target)) = branch_after {
                        asm.clear_mv_if_needed();
                        asm.emit_branch(BranchKind::Cond(br_cond), BranchTarget::Op(br_target));
                        skip_remaining = skip;
                    } else {
                        asm.emit_select_bool(arg_base, Cond::Eq);
                        asm.clear_mv_if_needed();
                    }
                } else if u32::from(kind) == host_op::CALL_BUILTIN
                    && argc == 2
                    && pushes == 1
                    && builtins.find_id != u32::MAX
                    && arg == u64::from(builtins.find_id)
                {
                    let fb_id = asm.push_cold(ColdStub::HostFallback {
                        kind: host_op::CALL_BUILTIN,
                        op_arg: arg,
                        arg0: None,
                        arg1: None,
                        arg_base_range: Some((arg_base, 2)),
                        dst_slot: Some(arg_base),
                        branch_after: None,
                        return_pc: next_pc,
                    });
                    let fallback_target = BranchTarget::Cold(fb_id);
                    let rk = asm.load_slot(arg_base, 8);
                    if rk != 8 {
                        asm.emit(enc::mov_reg(8, rk));
                    }
                    let rl = asm.load_slot(arg_base + 1, 9);
                    if rl != 9 {
                        asm.emit(enc::mov_reg(9, rl));
                    }
                    // Bail to host if HeapNumber ((key & 7) == 7) or SingleFloat ((key & 0xff) == 0x13).
                    asm.emit(enc::and_imm_0x7(15, 8));
                    asm.emit(enc::cmp_imm12(15, 7));
                    asm.emit_branch(BranchKind::Cond(Cond::Eq), fallback_target);
                    asm.emit(enc::and_imm_0xff(15, 8));
                    asm.emit(enc::cmp_imm12(15, 0x13));
                    asm.emit_branch(BranchKind::Cond(Cond::Eq), fallback_target);

                    asm.emit(enc::ldp_base(11, 12, 28, 0));
                    asm.emit(enc::ldp_base(13, 14, 28, 16));
                    asm.emit(enc::movz(5, 0, 0)); // step guard

                    asm.emit(enc::cmp_imm12(9, Value::NIL.0 as u16));
                    let br_ret_nil_init = asm.here();
                    asm.emit(0);

                    let loop_start = asm.here();
                    asm.emit(enc::and_imm_0xf(15, 9));
                    asm.emit(enc::cmp_imm12(15, 1)); // TAG_CONS; vectors/strings/improper fall back
                    asm.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
                    asm.emit(enc::cmp_imm12(5, 4095));
                    asm.emit_branch(BranchKind::Cond(Cond::Eq), fallback_target);

                    asm.emit_preloaded_cons_pair(6, 16, 9, fallback_target); // x6 = car, x16 = cdr
                    asm.emit(enc::cmp_reg(6, 8));
                    let br_match = asm.here();
                    asm.emit(0);

                    asm.emit(enc::mov_reg(9, 16));
                    asm.emit(enc::add_x_imm12(5, 5, 1));
                    asm.emit(enc::cmp_imm12(9, Value::NIL.0 as u16));
                    asm.emit(enc::b_cond_off(
                        Cond::Ne,
                        -((asm.here() - loop_start) as i32),
                    ));
                    let br_ret_nil_loop = asm.here();
                    asm.emit(0);

                    let match_lbl = asm.here();
                    asm.code[br_match] = enc::b_cond_off(Cond::Eq, (match_lbl - br_match) as i32);
                    let rd = asm.dst_reg(arg_base, 6);
                    if rd != 6 {
                        asm.emit(enc::mov_reg(rd, 6));
                    }
                    asm.finish_slot_write(arg_base, rd);
                    let br_done = asm.here();
                    asm.emit(0);

                    let ret_nil = asm.here();
                    asm.code[br_ret_nil_init] =
                        enc::b_cond_off(Cond::Eq, (ret_nil - br_ret_nil_init) as i32);
                    asm.code[br_ret_nil_loop] = enc::b_off((ret_nil - br_ret_nil_loop) as i32);
                    let rd_nil = asm.dst_reg(arg_base, 6);
                    asm.emit(enc::movz(rd_nil, Value::NIL.0 as u16, 0));
                    asm.finish_slot_write(arg_base, rd_nil);

                    let done = asm.here();
                    asm.code[br_done] = enc::b_off((done - br_done) as i32);
                    asm.clear_mv_if_needed();
                } else if u32::from(kind) == host_op::VALUES
                    && (2..=4).contains(&argc)
                    && pushes == 1
                {
                    let v1_reg = asm.load_slot(arg_base + 1, 10);
                    asm.emit(enc::str_uimm(v1_reg, 28, 224)); // ctx.mv_val1 = v1
                    if argc >= 3 {
                        let v2_reg = asm.load_slot(arg_base + 2, 10);
                        asm.emit(enc::str_uimm(v2_reg, 28, 296)); // ctx.mv_val2 = v2
                    }
                    if argc >= 4 {
                        let v3_reg = asm.load_slot(arg_base + 3, 10);
                        asm.emit(enc::str_uimm(v3_reg, 28, 304)); // ctx.mv_val3 = v3
                    }
                    asm.emit(enc::movz(11, u16::from(argc), 0));
                    asm.emit(enc::str_w_uimm(11, 28, 76)); // ctx.mv_active = argc
                } else if u32::from(kind) == host_op::BIND_MV_STASH
                    && argc == 1
                    && pushes == 1
                    && {
                        let mut n_slots: u64 = 1;
                        while n_slots < 4
                            && matches!(
                                program.ops.get(pc + n_slots as usize),
                                Some(JitOp::HostCall {
                                    kind: k2,
                                    argc: 0,
                                    pushes: 1,
                                    arg: a2,
                                }) if u32::from(*k2) == host_op::BIND_MV_SLOT && *a2 == n_slots
                            )
                            && !program
                                .ops
                                .iter()
                                .any(|op| op.branch_target() == Some((pc + n_slots as usize) as u32))
                        {
                            n_slots += 1;
                        }
                        n_slots >= 2
                    }
                {
                    let mut n_slots: usize = 1;
                    while n_slots < 4
                        && matches!(
                            program.ops.get(pc + n_slots),
                            Some(JitOp::HostCall {
                                kind: k2,
                                argc: 0,
                                pushes: 1,
                                arg: a2,
                            }) if u32::from(*k2) == host_op::BIND_MV_SLOT && *a2 == n_slots as u64
                        )
                        && !program
                            .ops
                            .iter()
                            .any(|op| op.branch_target() == Some((pc + n_slots) as u32))
                    {
                        n_slots += 1;
                    }
                    let slot_v0 = arg_base;
                    asm.emit(enc::ldr_w_uimm(9, 28, 76)); // w9 = ctx.mv_active
                    asm.emit(enc::cmp_w_imm12(9, 1));
                    let br_slow = asm.here();
                    asm.emit(0); // b.eq slow_path
                    // Fast path: mv_active is 0, 2, 3, or 4 (v_k = ctx.mv_val_k if mv_active > k else NIL)
                    asm.emit_mov_imm64(11, Value::NIL.0); // x11 = NIL
                    for k in 1..n_slots {
                        let ctx_off: u16 = match k {
                            1 => 224,
                            2 => 296,
                            _ => 304,
                        };
                        asm.emit(enc::ldr_uimm(10, 28, ctx_off));
                        asm.emit(enc::cmp_w_imm12(9, (k + 1) as u16));
                        asm.emit(enc::csel(10, 10, 11, Cond::Hs));
                        asm.store_slot(slot_v0 + k as u16, 10);
                    }
                    asm.emit(enc::str_w_uimm(31, 28, 76)); // ctx.mv_active = 0
                    let br_done = asm.here();
                    asm.emit(0); // b done
                    let lbl_slow = asm.here();
                    asm.code[br_slow] = enc::b_cond_off(Cond::Eq, (lbl_slow - br_slow) as i32);
                    asm.emit_host_call_raw(
                        host_op::BIND_MV_STASH,
                        0,
                        None,
                        None,
                        Some((slot_v0, 1)),
                    );
                    asm.store_slot(slot_v0, 0);
                    for k in 1..n_slots {
                        asm.emit_host_call_raw(
                            host_op::BIND_MV_SLOT,
                            k as u64,
                            None,
                            None,
                            Some((slot_v0 + k as u16, 0)),
                        );
                        asm.store_slot(slot_v0 + k as u16, 0);
                    }
                    let lbl_done = asm.here();
                    asm.code[br_done] = enc::b_off((lbl_done - br_done) as i32);
                    skip_remaining = n_slots - 1;
                } else {
                    asm.emit_host_call_raw(u32::from(kind), arg, None, None, Some((arg_base, argc)));
                    if pushes == 1 {
                        asm.store_slot(arg_base, 0);
                    }
                }
            }
            JitOp::ClearMV => {
                asm.emit(enc::str_w_uimm(31, 28, 76));
            }
            JitOp::BindMV1 => {
                let slot = d - 1;
                let fallback_target = asm.push_fallback(
                    host_op::BIND_MV_1,
                    FallbackArg::Slot(slot),
                    None,
                    slot,
                    next_pc,
                );
                asm.emit(enc::ldr_w_uimm(9, 28, 76));
                asm.emit(enc::cmp_w_imm12(9, 1));
                asm.emit_branch(BranchKind::Cond(Cond::Eq), fallback_target);
            }
            JitOp::SetCar => {
                asm.emit_set_cons_field(
                    d - 2,
                    d - 1,
                    0,
                    Arm64Assembler::is_known(cons_mask, d - 2),
                    next_pc,
                );
                asm.clear_mv_if_needed();
            }
            JitOp::SetCdr => {
                asm.emit_set_cons_field(
                    d - 2,
                    d - 1,
                    8,
                    Arm64Assembler::is_known(cons_mask, d - 2),
                    next_pc,
                );
                asm.clear_mv_if_needed();
            }
            JitOp::GetCellLocal(slot) => {
                let fb_id = asm.push_cold(ColdStub::HostFallback {
                    kind: host_op::GET_CELL,
                    op_arg: 0,
                    arg0: Some(FallbackArg::Slot(slot)),
                    arg1: None,
                    arg_base_range: None,
                    dst_slot: Some(d),
                    branch_after: None,
                    return_pc: next_pc,
                });
                asm.emit_lexical_cell_addr(slot, BranchTarget::Cold(fb_id));
                let rd = asm.dst_reg(d, 14);
                asm.emit(enc::ldr_uimm(rd, 12, 0));
                asm.finish_slot_write(d, rd);
                asm.clear_mv_if_needed();
            }
            JitOp::SetCellLocal(slot) => {
                let val_slot = d - 1;
                let fb_id = asm.push_cold(ColdStub::HostFallback {
                    kind: host_op::SET_CELL,
                    op_arg: 0,
                    arg0: Some(FallbackArg::Slot(val_slot)),
                    arg1: Some(FallbackArg::Slot(slot)),
                    arg_base_range: None,
                    dst_slot: Some(val_slot),
                    branch_after: None,
                    return_pc: next_pc,
                });
                asm.emit_lexical_cell_addr(slot, BranchTarget::Cold(fb_id));
                let r_val = asm.load_slot(val_slot, 14);
                asm.emit(enc::str_uimm(r_val, 12, 0));
                asm.clear_mv_if_needed();
            }
            JitOp::GetUpval(up_idx) => {
                let fb_id = asm.push_cold(ColdStub::HostFallback {
                    kind: host_op::GET_UPVAL,
                    op_arg: u64::from(up_idx),
                    arg0: None,
                    arg1: None,
                    arg_base_range: None,
                    dst_slot: Some(d),
                    branch_after: None,
                    return_pc: next_pc,
                });
                asm.emit(enc::ldr_w_uimm(15, 28, 152)); // lexical_cells_len
                asm.emit(enc::cmp_w_imm12(15, 0));
                asm.emit_branch(BranchKind::Cond(Cond::Eq), BranchTarget::Cold(fb_id));
                asm.emit(enc::ldr_uimm(13, 28, 192)); // cur_upvals_ptr
                asm.emit(enc::ldr_uimm(12, 28, 144)); // lexical_cells_ptr
                if up_idx < 1024 {
                    asm.emit(enc::ldr_w_uimm(10, 13, up_idx * 4)); // x10 = cell_id
                } else {
                    asm.emit(enc::movz(10, up_idx, 0));
                    asm.emit(enc::add_lsl(13, 13, 10, 2));
                    asm.emit(enc::ldr_w_uimm(10, 13, 0));
                }
                let rd = asm.dst_reg(d, 14);
                asm.emit(enc::ldr_x_reg_lsl3(rd, 12, 10));
                asm.finish_slot_write(d, rd);
                asm.clear_mv_if_needed();
            }
            JitOp::GetFlatUpval(up_idx) => {
                // Step A1 flat inline immutable capture: 2 instructions, 1 load, 0 indirection.
                asm.emit(enc::ldr_uimm(13, 28, 192)); // cur_upvals_ptr (as *const Value)
                let rd = asm.dst_reg(d, 14);
                if up_idx < 1024 {
                    asm.emit(enc::ldr_uimm(rd, 13, up_idx * 8));
                } else {
                    asm.emit(enc::movz(10, up_idx, 0));
                    asm.emit(enc::ldr_x_reg_lsl3(rd, 13, 10));
                }
                asm.finish_slot_write(d, rd);
                asm.clear_mv_if_needed();
            }
            JitOp::SetUpval(up_idx) => {
                let val_slot = d - 1;
                let fb_id = asm.push_cold(ColdStub::HostFallback {
                    kind: host_op::SET_UPVAL,
                    op_arg: u64::from(up_idx),
                    arg0: Some(FallbackArg::Slot(val_slot)),
                    arg1: None,
                    arg_base_range: None,
                    dst_slot: None,
                    branch_after: None,
                    return_pc: next_pc,
                });
                asm.emit(enc::ldr_w_uimm(15, 28, 152)); // lexical_cells_len
                asm.emit(enc::cmp_w_imm12(15, 0));
                asm.emit_branch(BranchKind::Cond(Cond::Eq), BranchTarget::Cold(fb_id));
                asm.emit(enc::ldr_uimm(13, 28, 192)); // cur_upvals_ptr
                asm.emit(enc::ldr_uimm(12, 28, 144)); // lexical_cells_ptr
                if up_idx < 1024 {
                    asm.emit(enc::ldr_w_uimm(10, 13, up_idx * 4)); // x10 = cell_id
                } else {
                    asm.emit(enc::movz(10, up_idx, 0));
                    asm.emit(enc::add_lsl(13, 13, 10, 2));
                    asm.emit(enc::ldr_w_uimm(10, 13, 0));
                }
                let r_val = asm.load_slot(val_slot, 14);
                asm.emit(enc::str_x_reg_lsl3(r_val, 12, 10));
                asm.clear_mv_if_needed();
            }
            JitOp::AddConstUpval { up_idx, imm } => {
                let followed_by_pop = pc + 1 < program.ops.len()
                    && !branch_targets[pc + 1]
                    && matches!(program.ops[pc + 1], JitOp::Pop);
                let ret_pc = if followed_by_pop {
                    skip_remaining = 1;
                    (pc + 2) as u32
                } else {
                    next_pc
                };
                let fb_id = asm.push_cold(ColdStub::HostFallback {
                    kind: host_op::FALLBACK_ADD_CONST_UPVAL,
                    op_arg: u64::from(up_idx),
                    arg0: Some(FallbackArg::Const(imm)),
                    arg1: None,
                    arg_base_range: None,
                    dst_slot: if followed_by_pop { None } else { Some(d) },
                    branch_after: None,
                    return_pc: ret_pc,
                });
                if let Some(n) = imm.as_fixnum()
                    && let raw = n << 3
                    && (-4095..=4095).contains(&raw)
                {
                    asm.emit_upval_cell_addr(up_idx, BranchTarget::Cold(fb_id));
                    asm.emit(enc::ldr_uimm(9, 12, 0));
                    asm.emit(enc::tst_imm7(9));
                    asm.emit_branch(BranchKind::Cond(Cond::Ne), BranchTarget::Cold(fb_id));
                    if raw >= 0 {
                        asm.emit(enc::adds_imm12(9, 9, raw as u16));
                    } else {
                        asm.emit(enc::subs_imm12(9, 9, (-raw) as u16));
                    }
                    asm.emit_branch(BranchKind::Cond(Cond::Vs), BranchTarget::Cold(fb_id));
                    asm.emit(enc::str_uimm(9, 12, 0));
                    if !followed_by_pop {
                        asm.store_slot(d, 9);
                    }
                    asm.clear_mv_if_needed();
                } else {
                    asm.emit_branch(BranchKind::UncondB, BranchTarget::Cold(fb_id));
                }
            }
            JitOp::Cons => {
                asm.emit_cons(d - 2, d - 1, d - 2, next_pc);
                asm.clear_mv_if_needed();
            }
            JitOp::Car => {
                asm.emit_cons_field(
                    d - 1,
                    0,
                    Arm64Assembler::is_known(non_nil_mask, d - 1),
                    Arm64Assembler::is_known(cons_mask, d - 1),
                    next_pc,
                );
                asm.clear_mv_if_needed();
            }
            JitOp::Cdr => {
                asm.emit_cons_field(
                    d - 1,
                    8,
                    Arm64Assembler::is_known(non_nil_mask, d - 1),
                    Arm64Assembler::is_known(cons_mask, d - 1),
                    next_pc,
                );
                asm.clear_mv_if_needed();
            }
            JitOp::Cadr => {
                asm.emit_cons_chain(
                    d - 1,
                    &[8, 0],
                    Arm64Assembler::is_known(non_nil_mask, d - 1),
                    Arm64Assembler::is_known(cons_mask, d - 1),
                    host_op::FALLBACK_CADR,
                    next_pc,
                );
                asm.clear_mv_if_needed();
            }
            JitOp::Caddr => {
                asm.emit_cons_chain(
                    d - 1,
                    &[8, 8, 0],
                    Arm64Assembler::is_known(non_nil_mask, d - 1),
                    Arm64Assembler::is_known(cons_mask, d - 1),
                    host_op::FALLBACK_CADDR,
                    next_pc,
                );
                asm.clear_mv_if_needed();
            }
            JitOp::Consp => {
                let r = asm.load_slot(d - 1, 9);
                asm.emit(enc::and_imm_0xf(15, r));
                asm.emit(enc::cmp_imm12(15, 1));
                if let Some((_, br_cond, br_target, skip)) =
                    peek_fused_bool_branch(program, &branch_targets, pc, Cond::Eq)
                {
                    asm.clear_mv_if_needed();
                    asm.emit_branch(BranchKind::Cond(br_cond), BranchTarget::Op(br_target));
                    skip_remaining = skip;
                } else {
                    asm.emit_select_bool(d - 1, Cond::Eq);
                    asm.clear_mv_if_needed();
                }
            }
            JitOp::Listp => {
                let r = asm.load_slot(d - 1, 9);
                asm.emit(enc::and_imm_0xf(15, r));
                asm.emit(enc::cmp_imm12(15, 1));
                asm.emit(enc::ccmp_imm5(r, 2, 4, Cond::Ne));
                if let Some((_, br_cond, br_target, skip)) =
                    peek_fused_bool_branch(program, &branch_targets, pc, Cond::Eq)
                {
                    asm.clear_mv_if_needed();
                    asm.emit_branch(BranchKind::Cond(br_cond), BranchTarget::Op(br_target));
                    skip_remaining = skip;
                } else {
                    asm.emit_select_bool(d - 1, Cond::Eq);
                    asm.clear_mv_if_needed();
                }
            }
            JitOp::Atom => {
                let r = asm.load_slot(d - 1, 9);
                asm.emit(enc::and_imm_0xf(15, r));
                asm.emit(enc::cmp_imm12(15, 1)); // TAG_CONS == 1
                if let Some((_, br_cond, br_target, skip)) =
                    peek_fused_bool_branch(program, &branch_targets, pc, Cond::Ne)
                {
                    asm.clear_mv_if_needed();
                    asm.emit_branch(BranchKind::Cond(br_cond), BranchTarget::Op(br_target));
                    skip_remaining = skip;
                } else {
                    asm.emit_select_bool(d - 1, Cond::Ne);
                    asm.clear_mv_if_needed();
                }
            }
            JitOp::Symbolp => {
                let r = asm.load_slot(d - 1, 9);
                asm.emit(enc::and_imm_0xf(15, r));
                asm.emit(enc::cmp_imm12(15, 2)); // TAG_SYMBOL == 2
                if let Some((_, br_cond, br_target, skip)) =
                    peek_fused_bool_branch(program, &branch_targets, pc, Cond::Eq)
                {
                    asm.clear_mv_if_needed();
                    asm.emit_branch(BranchKind::Cond(br_cond), BranchTarget::Op(br_target));
                    skip_remaining = skip;
                } else {
                    asm.emit_select_bool(d - 1, Cond::Eq);
                    asm.clear_mv_if_needed();
                }
            }
            JitOp::Functionp => {
                let r = asm.load_slot(d - 1, 9);
                asm.emit(enc::and_imm_0xf(15, r));
                asm.emit(enc::cmp_imm12(15, 5)); // TAG_FUNCTION == 5
                if let Some((_, br_cond, br_target, skip)) =
                    peek_fused_bool_branch(program, &branch_targets, pc, Cond::Eq)
                {
                    asm.clear_mv_if_needed();
                    asm.emit_branch(BranchKind::Cond(br_cond), BranchTarget::Op(br_target));
                    skip_remaining = skip;
                } else {
                    asm.emit_select_bool(d - 1, Cond::Eq);
                    asm.clear_mv_if_needed();
                }
            }
            JitOp::Characterp => {
                let r = asm.load_slot(d - 1, 9);
                asm.emit(enc::and_imm_0xff(15, r));
                asm.emit(enc::cmp_imm12(15, 0x03)); // IMM_CHAR | TAG_IMMEDIATE
                if let Some((_, br_cond, br_target, skip)) =
                    peek_fused_bool_branch(program, &branch_targets, pc, Cond::Eq)
                {
                    asm.clear_mv_if_needed();
                    asm.emit_branch(BranchKind::Cond(br_cond), BranchTarget::Op(br_target));
                    skip_remaining = skip;
                } else {
                    asm.emit_select_bool(d - 1, Cond::Eq);
                    asm.clear_mv_if_needed();
                }
            }
            JitOp::Stringp => {
                let r = asm.load_slot(d - 1, 9);
                asm.emit(enc::and_imm_0xff(15, r));
                asm.emit(enc::cmp_imm12(15, 0x23)); // IMM_SHORT_STR | TAG_IMMEDIATE
                let br_str_t = asm.here();
                asm.emit(0);
                asm.emit(enc::movz(14, 0xFFFF, 0));
                asm.emit(enc::and_reg(15, r, 14));
                asm.emit(enc::movz(14, 0x0104, 0)); // Vector subtype=1 | TAG_VECTOR
                asm.emit(enc::cmp_reg(15, 14));
                let lbl_str_done = asm.here();
                asm.code[br_str_t] = enc::b_cond_off(Cond::Eq, (lbl_str_done - br_str_t) as i32);
                if let Some((_, br_cond, br_target, skip)) =
                    peek_fused_bool_branch(program, &branch_targets, pc, Cond::Eq)
                {
                    asm.clear_mv_if_needed();
                    asm.emit_branch(BranchKind::Cond(br_cond), BranchTarget::Op(br_target));
                    skip_remaining = skip;
                } else {
                    asm.emit_select_bool(d - 1, Cond::Eq);
                    asm.clear_mv_if_needed();
                }
            }
            JitOp::Integerp => {
                let r = asm.load_slot(d - 1, 9);
                let fallback_target = asm.push_fallback(
                    host_op::FALLBACK_INTEGERP,
                    FallbackArg::Slot(d - 1),
                    None,
                    d - 1,
                    next_pc,
                );
                asm.emit(enc::and_imm_0xf(15, r));
                asm.emit(enc::cmp_imm12(15, 7)); // TAG_HEAP_NUM (bignum vs ratio/float)
                asm.emit_branch(BranchKind::Cond(Cond::Eq), fallback_target);
                asm.emit(enc::tst_imm7(r)); // Fixnum tag == 0
                asm.emit_select_bool(d - 1, Cond::Eq);
                asm.clear_mv_if_needed();
            }
            JitOp::Abs => {
                let r = asm.load_slot(d - 1, 9);
                let fallback_target = asm.push_fallback(
                    host_op::FALLBACK_ABS,
                    FallbackArg::Slot(d - 1),
                    None,
                    d - 1,
                    next_pc,
                );
                asm.emit(enc::tst_imm7(r));
                asm.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
                asm.emit(enc::cmp_imm12(r, 0));
                let br_nonneg = asm.here();
                asm.emit(0);
                asm.emit(enc::subs_reg(11, 31, r));
                asm.emit_branch(BranchKind::Cond(Cond::Vs), fallback_target);
                let rd = asm.dst_reg(d - 1, 12);
                asm.emit(enc::mov_reg(rd, 11));
                asm.finish_slot_write(d - 1, rd);
                let br_done = asm.here();
                asm.emit(0);
                let nonneg = asm.here();
                asm.code[br_nonneg] = enc::b_cond_off(Cond::Ge, (nonneg - br_nonneg) as i32);
                let rd2 = asm.dst_reg(d - 1, 12);
                if rd2 != r {
                    asm.emit(enc::mov_reg(rd2, r));
                }
                asm.finish_slot_write(d - 1, rd2);
                let done = asm.here();
                asm.code[br_done] = enc::b_off((done - br_done) as i32);
                asm.clear_mv_if_needed();
            }
            JitOp::Schar => {
                if pc + 2 < program.ops.len()
                    && !branch_targets[pc + 1]
                    && !branch_targets[pc + 2]
                    && matches!(program.ops[pc + 2], JitOp::CharEq2)
                    && let JitOp::Const(ch_val) = program.ops[pc + 1]
                    && (ch_val.0 & 0xff) == 0x03
                    && (ch_val.0 >> 8) <= 0xff
                {
                    let ch_byte = (ch_val.0 >> 8) as u8;
                    let branch_info =
                        peek_fused_bool_branch(program, &branch_targets, pc + 2, Cond::Eq);
                    let (branch_after, br_skip) = match branch_info {
                        Some((_is_truthy, br_cond, br_target, skip)) => {
                            (Some((br_cond, br_target)), skip)
                        }
                        None => (None, 0),
                    };
                    let ret_pc = (pc + 3 + br_skip) as u32;
                    let seq_slot = d - 2;
                    let idx_slot = d - 1;
                    let dst_slot = d - 2;
                    let ra = asm.load_slot(seq_slot, 9);
                    let rb = asm.load_slot(idx_slot, 10);
                    let fb_id = asm.push_cold(ColdStub::ScharEqConst {
                        seq_slot,
                        idx_slot,
                        ch_byte,
                        dst_slot,
                        branch_after,
                        return_pc: ret_pc,
                    });
                    let fallback_target = BranchTarget::Cold(fb_id);
                    let idx_known_fixnum = Arm64Assembler::is_known(fixnum_mask, idx_slot);
                    let use_hoisted = hoisted_schar_pcs.get(pc).copied().unwrap_or(false);
                    let br_done = if use_hoisted {
                        asm.emit(enc::cmp_imm12(26, 0));
                        asm.emit_branch(BranchKind::Cond(Cond::Eq), fallback_target);
                        if !idx_known_fixnum {
                            asm.emit(enc::tst_imm7(rb));
                            asm.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
                        }
                        asm.emit(enc::asr_imm(10, rb, 3));
                        asm.emit(enc::cmp_reg(10, 27));
                        asm.emit_branch(BranchKind::Cond(Cond::Hs), fallback_target);
                        asm.emit(enc::ldrb_reg(14, 26, 10));
                        asm.emit(enc::cmp_w_imm12(14, u16::from(ch_byte)));
                        if let Some((br_cond, br_target)) = branch_after {
                            asm.clear_mv_if_needed();
                            asm.emit_branch(
                                BranchKind::Cond(br_cond),
                                BranchTarget::Op(br_target),
                            );
                        } else {
                            asm.emit_select_bool(dst_slot, Cond::Eq);
                            asm.clear_mv_if_needed();
                        }
                        None
                    } else {
                        // Heap ASCII string fast path FIRST.
                        asm.emit(enc::and_imm_0xf(15, ra));
                        asm.emit(enc::cmp_imm12(15, 4)); // TAG_VECTOR
                        let br_not_vec = asm.here();
                        asm.emit(0);
                        asm.emit(enc::lsr_32(11, ra));
                        asm.emit(enc::ldr_uimm(14, 28, 88)); // ctx.vec_descs_ptr
                        asm.emit(enc::add_lsl(14, 14, 11, 4));
                        asm.emit(enc::ldp_w_base(11, 12, 14, 8)); // len, kind
                        asm.emit(enc::ldr_uimm(13, 14, 0)); // ptr
                        if !idx_known_fixnum {
                            asm.emit(enc::tst_imm7(rb));
                            asm.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
                        }
                        asm.emit(enc::asr_imm(10, rb, 3));
                        asm.emit(enc::cmp_reg(10, 11));
                        asm.emit_branch(BranchKind::Cond(Cond::Hs), fallback_target);
                        asm.emit(enc::and_w_imm_not4(15, 12));
                        asm.emit(enc::cmp_w_imm12(15, 2));
                        asm.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
                        asm.emit(enc::ldrb_reg(14, 13, 10));
                        asm.emit(enc::cmp_w_imm12(14, u16::from(ch_byte)));
                        let br_d = if let Some((br_cond, br_target)) = branch_after {
                            asm.clear_mv_if_needed();
                            asm.emit_branch(
                                BranchKind::Cond(br_cond),
                                BranchTarget::Op(br_target),
                            );
                            let b = asm.here();
                            asm.emit(0);
                            b
                        } else {
                            asm.emit_select_bool(dst_slot, Cond::Eq);
                            asm.clear_mv_if_needed();
                            let b = asm.here();
                            asm.emit(0);
                            b
                        };
                        // ShortStr inline fast path.
                        let chk_short = asm.here();
                        asm.code[br_not_vec] =
                            enc::b_cond_off(Cond::Ne, (chk_short - br_not_vec) as i32);
                        asm.emit(enc::and_imm_0xff(15, ra));
                        asm.emit(enc::cmp_imm12(15, 0x23));
                        asm.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
                        asm.emit(enc::tst_imm7(rb));
                        asm.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
                        asm.emit_mov_imm64(14, 0x8080_8080_8080_0000);
                        asm.emit(enc::tst_reg(ra, 14));
                        asm.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
                        asm.emit(enc::lsr_imm(11, ra, 8));
                        asm.emit(enc::and_imm_0xff(11, 11));
                        asm.emit(enc::cmp_imm12(11, 6));
                        asm.emit_branch(BranchKind::Cond(Cond::Hi), fallback_target);
                        asm.emit(enc::asr_imm(12, rb, 3));
                        asm.emit(enc::cmp_reg(12, 11));
                        asm.emit_branch(BranchKind::Cond(Cond::Hs), fallback_target);
                        asm.emit(enc::add_x_imm12(13, 12, 2));
                        asm.emit(enc::lsl_imm(13, 13, 3));
                        asm.emit(enc::lsrv(14, ra, 13));
                        asm.emit(enc::and_imm_0xff(14, 14));
                        asm.emit(enc::cmp_w_imm12(14, u16::from(ch_byte)));
                        if let Some((br_cond, br_target)) = branch_after {
                            asm.emit_branch(
                                BranchKind::Cond(br_cond),
                                BranchTarget::Op(br_target),
                            );
                        } else {
                            asm.emit_select_bool(dst_slot, Cond::Eq);
                        }
                        Some(br_d)
                    };
                    if let Some(br_d) = br_done {
                        let done = asm.here();
                        asm.code[br_d] = enc::b_off((done - br_d) as i32);
                    }
                    skip_remaining = 2 + br_skip;
                } else if pc + 2 < program.ops.len()
                    && !branch_targets[pc + 1]
                    && !branch_targets[pc + 2]
                    && matches!(program.ops[pc + 2], JitOp::CharEq2)
                    && let JitOp::GetFlatUpval(up_idx) = program.ops[pc + 1]
                {
                    let branch_info =
                        peek_fused_bool_branch(program, &branch_targets, pc + 2, Cond::Eq);
                    let (branch_after, br_skip) = match branch_info {
                        Some((_is_truthy, br_cond, br_target, skip)) => {
                            (Some((br_cond, br_target)), skip)
                        }
                        None => (None, 0),
                    };
                    let ret_pc = (pc + 3 + br_skip) as u32;
                    let seq_slot = d - 2;
                    let idx_slot = d - 1;
                    let dst_slot = d - 2;
                    let ra = asm.load_slot(seq_slot, 9);
                    let rb = asm.load_slot(idx_slot, 10);
                    let fb_id = asm.push_cold(ColdStub::ScharEqUpval {
                        seq_slot,
                        idx_slot,
                        up_idx,
                        dst_slot,
                        branch_after,
                        return_pc: ret_pc,
                    });
                    let fallback_target = BranchTarget::Cold(fb_id);
                    let idx_known_fixnum = Arm64Assembler::is_known(fixnum_mask, idx_slot);
                    // Load captured char upval into x15 and verify it is a Latin-1/ASCII char (<= 0xFF).
                    asm.emit(enc::ldr_uimm(13, 28, 192)); // cur_upvals_ptr
                    if up_idx < 1024 {
                        asm.emit(enc::ldr_uimm(15, 13, up_idx * 8));
                    } else {
                        asm.emit(enc::movz(11, up_idx, 0));
                        asm.emit(enc::ldr_x_reg_lsl3(15, 13, 11));
                    }
                    asm.emit(enc::and_imm_0xff(14, 15));
                    asm.emit(enc::cmp_imm12(14, 0x03));
                    asm.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
                    asm.emit(enc::lsr_imm(14, 15, 16));
                    asm.emit(enc::cmp_imm12(14, 0));
                    asm.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
                    asm.emit(enc::lsr_imm(15, 15, 8)); // w15 = target char byte
                    // Heap ASCII string fast path FIRST.
                    asm.emit(enc::and_imm_0xf(14, ra));
                    asm.emit(enc::cmp_imm12(14, 4)); // TAG_VECTOR
                    asm.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
                    asm.emit(enc::lsr_32(11, ra));
                    asm.emit(enc::ldr_uimm(14, 28, 88)); // ctx.vec_descs_ptr
                    asm.emit(enc::add_lsl(14, 14, 11, 4));
                    asm.emit(enc::ldp_w_base(11, 12, 14, 8)); // len, kind
                    asm.emit(enc::ldr_uimm(13, 14, 0)); // ptr
                    if !idx_known_fixnum {
                        asm.emit(enc::tst_imm7(rb));
                        asm.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
                    }
                    asm.emit(enc::asr_imm(10, rb, 3));
                    asm.emit(enc::cmp_reg(10, 11));
                    asm.emit_branch(BranchKind::Cond(Cond::Hs), fallback_target);
                    asm.emit(enc::and_w_imm_not4(14, 12));
                    asm.emit(enc::cmp_w_imm12(14, 2));
                    asm.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
                    asm.emit(enc::ldrb_reg(14, 13, 10));
                    asm.emit(enc::cmp_w_reg(14, 15));
                    if let Some((br_cond, br_target)) = branch_after {
                        asm.clear_mv_if_needed();
                        asm.emit_branch(
                            BranchKind::Cond(br_cond),
                            BranchTarget::Op(br_target),
                        );
                    } else {
                        asm.emit_select_bool(dst_slot, Cond::Eq);
                        asm.clear_mv_if_needed();
                    }
                    skip_remaining = 2 + br_skip;
                } else if pc + 1 < program.ops.len()
                    && !branch_targets[pc + 1]
                    && let JitOp::CharPred(pred) = program.ops[pc + 1]
                {
                    let (branch_after, br_skip) = if pc + 2 < program.ops.len()
                        && !branch_targets[pc + 2]
                    {
                        match program.ops[pc + 2] {
                            JitOp::JumpIfNil(t) => (Some(FallbackBranch::JumpIfFalse(t)), 1),
                            JitOp::JumpIfTruthy(t) => (Some(FallbackBranch::JumpIfTrue(t)), 1),
                            _ => (None, 0),
                        }
                    } else {
                        (None, 0)
                    };
                    let ret_pc = (pc + 2 + br_skip) as u32;
                    let seq_slot = d - 2;
                    let idx_slot = d - 1;
                    let dst_slot = d - 2;
                    let idx_known_fixnum = Arm64Assembler::is_known(fixnum_mask, idx_slot);
                    let ra = asm.load_slot(seq_slot, 9);
                    let rb = asm.load_slot(idx_slot, 10);
                    let fb_id = asm.push_cold(ColdStub::ScharPred {
                        seq_slot,
                        idx_slot,
                        pred,
                        dst_slot,
                        branch_after,
                        return_pc: ret_pc,
                    });
                    let fallback_target = BranchTarget::Cold(fb_id);
                    let use_hoisted = hoisted_schar_pcs.get(pc).copied().unwrap_or(false);
                    if use_hoisted {
                        asm.emit(enc::cmp_imm12(26, 0));
                        asm.emit_branch(BranchKind::Cond(Cond::Eq), fallback_target);
                        if !idx_known_fixnum {
                            asm.emit(enc::tst_imm7(rb));
                            asm.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
                        }
                        asm.emit(enc::asr_imm(10, rb, 3));
                        asm.emit(enc::cmp_reg(10, 27));
                        asm.emit_branch(BranchKind::Cond(Cond::Hs), fallback_target);
                        asm.emit(enc::ldrb_reg(11, 26, 10)); // raw ASCII byte (0..=127)
                    } else {
                        // Heap ASCII string fast path: pure ASCII bytes (0..=127), no char boxing,
                        // no char tag check, no ASCII <= 127 check, and zero internal branches.
                        asm.emit(enc::and_imm_0xf(15, ra));
                        asm.emit(enc::cmp_imm12(15, 4)); // TAG_VECTOR
                        asm.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
                        asm.emit(enc::lsr_32(11, ra));
                        asm.emit(enc::ldr_uimm(14, 28, 88)); // ctx.vec_descs_ptr
                        asm.emit(enc::add_lsl(14, 14, 11, 4));
                        asm.emit(enc::ldp_w_base(11, 12, 14, 8)); // len, kind
                        asm.emit(enc::ldr_uimm(13, 14, 0)); // ptr
                        if !idx_known_fixnum {
                            asm.emit(enc::tst_imm7(rb));
                            asm.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
                        }
                        asm.emit(enc::asr_imm(10, rb, 3));
                        asm.emit(enc::cmp_reg(10, 11));
                        asm.emit_branch(BranchKind::Cond(Cond::Hs), fallback_target);
                        asm.emit(enc::and_w_imm_not4(15, 12));
                        asm.emit(enc::cmp_w_imm12(15, 2));
                        asm.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
                        asm.emit(enc::ldrb_reg(11, 13, 10)); // raw ASCII byte (0..=127)
                    }
                    match pred {
                        CharPredKind::Digit => {
                            asm.emit(enc::subs_imm12(12, 11, 48));
                            asm.emit(enc::cmp_imm12(12, 9));
                            if let Some(br) = branch_after {
                                asm.clear_mv_if_needed();
                                match br {
                                    FallbackBranch::JumpIfFalse(t) => asm.emit_branch(
                                        BranchKind::Cond(Cond::Hi),
                                        BranchTarget::Op(t),
                                    ),
                                    FallbackBranch::JumpIfTrue(t) => asm.emit_branch(
                                        BranchKind::Cond(Cond::Ls),
                                        BranchTarget::Op(t),
                                    ),
                                }
                            } else {
                                asm.emit(enc::lsl_imm(12, 12, 3));
                                asm.emit(enc::movz(13, Value::NIL.0 as u16, 0));
                                let rd = asm.dst_reg(dst_slot, 12);
                                asm.emit(enc::csel(rd, 12, 13, Cond::Ls));
                                asm.finish_slot_write(dst_slot, rd);
                                asm.clear_mv_if_needed();
                            }
                        }
                        CharPredKind::Alpha | CharPredKind::Alphanumeric => {
                            if matches!(pred, CharPredKind::Alphanumeric) {
                                asm.emit(enc::movz(12, 0x03FF, 3));
                            }
                            asm.emit(enc::movz(13, 0xFFFE, 0));
                            asm.emit(enc::movk(13, 0x07FF, 1));
                            asm.emit(enc::movk(13, 0xFFFE, 2));
                            asm.emit(enc::movk(13, 0x07FF, 3));
                            asm.emit(enc::tst_imm_bit(11, 6));
                            let lo_reg = if matches!(pred, CharPredKind::Alphanumeric) {
                                12
                            } else {
                                31 // xzr
                            };
                            asm.emit(enc::csel(12, 13, lo_reg, Cond::Ne));
                            asm.emit(enc::lsrv(12, 12, 11));
                            asm.emit(enc::tst_imm1(12));
                            if let Some(br) = branch_after {
                                asm.clear_mv_if_needed();
                                match br {
                                    FallbackBranch::JumpIfFalse(t) => asm.emit_branch(
                                        BranchKind::Cond(Cond::Eq),
                                        BranchTarget::Op(t),
                                    ),
                                    FallbackBranch::JumpIfTrue(t) => asm.emit_branch(
                                        BranchKind::Cond(Cond::Ne),
                                        BranchTarget::Op(t),
                                    ),
                                }
                            } else {
                                asm.emit_select_bool(dst_slot, Cond::Ne);
                                asm.clear_mv_if_needed();
                            }
                        }
                    }
                    skip_remaining = 1 + br_skip;
                } else {
                    let idx_known_fixnum = Arm64Assembler::is_known(fixnum_mask, d - 1);
                    if hoisted_schar_pcs.get(pc).copied().unwrap_or(false) {
                        let rb = asm.load_slot(d - 1, 10);
                        let fallback_target = asm.push_fallback(
                            host_op::FALLBACK_SCHAR,
                            FallbackArg::Slot(d - 2),
                            Some(FallbackArg::Slot(d - 1)),
                            d - 2,
                            next_pc,
                        );
                        asm.emit(enc::cmp_imm12(26, 0));
                        asm.emit_branch(BranchKind::Cond(Cond::Eq), fallback_target);
                        if !idx_known_fixnum {
                            asm.emit(enc::tst_imm7(rb));
                            asm.emit_branch(BranchKind::Cond(Cond::Ne), fallback_target);
                        }
                        asm.emit(enc::asr_imm(10, rb, 3));
                        asm.emit(enc::cmp_reg(10, 27));
                        asm.emit_branch(BranchKind::Cond(Cond::Hs), fallback_target);
                        asm.emit(enc::ldrb_reg(14, 26, 10));
                        let rd = asm.dst_reg(d - 2, 14);
                        asm.emit(enc::lsl_imm(14, 14, 8));
                        asm.emit(enc::add_x_imm12(rd, 14, 0x03));
                        asm.finish_slot_write(d - 2, rd);
                    } else {
                        asm.emit_indexed_read(d - 2, d - 1, d - 2, false, idx_known_fixnum, next_pc);
                    }
                    asm.clear_mv_if_needed();
                }
            }
            JitOp::Aref => {
                let idx_known_fixnum = Arm64Assembler::is_known(fixnum_mask, d - 1);
                asm.emit_indexed_read(d - 2, d - 1, d - 2, true, idx_known_fixnum, next_pc);
                asm.clear_mv_if_needed();
            }
            JitOp::SetElem(elem_kind) => {
                let idx_known_fixnum = Arm64Assembler::is_known(fixnum_mask, d - 2);
                asm.emit_set_elem(d - 3, d - 2, d - 1, elem_kind, idx_known_fixnum, next_pc);
                asm.clear_mv_if_needed();
            }
            JitOp::InstanceSlotGet(slot_idx) => {
                asm.emit_instance_slot_get(d - 1, slot_idx);
                asm.clear_mv_if_needed();
            }
            JitOp::ClosSlotRead {
                slot_idx,
                expected_cid0,
                expected_cid1,
                sym_raw,
            } => {
                let miss_cold = asm.push_cold(ColdStub::HostFallback {
                    kind: host_op::CALL_GLOBAL,
                    op_arg: u64::from(sym_raw),
                    arg0: None,
                    arg1: None,
                    arg_base_range: Some((d - 1, 1)),
                    dst_slot: Some(d - 1),
                    branch_after: None,
                    return_pc: next_pc,
                });
                let ra = asm.load_slot(d - 1, 9);
                asm.emit(enc::mov_w_reg(10, ra));
                asm.emit_mov_imm64(11, (u64::from(expected_cid0) << 8) | 0x06);
                asm.emit(enc::cmp_reg(10, 11));
                if expected_cid1 == u32::MAX {
                    asm.emit_branch(BranchKind::Cond(Cond::Ne), BranchTarget::Cold(miss_cold));
                } else {
                    let br_hit = asm.here();
                    asm.emit(0);
                    asm.emit_mov_imm64(11, (u64::from(expected_cid1) << 8) | 0x06);
                    asm.emit(enc::cmp_reg(10, 11));
                    asm.emit_branch(BranchKind::Cond(Cond::Ne), BranchTarget::Cold(miss_cold));
                    let hit_lbl = asm.here();
                    asm.code[br_hit] = enc::b_cond_off(Cond::Eq, (hit_lbl - br_hit) as i32);
                }
                asm.emit(enc::lsr_32(11, ra));
                asm.emit(enc::ldr_w_uimm(12, 28, 104)); // ctx.inst_descs_len
                asm.emit(enc::cmp_w_reg(11, 12));
                asm.emit_branch(BranchKind::Cond(Cond::Hs), BranchTarget::Cold(miss_cold));
                asm.emit(enc::ldr_uimm(14, 28, 96)); // ctx.inst_descs_ptr
                asm.emit(enc::add_lsl(14, 14, 11, 4));
                asm.emit(enc::ldp_base(12, 13, 14, 0)); // x12 = ptr, x13 = len
                if slot_idx < 4096 {
                    asm.emit(enc::cmp_imm12(13, slot_idx));
                } else {
                    asm.emit_mov_imm64(14, u64::from(slot_idx));
                    asm.emit(enc::cmp_reg(13, 14));
                }
                asm.emit_branch(BranchKind::Cond(Cond::Ls), BranchTarget::Cold(miss_cold));
                if slot_idx < 4096 {
                    asm.emit(enc::ldr_uimm(15, 12, slot_idx * 8));
                } else {
                    asm.emit_mov_imm64(14, u64::from(slot_idx));
                    asm.emit(enc::ldr_x_reg_lsl3(15, 12, 14));
                }
                asm.emit(enc::cmp_imm12(15, Value::UNBOUND.0 as u16));
                asm.emit_branch(BranchKind::Cond(Cond::Eq), BranchTarget::Cold(miss_cold));
                asm.store_slot(d - 1, 15);
                asm.clear_mv_if_needed();
            }
            JitOp::InstanceSlotSet {
                slot_idx,
                expected_cid,
                slot_sym_raw,
            } => {
                asm.emit_instance_slot_set(
                    d - 2,
                    d - 1,
                    d - 2,
                    slot_idx,
                    expected_cid,
                    slot_sym_raw,
                    next_pc,
                );
                asm.clear_mv_if_needed();
            }
            JitOp::InstanceOfP(expected_cid) => {
                asm.emit_instance_of_p(d - 1, expected_cid, next_pc);
                asm.clear_mv_if_needed();
            }
            JitOp::Nth => {
                asm.emit_nth(d - 2, d - 1, d - 2, next_pc);
                asm.clear_mv_if_needed();
            }
            JitOp::Last1 => {
                asm.emit_last1(d - 1, next_pc);
                asm.clear_mv_if_needed();
            }
            JitOp::Assoc => {
                let cdr_only = pc + 1 < program.ops.len()
                    && !branch_targets[pc + 1]
                    && matches!(program.ops[pc + 1], JitOp::Cdr);
                let imm_key = pc >= 2
                    && !branch_targets[pc]
                    && !branch_targets[pc - 1]
                    && (matches!(program.ops[pc - 2], JitOp::Nil | JitOp::True)
                        || matches!(
                            program.ops[pc - 2],
                            JitOp::Const(v) if (v.0 & 7) != 7 && (v.0 & 0xff) != 0x13
                        ));
                let ret_pc = if cdr_only { (pc + 2) as u32 } else { next_pc };
                asm.emit_assoc(d - 2, d - 1, d - 2, ret_pc, cdr_only, imm_key);
                asm.clear_mv_if_needed();
                if cdr_only {
                    skip_remaining = 1;
                }
            }
            JitOp::RassocEqP => {
                skip_remaining = emit_bin_eq_with_fallback(
                    &mut asm,
                    program,
                    &branch_targets,
                    pc,
                    d,
                    host_op::FALLBACK_RASSOC_EQ_P,
                    |asm, fb_target| asm.emit_rassoc_eq_p_flags(d - 2, d - 1, fb_target),
                );
            }
            JitOp::Member2 => {
                asm.emit_member2(d - 2, d - 1, d - 2, next_pc);
                asm.clear_mv_if_needed();
            }
            JitOp::GetGlobal(sym_raw) => {
                let fb_id = asm.push_cold(ColdStub::HostFallback {
                    kind: host_op::GET_GLOBAL,
                    op_arg: u64::from(sym_raw),
                    arg0: None,
                    arg1: None,
                    arg_base_range: None,
                    dst_slot: Some(d),
                    branch_after: None,
                    return_pc: next_pc,
                });
                let skip_for_hoisted = pc + 2 < program.ops.len()
                    && hoisted_schar_pcs.get(pc + 2).copied().unwrap_or(false)
                    && !branch_targets[pc + 1]
                    && !branch_targets[pc + 2];
                let br_skip = if skip_for_hoisted {
                    asm.emit(enc::cmp_imm12(26, 0));
                    let b = asm.here();
                    asm.emit(0);
                    Some(b)
                } else {
                    None
                };
                asm.emit_mov_imm64(9, u64::from(sym_raw));
                asm.emit(enc::ldr_uimm(11, 28, 344)); // sym_values_ptr (SoA)
                asm.emit(enc::add_lsl(11, 11, 9, 3)); // &sym_values[sym_raw] (8 bytes each)
                let rd = asm.dst_reg(d, 14);
                asm.emit(enc::ldr_uimm(rd, 11, 0)); // sym_values[sym_raw]
                asm.emit(enc::cmp_imm12(rd, Value::UNBOUND.0 as u16));
                asm.emit_branch(BranchKind::Cond(Cond::Eq), BranchTarget::Cold(fb_id));
                asm.store_slot(d, rd);
                if let Some(b) = br_skip {
                    let lbl_skip = asm.here();
                    asm.code[b] = enc::b_cond_off(Cond::Ne, (lbl_skip - b) as i32);
                }
            }
            JitOp::SetGlobal(sym_raw) => {
                let val_slot = d - 1;
                asm.emit_mov_imm64(9, u64::from(sym_raw));
                asm.emit(enc::ldr_uimm(11, 28, 344)); // sym_values_ptr (SoA)
                asm.emit(enc::add_lsl(11, 11, 9, 3)); // &sym_values[sym_raw]
                let val_reg = asm.load_slot(val_slot, 14);
                asm.emit(enc::str_uimm(val_reg, 11, 0));
            }
            JitOp::BindDynamic(sym_raw) => {
                let val_slot = d - 1;
                let fb_id = asm.push_cold(ColdStub::HostFallback {
                    kind: host_op::BIND_DYNAMIC,
                    op_arg: u64::from(sym_raw),
                    arg0: Some(FallbackArg::Slot(val_slot)),
                    arg1: None,
                    arg_base_range: None,
                    dst_slot: None,
                    branch_after: None,
                    return_pc: next_pc,
                });
                asm.emit(enc::ldr_w_uimm(14, 28, 256)); // w14 = dyn_saves_len
                asm.emit(enc::ldr_w_uimm(15, 28, 260)); // w15 = dyn_saves_cap
                asm.emit(enc::cmp_w_reg(14, 15));
                asm.emit_branch(BranchKind::Cond(Cond::Hs), BranchTarget::Cold(fb_id));
                asm.emit_mov_imm64(9, u64::from(sym_raw));
                asm.emit(enc::ldr_uimm(11, 28, 344)); // sym_values_ptr (SoA)
                asm.emit(enc::add_lsl(11, 11, 9, 3)); // &sym_values[sym_raw]
                asm.emit(enc::ldr_uimm(12, 11, 0)); // old_val
                asm.emit(enc::ldr_uimm(13, 28, 248)); // dyn_saves_ptr
                asm.emit(enc::add_lsl(13, 13, 14, 4)); // &dyn_saves[len] (16 bytes each)
                asm.emit(enc::stp_base(9, 12, 13, 0)); // save.{sym, val} = (sym_raw, old_val)
                asm.emit(enc::add_w_imm12(14, 14, 1));
                asm.emit(enc::str_w_uimm(14, 28, 256)); // dyn_saves_len += 1
                let val_reg = asm.load_slot(val_slot, 15);
                asm.emit(enc::str_uimm(val_reg, 11, 0)); // sym_values[sym_raw] = new_val
            }
            JitOp::UnbindDynamic(n) => {
                if n > 0 {
                    let fb_id = asm.push_cold(ColdStub::HostFallback {
                        kind: host_op::UNBIND_DYNAMIC,
                        op_arg: u64::from(n),
                        arg0: None,
                        arg1: None,
                        arg_base_range: None,
                        dst_slot: None,
                        branch_after: None,
                        return_pc: next_pc,
                    });
                    asm.emit(enc::ldr_w_uimm(14, 28, 256)); // w14 = dyn_saves_len
                    asm.emit(enc::cmp_w_imm12(14, n));
                    asm.emit_branch(BranchKind::Cond(Cond::Lo), BranchTarget::Cold(fb_id));
                    asm.emit(enc::ldr_uimm(13, 28, 248)); // x13 = dyn_saves_ptr
                    asm.emit(enc::ldr_uimm(11, 28, 344)); // x11 = sym_values_ptr (SoA)
                    for _ in 0..n {
                        asm.emit(enc::sub_w_imm12(14, 14, 1));
                        asm.emit(enc::add_lsl(15, 13, 14, 4)); // &dyn_saves[len]
                        asm.emit(enc::ldp_base(9, 12, 15, 0)); // (sym, old_val)
                        asm.emit(enc::add_lsl(10, 11, 9, 3)); // &sym_values[sym]
                        asm.emit(enc::str_uimm(12, 10, 0)); // sym_values[sym] = old_val
                    }
                    asm.emit(enc::str_w_uimm(14, 28, 256)); // dyn_saves_len -= n
                }
            }
            JitOp::Length => {
                asm.emit_length(d - 1, next_pc);
                asm.clear_mv_if_needed();
            }
            JitOp::FillPointer => {
                asm.emit_fill_pointer(d - 1, next_pc);
                asm.clear_mv_if_needed();
            }
            JitOp::CharCase { up } => {
                asm.emit_char_case(d - 1, d - 1, up, next_pc);
                asm.clear_mv_if_needed();
            }
            JitOp::CharPred(pred) => {
                asm.emit_char_pred(d - 1, d - 1, pred, next_pc);
                asm.clear_mv_if_needed();
            }
            JitOp::Position2 => {
                asm.emit_position2(d - 2, d - 1, d - 2, next_pc);
                asm.clear_mv_if_needed();
            }
            JitOp::Subseq { has_end } => {
                if has_end {
                    asm.emit_subseq(d - 3, d - 2, Some(d - 1), d - 3, next_pc);
                } else {
                    asm.emit_subseq(d - 2, d - 1, None, d - 2, next_pc);
                }
                asm.clear_mv_if_needed();
            }
            JitOp::Nreverse => {
                asm.emit_nreverse(d - 1, next_pc);
                asm.clear_mv_if_needed();
            }
            JitOp::TrimLocals(keep) => {
                asm.move_slot_to_slot(d - 1, keep);
            }
            JitOp::Return => {
                asm.move_slot_to_reg(d - 1, 0);
                asm.emit_branch(BranchKind::UncondB, BranchTarget::Epilogue);
            }
        }
    }

    // 3.5. Emit out-of-line cold slow paths (NIL/Old-Gen cons, float/bignum/host fallback).
    let mut cold_offsets = Vec::with_capacity(asm.colds.len());
    let colds = std::mem::take(&mut asm.colds);
    for stub in colds {
        cold_offsets.push(asm.here());
        asm.emit_cold_stub(stub);
    }

    // 4. Shared deopt & epilogue blocks.
    let deopt_offset = asm.here();
    asm.emit(enc::movz(0, Value::UNBOUND.0 as u16, 0));

    let epilogue_offset = asm.here();
    for p in 0..d_save_pairs {
        let d1 = 8 + (p * 2) as u8;
        let d2 = d1 + 1;
        asm.emit(enc::ldp_d_sp(d1, d2, d_save_base + p * 16));
    }
    for p in 0..save_pairs {
        let r1 = 19 + (p * 2) as u8;
        let r2 = r1 + 1;
        asm.emit(enc::ldp_sp(r1, r2, 16 + p * 16));
    }
    asm.emit(enc::ldp_base(29, 30, 31, 0));
    asm.emit(enc::add_x_imm12(31, 31, frame_bytes as u16));
    asm.emit(enc::ret());

    // 4b. Emit 8-byte-aligned PC-relative f64 literal pool after epilogue (SBCL insts.lisp style).
    if !asm.f64_literals.is_empty() {
        if asm.code.len() & 1 == 1 {
            asm.emit(enc::nop());
        }
        let lit_base = asm.here();
        let lits = asm.f64_literals.clone();
        for bits in lits {
            asm.emit(bits as u32);
            asm.emit((bits >> 32) as u32);
        }
        for &(word_idx, d_reg, lit_idx) in &asm.f64_lit_patches {
            let target_word = lit_base + lit_idx * 2;
            let diff = isize::try_from(target_word).ok()? - isize::try_from(word_idx).ok()?;
            if !(-(1 << 18)..(1 << 18)).contains(&diff) {
                return None;
            }
            asm.code[word_idx] = enc::ldr_d_literal(d_reg, diff as i32);
        }
        for &(word_idx, x_reg, lit_idx) in &asm.x64_lit_patches {
            let target_word = lit_base + lit_idx * 2;
            let diff = isize::try_from(target_word).ok()? - isize::try_from(word_idx).ok()?;
            if !(-(1 << 18)..(1 << 18)).contains(&diff) {
                return None;
            }
            asm.code[word_idx] = enc::ldr_x_literal(x_reg, diff as i32);
        }
    }

    // 5. Patch all branch offsets cleanly.
    for patch in &asm.patches {
        let target_word = match patch.target {
            BranchTarget::Op(t) => *op_offsets.get(t as usize)?,
            BranchTarget::Cold(id) => *cold_offsets.get(id)?,
            BranchTarget::Word(w) => w,
            BranchTarget::InternalLoop => internal_loop,
            BranchTarget::InternalEntry => internal_entry,
            BranchTarget::Deopt => deopt_offset,
            BranchTarget::Epilogue => epilogue_offset,
        };
        let diff = isize::try_from(target_word).ok()? - isize::try_from(patch.word_idx).ok()?;
        let word = match patch.kind {
            BranchKind::UncondB => {
                if !(-(1 << 25)..(1 << 25)).contains(&diff) {
                    return None;
                }
                enc::b_off(diff as i32)
            }
            BranchKind::CallBL => {
                if !(-(1 << 25)..(1 << 25)).contains(&diff) {
                    return None;
                }
                enc::bl_off(diff as i32)
            }
            BranchKind::Cond(cond) => {
                if !(-(1 << 18)..(1 << 18)).contains(&diff) {
                    return None;
                }
                enc::b_cond_off(cond, diff as i32)
            }
            BranchKind::Tbz { rt, bit } => {
                if !(-(1 << 13)..(1 << 13)).contains(&diff) {
                    return None;
                }
                enc::tbz(rt, bit, diff as i32)
            }
            BranchKind::Tbnz { rt, bit } => {
                if !(-(1 << 13)..(1 << 13)).contains(&diff) {
                    return None;
                }
                enc::tbnz(rt, bit, diff as i32)
            }
        };
        asm.code[patch.word_idx] = word;
    }

    alloc_and_seal_jit(min_arity, program.arity, internal_entry, &asm.code)
}

unsafe fn build_jit_code(
    ptr: *mut c_void,
    alloc_len: usize,
    min_arity: u16,
    max_arity: u16,
    internal_entry_word: usize,
    code_bytes: usize,
) -> Option<Arc<JitCode>> {
    // SAFETY: Caller sealed `ptr..ptr+alloc_len` as executable and flushed i-cache.
    unsafe {
        let entry: unsafe extern "C" fn(*const u64, *mut JitRuntimeCtx) -> u64 =
            std::mem::transmute(ptr);
        let internal_entry = if max_arity <= 8 {
            ptr.cast::<u32>().add(internal_entry_word) as usize
        } else {
            0
        };
        Some(Arc::new(JitCode {
            ptr,
            len: alloc_len,
            min_arity,
            max_arity,
            entry,
            internal_entry,
            code_bytes,
        }))
    }
}

#[cfg(target_os = "macos")]
fn alloc_and_seal_jit(
    min_arity: u16,
    max_arity: u16,
    internal_entry_word: usize,
    words: &[u32],
) -> Option<Arc<JitCode>> {
    const PROT_READ: i32 = 1;
    const PROT_WRITE: i32 = 2;
    const PROT_EXEC: i32 = 4;
    const MAP_PRIVATE: i32 = 0x0002;
    const MAP_ANON: i32 = 0x1000;
    const MAP_JIT: i32 = 0x0800;

    unsafe extern "C" {
        fn mmap(
            addr: *mut c_void,
            len: usize,
            prot: i32,
            flags: i32,
            fd: i32,
            off: i64,
        ) -> *mut c_void;
        fn pthread_jit_write_protect_np(enabled: i32);
        fn sys_icache_invalidate(start: *mut c_void, len: usize);
    }

    let code_bytes = std::mem::size_of_val(words);
    let alloc_len = code_bytes.max(16384).next_multiple_of(16384);

    // SAFETY: Anonymous MAP_JIT allocation owns its page range; Drop unmaps via munmap_jit.
    let ptr = unsafe {
        mmap(
            std::ptr::null_mut(),
            alloc_len,
            PROT_READ | PROT_WRITE | PROT_EXEC,
            MAP_PRIVATE | MAP_ANON | MAP_JIT,
            -1,
            0,
        )
    };
    if ptr.is_null() || ptr == usize::MAX as *mut c_void {
        return None;
    }

    unsafe {
        pthread_jit_write_protect_np(0);
        std::ptr::copy_nonoverlapping(words.as_ptr(), ptr.cast::<u32>(), words.len());
        pthread_jit_write_protect_np(1);
        sys_icache_invalidate(ptr, code_bytes);
        build_jit_code(
            ptr,
            alloc_len,
            min_arity,
            max_arity,
            internal_entry_word,
            code_bytes,
        )
    }
}

#[cfg(not(target_os = "macos"))]
fn alloc_and_seal_jit(
    min_arity: u16,
    max_arity: u16,
    internal_entry_word: usize,
    words: &[u32],
) -> Option<Arc<JitCode>> {
    const PROT_READ: i32 = 1;
    const PROT_WRITE: i32 = 2;
    const PROT_EXEC: i32 = 4;
    const MAP_PRIVATE: i32 = 0x0002;
    const MAP_ANON: i32 = 0x0020;

    unsafe extern "C" {
        fn mmap(
            addr: *mut c_void,
            len: usize,
            prot: i32,
            flags: i32,
            fd: i32,
            off: i64,
        ) -> *mut c_void;
        fn mprotect(addr: *mut c_void, len: usize, prot: i32) -> i32;
        fn munmap(addr: *mut c_void, len: usize) -> i32;
        fn __clear_cache(start: *mut c_void, end: *mut c_void);
    }

    let code_bytes = std::mem::size_of_val(words);
    let alloc_len = code_bytes.max(65536).next_multiple_of(65536);

    let ptr = unsafe {
        mmap(
            std::ptr::null_mut(),
            alloc_len,
            PROT_READ | PROT_WRITE,
            MAP_PRIVATE | MAP_ANON,
            -1,
            0,
        )
    };
    if ptr.is_null() || ptr == usize::MAX as *mut c_void {
        return None;
    }

    unsafe {
        std::ptr::copy_nonoverlapping(words.as_ptr(), ptr.cast::<u32>(), words.len());
        if mprotect(ptr, alloc_len, PROT_READ | PROT_EXEC) != 0 {
            let _ = munmap(ptr, alloc_len);
            return None;
        }
        __clear_cache(ptr, ptr.cast::<u8>().add(code_bytes).cast::<c_void>());
        build_jit_code(
            ptr,
            alloc_len,
            min_arity,
            max_arity,
            internal_entry_word,
            code_bytes,
        )
    }
}

pub(crate) unsafe fn munmap_jit(ptr: *mut c_void, len: usize) {
    unsafe extern "C" {
        fn munmap(addr: *mut c_void, len: usize) -> i32;
    }
    unsafe {
        let _ = munmap(ptr, len);
    }
}

#[cfg(test)]
mod enc_tests {
    use super::{Cond, enc};

    #[test]
    fn arm64_sbcl_inspired_encodings_match_isa() {
        // FNEG D0, D10 -> 0x1E61_4140
        assert_eq!(enc::fneg_d(0, 10), 0x1e61_4140);
        // FCSEL D1, D1, D2, NE (cond=1) -> 0x1E62_1C21 (matches SBCL disassembly!)
        assert_eq!(enc::fcsel_d(1, 1, 2, Cond::Ne), 0x1e62_1c21);
        // FMOV D0, XZR -> 0x9E67_03E0
        assert_eq!(enc::fmov_d_from_x(0, 31), 0x9e67_03e0);
        // FMOV D0, #1.0 -> imm8 = 0x70, insn = 0x1E6E_1000
        assert_eq!(enc::encode_fp_imm8(1.0), Some(0x70));
        assert_eq!(enc::fmov_d_imm8(0, 0x70), 0x1e6e_1000);
        assert_eq!(enc::encode_fp_imm8(-1.0), Some(0xf0));
        assert_eq!(enc::encode_fp_imm8(2.0), Some(0x00));
        assert_eq!(enc::encode_fp_imm8(0.5), Some(0x60));
        assert_eq!(enc::encode_fp_imm8(0.125), Some(0x40));
        assert_eq!(enc::encode_fp_imm8(0.0), None);
        assert_eq!(enc::encode_fp_imm8(0.000_125), None);
        // TST Xn, #(1 << 4) matches tst_imm16(Xn) bit-for-bit
        for rn in 0..31 {
            assert_eq!(enc::tst_imm_bit(rn, 4), enc::tst_imm16(rn));
        }
        // TST X19, #8 (fixnum 1 = 1 << 3)
        assert_eq!(enc::tst_imm_bit(19, 3), 0xf27d_027f);
        // TBZ X9, #4, +3 -> b5=0, op=0, b40=4, imm14=3, rt=9
        assert_eq!(enc::tbz(9, 4, 3), 0x3620_0069);
        // TBNZ X9, #35, -2 -> b5=1, op=1, b40=3, imm14=0x3ffe, rt=9
        assert_eq!(enc::tbnz(9, 35, -2), 0xb71f_ffc9);
        // CBZ / CBNZ
        assert_eq!(enc::cbz(0, 4), 0xb400_0080);
        assert_eq!(enc::cbnz(1, -1), 0xb5ff_ffe1);
        // LDR D1, [PC, +8] (word_diff = +2)
        assert_eq!(enc::ldr_d_literal(1, 2), 0x5c00_0041);
    }
}
