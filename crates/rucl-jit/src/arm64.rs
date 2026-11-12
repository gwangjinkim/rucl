use crate::native::{JitCmp, JitCode, JitOp, JitProgram, JitRuntimeCtx, VerifiedLayout};
use rucl_core::Value;
use std::ffi::c_void;
use std::sync::Arc;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[repr(u8)]
enum Cond {
    Eq = 0x0,
    Ne = 0x1,
    Hs = 0x2,
    Mi = 0x4,
    Vs = 0x6,
    Ls = 0x9,
    Ge = 0xA,
    Lt = 0xB,
    Gt = 0xC,
    Le = 0xD,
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
}

#[derive(Copy, Clone, Debug)]
enum FloatRhs {
    Slot(u16),
    Const(u32),
}

#[derive(Copy, Clone, Debug)]
enum FloatBinKind {
    Arith(FloatArithOp),
    Cmp(JitCmp),
    BranchNotCmp { cmp: JitCmp, fail_target: u32 },
    BranchCmpDirect { cmp: JitCmp, true_target: u32 },
}

#[derive(Copy, Clone, Debug)]
enum ColdStub {
    ConsNilOrOld {
        val_slot: u16,
        field_byte_off: u16,
        skip_nil_check: bool,
        return_pc: u32,
    },
    ConsOldOnly {
        val_slot: u16,
        field_byte_off: u16,
        return_pc: u32,
    },
    FloatBin {
        kind: FloatBinKind,
        dst_slot: u16,
        lhs_slot: u16,
        rhs: FloatRhs,
        return_pc: u32,
    },
}

#[derive(Copy, Clone, Debug)]
enum BranchKind {
    UncondB,
    CallBL,
    Cond(Cond),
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
    pub fn tst_imm7(rn: u8) -> u32 {
        // ANDS XZR, Rn, #0x7 (N=1, immr=0, imms=2)
        0xf240_081f | (u32::from(rn) << 5)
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
    pub fn asr_imm(rd: u8, rn: u8, shift: u8) -> u32 {
        // SBFM Xd, Xn, #shift, #63
        0x9340_fc00 | (u32::from(shift & 63) << 16) | (u32::from(rn) << 5) | u32::from(rd)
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
    pub fn fcmp_s(sn: u8, sm: u8) -> u32 {
        0x1e20_2000 | (u32::from(sm) << 16) | (u32::from(sn) << 5)
    }

    #[inline]
    pub fn tst_imm16(rn: u8) -> u32 {
        0xf27c_001f | (u32::from(rn) << 5)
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
    pub fn blr_reg(rn: u8) -> u32 {
        0xd63f_0000 | (u32::from(rn) << 5)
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
}

struct Arm64Assembler {
    code: Vec<u32>,
    patches: Vec<BranchPatch>,
    colds: Vec<ColdStub>,
    spill_base: u16,
}

impl Arm64Assembler {
    fn new(spill_base: u16) -> Self {
        Self {
            code: Vec::with_capacity(128),
            patches: Vec::with_capacity(32),
            colds: Vec::with_capacity(16),
            spill_base,
        }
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
        self.spill_base + (slot - 9) * 8
    }

    #[inline]
    const fn slot_reg(slot: u16) -> Option<u8> {
        // Reserve x28 across all frames for `ctx: *mut JitRuntimeCtx`; slots 0..9 sit in x19..x27.
        if slot < 9 {
            Some(19 + slot as u8)
        } else {
            None
        }
    }

    fn load_slot(&mut self, slot: u16, scratch: u8) -> u8 {
        if let Some(r) = Self::slot_reg(slot) {
            r
        } else {
            self.emit(enc::ldr_uimm(scratch, 31, self.spill_offset(slot)));
            scratch
        }
    }

    #[inline]
    const fn dst_reg(slot: u16, scratch: u8) -> u8 {
        if let Some(r) = Self::slot_reg(slot) {
            r
        } else {
            scratch
        }
    }

    fn store_slot(&mut self, slot: u16, src_reg: u8) {
        if let Some(r) = Self::slot_reg(slot) {
            if r != src_reg {
                self.emit(enc::mov_reg(r, src_reg));
            }
        } else {
            self.emit(enc::str_uimm(src_reg, 31, self.spill_offset(slot)));
        }
    }

    #[inline]
    fn finish_slot_write(&mut self, slot: u16, rd: u8) {
        if Self::slot_reg(slot).is_none() {
            self.emit(enc::str_uimm(rd, 31, self.spill_offset(slot)));
        }
    }

    fn move_slot_to_reg(&mut self, slot: u16, dst_reg: u8) {
        if let Some(r) = Self::slot_reg(slot) {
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

    fn guard_fixnum1(&mut self, reg: u8) {
        self.emit(enc::tst_imm7(reg));
        self.emit_branch(BranchKind::Cond(Cond::Ne), BranchTarget::Deopt);
    }

    fn guard_fixnum2_or_cold(
        &mut self,
        ra: u8,
        slot_a: u16,
        rb: u8,
        slot_b: u16,
        fixnum_mask: u64,
        cold_stub: Option<ColdStub>,
    ) {
        let a_fix = Self::is_known(fixnum_mask, slot_a);
        let b_fix = Self::is_known(fixnum_mask, slot_b);
        if a_fix && b_fix {
            return;
        }
        if a_fix {
            self.guard_fixnum1(rb);
            return;
        }
        if b_fix {
            self.guard_fixnum1(ra);
            return;
        }
        self.emit(enc::orr_reg(15, ra, rb));
        self.emit(enc::tst_imm7(15));
        let target = match cold_stub {
            Some(stub) => BranchTarget::Cold(self.push_cold(stub)),
            None => BranchTarget::Deopt,
        };
        self.emit_branch(BranchKind::Cond(Cond::Ne), target);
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
        self.guard_fixnum2_or_cold(
            ra,
            slot_a,
            rb,
            slot_b,
            fixnum_mask,
            Some(ColdStub::FloatBin {
                kind: FloatBinKind::Arith(op),
                dst_slot,
                lhs_slot: slot_a,
                rhs: FloatRhs::Slot(slot_b),
                return_pc,
            }),
        );
        let rd = Self::dst_reg(dst_slot, 11);
        match op {
            FloatArithOp::Add => self.emit(enc::adds_reg(rd, ra, rb)),
            FloatArithOp::Sub => self.emit(enc::subs_reg(rd, ra, rb)),
            FloatArithOp::Mul => unreachable!("Mul2 uses dedicated widening multiply"),
        }
        self.emit_branch(BranchKind::Cond(Cond::Vs), BranchTarget::Deopt);
        self.finish_slot_write(dst_slot, rd);
    }

    fn emit_add_imm(
        &mut self,
        dst_slot: u16,
        src_slot: u16,
        imm: Value,
        is_sub: bool,
        fixnum_mask: u64,
    ) {
        if let Some(f) = imm.as_f32() {
            if Self::is_known(fixnum_mask, src_slot) {
                self.emit_branch(BranchKind::UncondB, BranchTarget::Deopt);
                return;
            }
            let kind = FloatBinKind::Arith(if is_sub {
                FloatArithOp::Sub
            } else {
                FloatArithOp::Add
            });
            self.emit_float_bin_body(kind, dst_slot, src_slot, FloatRhs::Const(f.to_bits()));
            return;
        }
        if imm.as_fixnum().is_none() {
            self.emit_branch(BranchKind::UncondB, BranchTarget::Deopt);
            return;
        }
        let ra = self.load_slot(src_slot, 9);
        if !Self::is_known(fixnum_mask, src_slot) {
            self.guard_fixnum1(ra);
        }
        let rd = Self::dst_reg(dst_slot, 11);
        if imm.0 <= 4095 {
            let imm12 = imm.0 as u16;
            self.emit(if is_sub {
                enc::subs_imm12(rd, ra, imm12)
            } else {
                enc::adds_imm12(rd, ra, imm12)
            });
        } else {
            self.emit_mov_imm64(10, imm.0);
            self.emit(if is_sub {
                enc::subs_reg(rd, ra, 10)
            } else {
                enc::adds_reg(rd, ra, 10)
            });
        }
        self.emit_branch(BranchKind::Cond(Cond::Vs), BranchTarget::Deopt);
        self.finish_slot_write(dst_slot, rd);
    }

    fn emit_select_bool(&mut self, dst_slot: u16, cond: Cond) {
        // Condition flags are already set; MOVZ/MOVK do not alter NZCV flags on ARM64.
        self.emit(enc::movz(11, 2, 0));
        self.emit(enc::movk(11, 1, 2)); // x11 = Value::T (0x1_0000_0002)
        self.emit(enc::movz(12, 2, 0)); // x12 = Value::NIL (0x2)
        let rd = Self::dst_reg(dst_slot, 9);
        self.emit(enc::csel(rd, 11, 12, cond));
        self.finish_slot_write(dst_slot, rd);
    }

    fn emit_float_bin_body(
        &mut self,
        kind: FloatBinKind,
        dst_slot: u16,
        lhs_slot: u16,
        rhs: FloatRhs,
    ) {
        let ra = self.load_slot(lhs_slot, 9);
        self.emit(enc::and_imm_0xff(15, ra));
        self.emit(enc::cmp_imm12(15, 0x13));
        self.emit_branch(BranchKind::Cond(Cond::Ne), BranchTarget::Deopt);
        self.emit(enc::lsr_32(11, ra));
        self.emit(enc::fmov_s_from_w(0, 11));

        match rhs {
            FloatRhs::Slot(rhs_slot) => {
                let rb = self.load_slot(rhs_slot, 10);
                self.emit(enc::and_imm_0xff(15, rb));
                self.emit(enc::cmp_imm12(15, 0x13));
                self.emit_branch(BranchKind::Cond(Cond::Ne), BranchTarget::Deopt);
                self.emit(enc::lsr_32(12, rb));
                self.emit(enc::fmov_s_from_w(1, 12));
            }
            FloatRhs::Const(bits) => {
                self.emit_mov_imm64(12, u64::from(bits));
                self.emit(enc::fmov_s_from_w(1, 12));
            }
        }

        match kind {
            FloatBinKind::Arith(op) => {
                self.emit(match op {
                    FloatArithOp::Add => enc::fadd_s(0, 0, 1),
                    FloatArithOp::Sub => enc::fsub_s(0, 0, 1),
                    FloatArithOp::Mul => enc::fmul_s(0, 0, 1),
                });
                let rd = Self::dst_reg(dst_slot, 11);
                self.emit(enc::fmov_w_from_s(11, 0));
                self.emit(enc::lsl_32(11, 11));
                self.emit(enc::add_x_imm12(rd, 11, 0x13));
                self.finish_slot_write(dst_slot, rd);
            }
            FloatBinKind::Cmp(cmp) => {
                self.emit(enc::fcmp_s(0, 1));
                self.emit_select_bool(dst_slot, cmp.to_float_cond());
            }
            FloatBinKind::BranchNotCmp { cmp, fail_target } => {
                self.emit(enc::fcmp_s(0, 1));
                // Check positive condition so IEEE NaN falls through to `fail_target`.
                let ok_branch = self.here();
                self.emit(0);
                self.emit_branch(BranchKind::UncondB, BranchTarget::Op(fail_target));
                let cont = self.here();
                self.code[ok_branch] =
                    enc::b_cond_off(cmp.to_float_cond(), (cont - ok_branch) as i32);
            }
            FloatBinKind::BranchCmpDirect { cmp, true_target } => {
                self.emit(enc::fcmp_s(0, 1));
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

    fn emit_call_return_check(&mut self, dst_slot: u16) {
        self.emit(enc::cmp_imm12(0, Value::UNBOUND.0 as u16));
        self.emit_branch(BranchKind::Cond(Cond::Eq), BranchTarget::Deopt);
        self.store_slot(dst_slot, 0);
    }

    fn emit_cons(&mut self, car_slot: u16, cdr_slot: u16, dst_slot: u16) {
        let r_car = self.load_slot(car_slot, 9);
        let r_cdr = self.load_slot(cdr_slot, 10);
        let rd = Self::dst_reg(dst_slot, 14);
        self.emit(enc::ldr_w_uimm(11, 28, 8)); // nursery_len
        self.emit(enc::ldr_w_uimm(12, 28, 12)); // nursery_cap
        self.emit(enc::cmp_w_reg(11, 12));
        self.emit_branch(BranchKind::Cond(Cond::Hs), BranchTarget::Deopt);
        self.emit(enc::ldr_uimm(13, 28, 0)); // nursery_ptr
        self.emit(enc::add_lsl(13, 13, 11, 4)); // &nursery[nursery_len]
        self.emit(enc::stp_base(r_car, r_cdr, 13, 0));
        self.emit(enc::lsl_32(15, 11));
        self.emit(enc::add_x_imm12(rd, 15, 0x11)); // TAG_CONS | NURSERY_BIT
        self.emit(enc::add_w_imm12(11, 11, 1));
        self.emit(enc::str_w_uimm(11, 28, 8));
        self.finish_slot_write(dst_slot, rd);
    }

    fn emit_arena_field_load(&mut self, rd: u8, len_off: u16, ptr_off: u16, field_byte_off: u16) {
        self.emit(enc::ldr_w_uimm(11, 28, len_off));
        self.emit(enc::cmp_w_reg(10, 11));
        self.emit_branch(BranchKind::Cond(Cond::Hs), BranchTarget::Deopt);
        self.emit(enc::ldr_uimm(12, 28, ptr_off));
        self.emit(enc::add_lsl(12, 12, 10, 4));
        self.emit(enc::ldr_uimm(rd, 12, field_byte_off));
    }

    fn emit_cons_field(
        &mut self,
        val_slot: u16,
        field_byte_off: u16,
        known_non_nil: bool,
        known_cons: bool,
        return_pc: u32,
    ) {
        let r_val = self.load_slot(val_slot, 9);
        let rd = Self::dst_reg(val_slot, 9);

        if known_cons {
            self.emit(enc::tst_imm16(r_val));
            let cold_id = self.push_cold(ColdStub::ConsOldOnly {
                val_slot,
                field_byte_off,
                return_pc,
            });
            self.emit_branch(BranchKind::Cond(Cond::Eq), BranchTarget::Cold(cold_id));
        } else {
            self.emit(enc::and_imm_0x1f(15, r_val));
            self.emit(enc::cmp_imm12(15, 0x11));
            let cold_id = self.push_cold(ColdStub::ConsNilOrOld {
                val_slot,
                field_byte_off,
                skip_nil_check: known_non_nil,
                return_pc,
            });
            self.emit_branch(BranchKind::Cond(Cond::Ne), BranchTarget::Cold(cold_id));
        }

        // Nursery hot path falls straight through with zero taken branches.
        self.emit(enc::lsr_32(10, r_val));
        self.emit_arena_field_load(rd, 8, 0, field_byte_off);
        self.finish_slot_write(val_slot, rd);
    }

    fn emit_cold_stub(&mut self, stub: ColdStub) {
        match stub {
            ColdStub::ConsNilOrOld {
                val_slot,
                field_byte_off,
                skip_nil_check,
                return_pc,
            } => {
                let r_val = self.load_slot(val_slot, 9);
                let rd = Self::dst_reg(val_slot, 9);
                if !skip_nil_check {
                    self.emit(enc::cmp_imm12(r_val, 2));
                    let br_not_nil = self.here();
                    self.emit(0);
                    self.emit(enc::movz(rd, 2, 0));
                    self.finish_slot_write(val_slot, rd);
                    self.emit_branch(BranchKind::UncondB, BranchTarget::Op(return_pc));
                    let check_cons = self.here();
                    self.code[br_not_nil] =
                        enc::b_cond_off(Cond::Ne, (check_cons - br_not_nil) as i32);
                }
                self.emit(enc::and_imm_0xf(15, r_val));
                self.emit(enc::cmp_imm12(15, 1));
                self.emit_branch(BranchKind::Cond(Cond::Ne), BranchTarget::Deopt);
                self.emit(enc::lsr_32(10, r_val));
                self.emit_arena_field_load(rd, 24, 16, field_byte_off);
                self.finish_slot_write(val_slot, rd);
                self.emit_branch(BranchKind::UncondB, BranchTarget::Op(return_pc));
            }
            ColdStub::ConsOldOnly {
                val_slot,
                field_byte_off,
                return_pc,
            } => {
                let r_val = self.load_slot(val_slot, 9);
                let rd = Self::dst_reg(val_slot, 9);
                self.emit(enc::lsr_32(10, r_val));
                self.emit_arena_field_load(rd, 24, 16, field_byte_off);
                self.finish_slot_write(val_slot, rd);
                self.emit_branch(BranchKind::UncondB, BranchTarget::Op(return_pc));
            }
            ColdStub::FloatBin {
                kind,
                dst_slot,
                lhs_slot,
                rhs,
                return_pc,
            } => {
                self.emit_float_bin_body(kind, dst_slot, lhs_slot, rhs);
                self.emit_branch(BranchKind::UncondB, BranchTarget::Op(return_pc));
            }
        }
    }
}

pub(crate) fn compile_arm64(program: &JitProgram, layout: &VerifiedLayout) -> Option<Arc<JitCode>> {
    // Frame capacity bound keeps all save pairs within STP/LDP imm7 range (`<= 504` bytes).
    if layout.max_slots > 57 || program.arity > 8 {
        return None;
    }

    let reg_slots = layout.max_slots.min(9);
    let save_pairs = reg_slots.div_ceil(2);
    let spill_slots = layout.max_slots.saturating_sub(9);
    let spill_base = 16 + save_pairs * 16;
    let frame_bytes = i32::from(spill_base + spill_slots.div_ceil(2) * 16);
    if frame_bytes > 504 {
        return None;
    }

    let mut asm = Arm64Assembler::new(spill_base);

    // 1. C-ABI trampoline (`args_ptr: *const u64, ctx: *mut JitRuntimeCtx -> u64`).
    // Preserve host `x28` + `x30` once on entry and pin `x28 = ctx` for all inner JIT frames.
    asm.emit(enc::stp_pre_sp(28, 30, -16));
    asm.emit(enc::mov_reg(28, 1));
    if program.arity > 0 {
        asm.emit(enc::mov_reg(9, 0));
        for i in 0..program.arity {
            asm.emit(enc::ldr_uimm(i as u8, 9, i * 8));
        }
    }
    asm.emit_branch(BranchKind::CallBL, BranchTarget::InternalEntry);
    asm.emit(enc::ldp_post_sp(28, 30, 16));
    asm.emit(enc::ret());

    // 2. Internal recursive ABI entry (`x0..x(arity-1) -> x0`).
    let internal_entry = asm.here();
    asm.emit(enc::stp_pre_sp(29, 30, -frame_bytes));
    for p in 0..save_pairs {
        let r1 = 19 + (p * 2) as u8;
        let r2 = r1 + 1;
        asm.emit(enc::stp_sp(r1, r2, 16 + p * 16));
    }

    let internal_loop = asm.here();
    for i in 0..program.arity {
        asm.store_slot(i, i as u8);
    }

    // Collect incoming branch targets so loop/branch inversion only fuses unreferenced Jumps.
    let mut branch_targets = vec![false; program.ops.len()];
    for (src, &op) in program.ops.iter().enumerate() {
        if layout.depths[src].is_none() {
            continue;
        }
        if let Some(t) = op.branch_target()
            && (t as usize) < program.ops.len()
        {
            branch_targets[t as usize] = true;
        }
    }

    // 3. Emit body instructions.
    let mut op_offsets = vec![0_usize; program.ops.len()];
    let mut skip_next = false;
    for (pc, &op) in program.ops.iter().enumerate() {
        let pre_guards = layout.preheader_fixnum_guards[pc];
        if pre_guards != 0 && layout.depths[pc].is_some() {
            for s in 0..layout.max_slots.min(57) {
                if Arm64Assembler::is_known(pre_guards, s) {
                    let r = asm.load_slot(s, 9);
                    asm.guard_fixnum1(r);
                }
            }
        }

        op_offsets[pc] = asm.here();
        if skip_next {
            skip_next = false;
            continue;
        }
        let Some(d) = layout.depths[pc] else {
            continue;
        };
        let fixnum_mask = layout.fixnum_masks[pc];
        let non_nil_mask = layout.non_nil_masks[pc];
        let cons_mask = layout.cons_masks[pc];
        let next_pc = (pc + 1) as u32;

        match op {
            JitOp::Const(v) => {
                let rd = Arm64Assembler::dst_reg(d, 9);
                asm.emit_mov_imm64(rd, v.0);
                asm.finish_slot_write(d, rd);
            }
            JitOp::Nil => {
                let rd = Arm64Assembler::dst_reg(d, 9);
                asm.emit(enc::movz(rd, 2, 0));
                asm.finish_slot_write(d, rd);
            }
            JitOp::True => {
                let rd = Arm64Assembler::dst_reg(d, 9);
                asm.emit(enc::movz(rd, 2, 0));
                asm.emit(enc::movk(rd, 1, 2));
                asm.finish_slot_write(d, rd);
            }
            JitOp::Dup => {
                let r = asm.load_slot(d - 1, 9);
                asm.store_slot(d, r);
            }
            JitOp::Pop | JitOp::Truncate(_) => {}
            JitOp::GetLocal(slot) => {
                let r = asm.load_slot(slot, 9);
                asm.store_slot(d, r);
            }
            JitOp::SetLocal(slot) | JitOp::PopSetLocal(slot) => {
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
            JitOp::Add2 => {
                asm.emit_arith_regs(FloatArithOp::Add, d - 2, d - 2, d - 1, fixnum_mask, next_pc);
            }
            JitOp::Sub2 => {
                asm.emit_arith_regs(FloatArithOp::Sub, d - 2, d - 2, d - 1, fixnum_mask, next_pc);
            }
            JitOp::Mul2 => {
                let ra = asm.load_slot(d - 2, 9);
                let rb = asm.load_slot(d - 1, 10);
                asm.guard_fixnum2_or_cold(
                    ra,
                    d - 2,
                    rb,
                    d - 1,
                    fixnum_mask,
                    Some(ColdStub::FloatBin {
                        kind: FloatBinKind::Arith(FloatArithOp::Mul),
                        dst_slot: d - 2,
                        lhs_slot: d - 2,
                        rhs: FloatRhs::Slot(d - 1),
                        return_pc: next_pc,
                    }),
                );
                let rd = Arm64Assembler::dst_reg(d - 2, 12);
                asm.emit(enc::asr_imm(11, ra, 3));
                asm.emit(enc::mul(rd, 11, rb));
                asm.emit(enc::smulh(13, 11, rb));
                asm.emit(enc::asr_imm(14, rd, 63));
                asm.emit(enc::cmp_reg(13, 14));
                asm.emit_branch(BranchKind::Cond(Cond::Ne), BranchTarget::Deopt);
                asm.finish_slot_write(d - 2, rd);
            }
            JitOp::Cmp2(cmp) => {
                let ra = asm.load_slot(d - 2, 9);
                let rb = asm.load_slot(d - 1, 10);
                asm.guard_fixnum2_or_cold(
                    ra,
                    d - 2,
                    rb,
                    d - 1,
                    fixnum_mask,
                    Some(ColdStub::FloatBin {
                        kind: FloatBinKind::Cmp(cmp),
                        dst_slot: d - 2,
                        lhs_slot: d - 2,
                        rhs: FloatRhs::Slot(d - 1),
                        return_pc: next_pc,
                    }),
                );
                asm.emit(enc::cmp_reg(ra, rb));
                asm.emit_select_bool(d - 2, cmp.to_cond());
            }
            JitOp::Eq2 => {
                let ra = asm.load_slot(d - 2, 9);
                let rb = asm.load_slot(d - 1, 10);
                asm.emit(enc::cmp_reg(ra, rb));
                asm.emit_select_bool(d - 2, Cond::Eq);
            }
            JitOp::Not => {
                let ra = asm.load_slot(d - 1, 9);
                asm.emit(enc::cmp_imm12(ra, 2));
                asm.emit_select_bool(d - 1, Cond::Eq);
            }
            JitOp::AddLocalLocal { lhs, rhs } => {
                asm.emit_arith_regs(FloatArithOp::Add, d, lhs, rhs, fixnum_mask, next_pc);
            }
            JitOp::SubLocalLocal { lhs, rhs } => {
                asm.emit_arith_regs(FloatArithOp::Sub, d, lhs, rhs, fixnum_mask, next_pc);
            }
            JitOp::AddLocalConst { slot, imm } => {
                asm.emit_add_imm(d, slot, imm, false, fixnum_mask);
            }
            JitOp::SubLocalConst { slot, imm } => {
                asm.emit_add_imm(d, slot, imm, true, fixnum_mask);
            }
            JitOp::AddAssignLocal { dst, rhs } => {
                asm.emit_arith_regs(FloatArithOp::Add, dst, dst, rhs, fixnum_mask, next_pc);
            }
            JitOp::AddConstAssignLocal { dst, imm } => {
                asm.emit_add_imm(dst, dst, imm, false, fixnum_mask);
            }
            JitOp::SubConstAssignLocal { dst, imm } => {
                asm.emit_add_imm(dst, dst, imm, true, fixnum_mask);
            }
            JitOp::JumpIfNotCmpLocal {
                cmp,
                lhs,
                rhs,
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
                asm.guard_fixnum2_or_cold(
                    ra,
                    lhs,
                    rb,
                    rhs,
                    fixnum_mask,
                    Some(ColdStub::FloatBin {
                        kind: cold_kind,
                        dst_slot: 0,
                        lhs_slot: lhs,
                        rhs: FloatRhs::Slot(rhs),
                        return_pc: cold_ret,
                    }),
                );
                asm.emit(enc::cmp_reg(ra, rb));
                if let Some(end_target) = fused_jump_end {
                    asm.emit_branch(
                        BranchKind::Cond(cmp.to_cond()),
                        BranchTarget::Op(end_target),
                    );
                    skip_next = true;
                } else {
                    asm.emit_branch(
                        BranchKind::Cond(cmp.to_inverted_cond()),
                        BranchTarget::Op(target),
                    );
                }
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

                if let Some(f) = imm.as_f32() {
                    if Arm64Assembler::is_known(fixnum_mask, lhs) {
                        asm.emit_branch(BranchKind::UncondB, BranchTarget::Deopt);
                    } else if let Some(end_target) = fused_jump_end {
                        asm.emit_float_bin_body(
                            FloatBinKind::BranchCmpDirect {
                                cmp,
                                true_target: end_target,
                            },
                            0,
                            lhs,
                            FloatRhs::Const(f.to_bits()),
                        );
                        skip_next = true;
                    } else {
                        asm.emit_float_bin_body(
                            FloatBinKind::BranchNotCmp {
                                cmp,
                                fail_target: target,
                            },
                            0,
                            lhs,
                            FloatRhs::Const(f.to_bits()),
                        );
                    }
                } else if imm.as_fixnum().is_none() {
                    asm.emit_branch(BranchKind::UncondB, BranchTarget::Deopt);
                } else {
                    let ra = asm.load_slot(lhs, 9);
                    if !Arm64Assembler::is_known(fixnum_mask, lhs) {
                        asm.guard_fixnum1(ra);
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
                        skip_next = true;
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
                asm.emit_branch(BranchKind::CallBL, BranchTarget::InternalEntry);
                asm.emit_call_return_check(arg_base);
            }
            JitOp::TailCallSelf(argc) => {
                let arg_base = d - u16::from(argc);
                asm.emit_setup_args(arg_base, argc);
                asm.emit_branch(BranchKind::UncondB, BranchTarget::InternalLoop);
            }
            JitOp::CallExtern { callee_idx, argc } => {
                let arg_base = d - u16::from(argc);
                asm.emit_setup_args(arg_base, argc);
                asm.emit(enc::movz(9, callee_idx, 0));
                asm.emit(enc::ldr_w_uimm(10, 28, 28)); // jit_entries_len
                asm.emit(enc::cmp_w_reg(9, 10));
                asm.emit_branch(BranchKind::Cond(Cond::Hs), BranchTarget::Deopt);
                asm.emit(enc::ldr_uimm(15, 28, 32)); // jit_entries_ptr
                asm.emit(enc::add_lsl(15, 15, 9, 3));
                asm.emit(enc::ldr_uimm(15, 15, 0));
                asm.emit(enc::cmp_imm12(15, 0));
                asm.emit_branch(BranchKind::Cond(Cond::Eq), BranchTarget::Deopt);
                asm.emit(enc::blr_reg(15));
                asm.emit_call_return_check(arg_base);
            }
            JitOp::Cons => asm.emit_cons(d - 2, d - 1, d - 2),
            JitOp::Car => asm.emit_cons_field(
                d - 1,
                0,
                Arm64Assembler::is_known(non_nil_mask, d - 1),
                Arm64Assembler::is_known(cons_mask, d - 1),
                next_pc,
            ),
            JitOp::Cdr => asm.emit_cons_field(
                d - 1,
                8,
                Arm64Assembler::is_known(non_nil_mask, d - 1),
                Arm64Assembler::is_known(cons_mask, d - 1),
                next_pc,
            ),
            JitOp::Consp => {
                let r = asm.load_slot(d - 1, 9);
                asm.emit(enc::and_imm_0xf(15, r));
                asm.emit(enc::cmp_imm12(15, 1));
                asm.emit_select_bool(d - 1, Cond::Eq);
            }
            JitOp::Listp => {
                let r = asm.load_slot(d - 1, 9);
                asm.emit(enc::and_imm_0xf(15, r));
                asm.emit(enc::cmp_imm12(15, 1));
                asm.emit(enc::ccmp_imm5(r, 2, 4, Cond::Ne));
                asm.emit_select_bool(d - 1, Cond::Eq);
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

    // 3.5. Emit out-of-line cold slow paths (NIL/Old-Gen cons, IEEE SingleFloat fallback).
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
    for p in 0..save_pairs {
        let r1 = 19 + (p * 2) as u8;
        let r2 = r1 + 1;
        asm.emit(enc::ldp_sp(r1, r2, 16 + p * 16));
    }
    asm.emit(enc::ldp_post_sp(29, 30, frame_bytes));
    asm.emit(enc::ret());

    // 5. Patch all branch offsets cleanly.
    for patch in &asm.patches {
        let target_word = match patch.target {
            BranchTarget::Op(t) => *op_offsets.get(t as usize)?,
            BranchTarget::Cold(id) => *cold_offsets.get(id)?,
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
        };
        asm.code[patch.word_idx] = word;
    }

    alloc_and_seal_jit(program.arity, internal_entry, &asm.code)
}

unsafe fn build_jit_code(
    ptr: *mut c_void,
    alloc_len: usize,
    arity: u16,
    internal_entry_word: usize,
    code_bytes: usize,
) -> Option<Arc<JitCode>> {
    // SAFETY: Caller sealed `ptr..ptr+alloc_len` as executable and flushed i-cache.
    unsafe {
        let entry: unsafe extern "C" fn(*const u64, *mut JitRuntimeCtx) -> u64 =
            std::mem::transmute(ptr);
        let internal_entry = ptr.cast::<u32>().add(internal_entry_word) as usize;
        Some(Arc::new(JitCode {
            ptr,
            len: alloc_len,
            arity,
            entry,
            internal_entry,
            code_bytes,
        }))
    }
}

#[cfg(target_os = "macos")]
fn alloc_and_seal_jit(
    arity: u16,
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
        build_jit_code(ptr, alloc_len, arity, internal_entry_word, code_bytes)
    }
}

#[cfg(not(target_os = "macos"))]
fn alloc_and_seal_jit(
    arity: u16,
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
        build_jit_code(ptr, alloc_len, arity, internal_entry_word, code_bytes)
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
