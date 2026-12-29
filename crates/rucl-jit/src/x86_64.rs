//! Tier-2 x86-64 (System V AMD64) Native Machine Code Generator.
//!
//! Unconditionally compiled across architectures so `X64Asm` and `emit_x86_64_bytes`
//! are statically verified and tested on both ARM64 and x86-64 hosts, with POSIX
//! executable slab mapping active on `target_arch = "x86_64"`.

use crate::native::{
    FastBuiltinIds, JitCmp, JitOp, JitProgram, JitRuntimeCtx, VerifiedLayout, host_op,
};
use rucl_core::Value;

#[cfg(target_arch = "x86_64")]
use crate::native::JitCode;
#[cfg(target_arch = "x86_64")]
use std::ffi::c_void;
#[cfg(target_arch = "x86_64")]
use std::sync::Arc;

pub const CTX_OFF_NURSERY_PTR: i32 = std::mem::offset_of!(JitRuntimeCtx, nursery_ptr) as i32;
pub const CTX_OFF_NURSERY_LEN: i32 = std::mem::offset_of!(JitRuntimeCtx, nursery_len) as i32;
pub const CTX_OFF_NURSERY_CAP: i32 = std::mem::offset_of!(JitRuntimeCtx, nursery_cap) as i32;
pub const CTX_OFF_OLD_PTR: i32 = std::mem::offset_of!(JitRuntimeCtx, old_ptr) as i32;
pub const CTX_OFF_OLD_LEN: i32 = std::mem::offset_of!(JitRuntimeCtx, old_len) as i32;
pub const CTX_OFF_JIT_ENTRIES_LEN: i32 = std::mem::offset_of!(JitRuntimeCtx, jit_entries_len) as i32;
pub const CTX_OFF_JIT_ENTRIES_PTR: i32 = std::mem::offset_of!(JitRuntimeCtx, jit_entries_ptr) as i32;
pub const CTX_OFF_HOST_FN: i32 = std::mem::offset_of!(JitRuntimeCtx, host_fn) as i32;
pub const CTX_OFF_HOST_STATUS: i32 = std::mem::offset_of!(JitRuntimeCtx, host_status) as i32;
pub const CTX_OFF_MV_ACTIVE: i32 = std::mem::offset_of!(JitRuntimeCtx, mv_active) as i32;
pub const CTX_OFF_VEC_DESCS_LEN: i32 = std::mem::offset_of!(JitRuntimeCtx, vec_descs_len) as i32;
pub const CTX_OFF_VEC_DESCS_PTR: i32 = std::mem::offset_of!(JitRuntimeCtx, vec_descs_ptr) as i32;
pub const CTX_OFF_INST_DESCS_PTR: i32 = std::mem::offset_of!(JitRuntimeCtx, inst_descs_ptr) as i32;
pub const CTX_OFF_INST_DESCS_LEN: i32 = std::mem::offset_of!(JitRuntimeCtx, inst_descs_len) as i32;
pub const CTX_OFF_SYMBOLS_LEN: i32 = std::mem::offset_of!(JitRuntimeCtx, symbols_len) as i32;
pub const CTX_OFF_SYMBOLS_PTR: i32 = std::mem::offset_of!(JitRuntimeCtx, symbols_ptr) as i32;
pub const CTX_OFF_JIT_ARITIES_PTR: i32 = std::mem::offset_of!(JitRuntimeCtx, jit_arities_ptr) as i32;
pub const CTX_OFF_JIT_ARITIES_LEN: i32 = std::mem::offset_of!(JitRuntimeCtx, jit_arities_len) as i32;

const TAG_CONS: u8 = 0b0001;
const TAG_NURSERY_CONS: u64 = 0x11;

/// Assembled x86-64 machine code buffer and internal entry offset.
#[derive(Clone, Debug)]
pub struct X86_64CodeBuf {
    pub bytes: Vec<u8>,
    pub internal_entry_offset: usize,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[repr(u8)]
enum Reg {
    Rax = 0,
    Rcx = 1,
    Rdx = 2,
    Rbx = 3,
    Rsp = 4,
    Rbp = 5,
    Rsi = 6,
    Rdi = 7,
    R8 = 8,
    R9 = 9,
    R12 = 12,
    R13 = 13,
    R14 = 14,
    R15 = 15,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[repr(u8)]
enum Cc {
    O = 0x0,
    E = 0x4,
    Ne = 0x5,
    Ae = 0x3,
    B = 0x2,
    L = 0xC,
    Ge = 0xD,
    Le = 0xE,
    G = 0xF,
}

#[derive(Copy, Clone, Debug)]
struct Label(usize);

struct Patch {
    imm_pos: usize,
    label: Label,
}

struct X64Asm {
    bytes: Vec<u8>,
    labels: Vec<Option<usize>>,
    patches: Vec<Patch>,
}

impl X64Asm {
    fn new() -> Self {
        Self {
            bytes: Vec::with_capacity(512),
            labels: Vec::new(),
            patches: Vec::new(),
        }
    }

    fn label(&mut self) -> Label {
        let id = self.labels.len();
        self.labels.push(None);
        Label(id)
    }

    fn bind(&mut self, lbl: Label) {
        self.labels[lbl.0] = Some(self.bytes.len());
    }

    fn emit(&mut self, b: u8) {
        self.bytes.push(b);
    }

    fn emit_u32(&mut self, v: u32) {
        self.bytes.extend_from_slice(&v.to_le_bytes());
    }

    fn emit_i32(&mut self, v: i32) {
        self.bytes.extend_from_slice(&v.to_le_bytes());
    }

    fn emit_u64(&mut self, v: u64) {
        self.bytes.extend_from_slice(&v.to_le_bytes());
    }

    fn rex(&mut self, w: bool, r: u8, x: u8, b: u8) {
        let byte = 0x40
            | if w { 8 } else { 0 }
            | (((r >> 3) & 1) << 2)
            | (((x >> 3) & 1) << 1)
            | ((b >> 3) & 1);
        if byte != 0x40 {
            self.emit(byte);
        }
    }

    fn rex_w(&mut self, r: u8, x: u8, b: u8) {
        self.emit(0x48 | (((r >> 3) & 1) << 2) | (((x >> 3) & 1) << 1) | ((b >> 3) & 1));
    }

    fn emit_modrm_disp(&mut self, reg_field: u8, base: Reg, disp: i32) {
        let b_code = base as u8;
        let low = b_code & 7;
        let reg_low = reg_field & 7;
        let need_sib = low == 4; // RSP/R12
        if disp == 0 && low != 5 {
            self.emit((reg_low << 3) | low);
            if need_sib {
                self.emit(0x24);
            }
        } else if (-128..=127).contains(&disp) {
            self.emit(0x40 | (reg_low << 3) | low);
            if need_sib {
                self.emit(0x24);
            }
            self.emit(disp as i8 as u8);
        } else {
            self.emit(0x80 | (reg_low << 3) | low);
            if need_sib {
                self.emit(0x24);
            }
            self.emit_i32(disp);
        }
    }

    fn push(&mut self, r: Reg) {
        let rc = r as u8;
        if rc >= 8 {
            self.emit(0x41);
        }
        self.emit(0x50 | (rc & 7));
    }

    fn pop(&mut self, r: Reg) {
        let rc = r as u8;
        if rc >= 8 {
            self.emit(0x41);
        }
        self.emit(0x58 | (rc & 7));
    }

    fn ret(&mut self) {
        self.emit(0xC3);
    }

    fn mov_rr(&mut self, dst: Reg, src: Reg) {
        self.rex_w(src as u8, 0, dst as u8);
        self.emit(0x89);
        self.emit(0xC0 | (((src as u8) & 7) << 3) | ((dst as u8) & 7));
    }

    fn mov_ri64(&mut self, dst: Reg, imm: u64) {
        if let Ok(imm32) = u32::try_from(imm) {
            let dc = dst as u8;
            if dc >= 8 {
                self.emit(0x41);
            }
            self.emit(0xB8 | (dc & 7));
            self.emit_u32(imm32);
        } else {
            self.rex_w(0, 0, dst as u8);
            self.emit(0xB8 | ((dst as u8) & 7));
            self.emit_u64(imm);
        }
    }

    fn mov_rm(&mut self, dst: Reg, base: Reg, disp: i32) {
        self.rex_w(dst as u8, 0, base as u8);
        self.emit(0x8B);
        self.emit_modrm_disp(dst as u8, base, disp);
    }

    fn mov32_rm(&mut self, dst: Reg, base: Reg, disp: i32) {
        self.rex(false, dst as u8, 0, base as u8);
        self.emit(0x8B);
        self.emit_modrm_disp(dst as u8, base, disp);
    }

    fn mov_mr(&mut self, base: Reg, disp: i32, src: Reg) {
        self.rex_w(src as u8, 0, base as u8);
        self.emit(0x89);
        self.emit_modrm_disp(src as u8, base, disp);
    }

    fn mov32_mr(&mut self, base: Reg, disp: i32, src: Reg) {
        self.rex(false, src as u8, 0, base as u8);
        self.emit(0x89);
        self.emit_modrm_disp(src as u8, base, disp);
    }

    fn lea_rm(&mut self, dst: Reg, base: Reg, disp: i32) {
        self.rex_w(dst as u8, 0, base as u8);
        self.emit(0x8D);
        self.emit_modrm_disp(dst as u8, base, disp);
    }

    fn alu_rr(&mut self, opcode: u8, dst: Reg, src: Reg) {
        self.rex_w(src as u8, 0, dst as u8);
        self.emit(opcode);
        self.emit(0xC0 | (((src as u8) & 7) << 3) | ((dst as u8) & 7));
    }

    fn add_rr(&mut self, dst: Reg, src: Reg) {
        self.alu_rr(0x01, dst, src);
    }

    fn sub_rr(&mut self, dst: Reg, src: Reg) {
        self.alu_rr(0x29, dst, src);
    }

    fn and_rr(&mut self, dst: Reg, src: Reg) {
        self.alu_rr(0x21, dst, src);
    }

    fn or_rr(&mut self, dst: Reg, src: Reg) {
        self.alu_rr(0x09, dst, src);
    }

    fn xor_rr(&mut self, dst: Reg, src: Reg) {
        self.alu_rr(0x31, dst, src);
    }

    fn cmp_rr(&mut self, lhs: Reg, rhs: Reg) {
        self.alu_rr(0x39, lhs, rhs);
    }

    fn imul_rr(&mut self, dst: Reg, src: Reg) {
        self.rex_w(dst as u8, 0, src as u8);
        self.emit(0x0F);
        self.emit(0xAF);
        self.emit(0xC0 | (((dst as u8) & 7) << 3) | ((src as u8) & 7));
    }

    fn cqo(&mut self) {
        self.emit(0x48);
        self.emit(0x99);
    }

    fn idiv_r(&mut self, divisor: Reg) {
        self.rex_w(0, 0, divisor as u8);
        self.emit(0xF7);
        self.emit(0xF8 | ((divisor as u8) & 7));
    }

    fn alu_ri32(&mut self, subop: u8, dst: Reg, imm: i32) {
        self.rex_w(0, 0, dst as u8);
        if (-128..=127).contains(&imm) {
            self.emit(0x83);
            self.emit(0xC0 | ((subop & 7) << 3) | ((dst as u8) & 7));
            self.emit(imm as i8 as u8);
        } else {
            self.emit(0x81);
            self.emit(0xC0 | ((subop & 7) << 3) | ((dst as u8) & 7));
            self.emit_i32(imm);
        }
    }

    fn add_ri(&mut self, dst: Reg, imm: i32) {
        self.alu_ri32(0, dst, imm);
    }

    fn sub_ri(&mut self, dst: Reg, imm: i32) {
        self.alu_ri32(5, dst, imm);
    }

    fn and_ri(&mut self, dst: Reg, imm: i32) {
        self.alu_ri32(4, dst, imm);
    }

    fn or_ri(&mut self, dst: Reg, imm: i32) {
        self.alu_ri32(1, dst, imm);
    }

    fn cmp_ri(&mut self, lhs: Reg, imm: i32) {
        self.alu_ri32(7, lhs, imm);
    }

    fn test_ri(&mut self, r: Reg, imm: u32) {
        if imm <= 0xFF && (r as u8) < 4 {
            self.emit(0xF6);
            self.emit(0xC0 | (r as u8));
            self.emit(imm as u8);
        } else {
            self.rex_w(0, 0, r as u8);
            self.emit(0xF7);
            self.emit(0xC0 | ((r as u8) & 7));
            self.emit_u32(imm);
        }
    }

    fn test32_self(&mut self, r: Reg) {
        self.rex(false, r as u8, 0, r as u8);
        self.emit(0x85);
        self.emit(0xC0 | (((r as u8) & 7) << 3) | ((r as u8) & 7));
    }

    fn neg_r(&mut self, r: Reg) {
        self.rex_w(0, 0, r as u8);
        self.emit(0xF7);
        self.emit(0xD8 | ((r as u8) & 7));
    }

    fn shl_ri8(&mut self, r: Reg, imm: u8) {
        self.rex_w(0, 0, r as u8);
        self.emit(0xC1);
        self.emit(0xE0 | ((r as u8) & 7));
        self.emit(imm);
    }

    fn sar_ri8(&mut self, r: Reg, imm: u8) {
        self.rex_w(0, 0, r as u8);
        self.emit(0xC1);
        self.emit(0xF8 | ((r as u8) & 7));
        self.emit(imm);
    }

    fn shr_ri8(&mut self, r: Reg, imm: u8) {
        self.rex_w(0, 0, r as u8);
        self.emit(0xC1);
        self.emit(0xE8 | ((r as u8) & 7));
        self.emit(imm);
    }

    fn shl_cl(&mut self, r: Reg) {
        self.rex_w(0, 0, r as u8);
        self.emit(0xD3);
        self.emit(0xE0 | ((r as u8) & 7));
    }

    fn sar_cl(&mut self, r: Reg) {
        self.rex_w(0, 0, r as u8);
        self.emit(0xD3);
        self.emit(0xF8 | ((r as u8) & 7));
    }

    fn cmovcc(&mut self, cc: Cc, dst: Reg, src: Reg) {
        self.rex_w(dst as u8, 0, src as u8);
        self.emit(0x0F);
        self.emit(0x40 | (cc as u8));
        self.emit(0xC0 | (((dst as u8) & 7) << 3) | ((src as u8) & 7));
    }

    fn jmp(&mut self, lbl: Label) {
        self.emit(0xE9);
        let imm_pos = self.bytes.len();
        self.emit_i32(0);
        self.patches.push(Patch { imm_pos, label: lbl });
    }

    fn jcc(&mut self, cc: Cc, lbl: Label) {
        self.emit(0x0F);
        self.emit(0x80 | (cc as u8));
        let imm_pos = self.bytes.len();
        self.emit_i32(0);
        self.patches.push(Patch { imm_pos, label: lbl });
    }

    fn call_lbl(&mut self, lbl: Label) {
        self.emit(0xE8);
        let imm_pos = self.bytes.len();
        self.emit_i32(0);
        self.patches.push(Patch { imm_pos, label: lbl });
    }

    fn call_r(&mut self, r: Reg) {
        let rc = r as u8;
        if rc >= 8 {
            self.emit(0x41);
        }
        self.emit(0xFF);
        self.emit(0xD0 | (rc & 7));
    }

    fn finalize(mut self) -> Option<Vec<u8>> {
        for p in self.patches {
            let target = self.labels.get(p.label.0).copied().flatten()?;
            let rel = (target as isize) - ((p.imm_pos + 4) as isize);
            let rel32 = i32::try_from(rel).ok()?;
            self.bytes[p.imm_pos..p.imm_pos + 4].copy_from_slice(&rel32.to_le_bytes());
        }
        Some(self.bytes)
    }
}

fn slot_off(slot: u16) -> i32 {
    i32::from(slot) * 8
}

fn jit_cmp_cc(cmp: JitCmp) -> Cc {
    match cmp {
        JitCmp::Le => Cc::Le,
        JitCmp::Lt => Cc::L,
        JitCmp::Ge => Cc::Ge,
        JitCmp::Gt => Cc::G,
        JitCmp::NumEq => Cc::E,
    }
}

fn load_imm(asm: &mut X64Asm, dst: Reg, val: Value) {
    asm.mov_ri64(dst, val.0);
}

fn emit_fixnum_check(
    asm: &mut X64Asm,
    reg: Reg,
    proven: bool,
    safety_zero: bool,
    deopt: Label,
) {
    if !proven && !safety_zero {
        asm.test_ri(reg, 7);
        asm.jcc(Cc::Ne, deopt);
    }
}

/// Emit System V AMD64 machine code for `program` if all ops are natively supported.
#[must_use]
pub fn emit_x86_64_bytes(
    program: &JitProgram,
    layout: &VerifiedLayout,
    _min_arity: u16,
    safety_zero: bool,
    _builtins: &FastBuiltinIds,
) -> Option<X86_64CodeBuf> {
    let ops = &program.ops;
    if ops.is_empty() {
        return None;
    }

    let mut asm = X64Asm::new();
    let entry_lbl = asm.label();
    let body_lbl = asm.label();
    let deopt_lbl = asm.label();
    let epilogue_lbl = asm.label();

    let pc_labels: Vec<Label> = (0..ops.len()).map(|_| asm.label()).collect();

    // Reserve extra slots for temporary `HostCall` output word (`rbp` / scratch at slot `max_slots`)
    let total_slots = usize::from(layout.max_slots).max(usize::from(program.arity)) + 8;
    let mut frame_bytes = (total_slots * 8) as i32;
    // With 6 callee-saved pushes (`rbp`, `rbx`, `r12`, `r13`, `r14`, `r15`), RSP is 8 mod 16.
    // Making `frame_bytes % 16 == 8` leaves RSP 16-byte aligned for all C calls.
    if frame_bytes % 16 == 0 {
        frame_bytes += 8;
    }

    // Offset 0: C entry `(rdi = args_ptr, rsi = ctx)`
    asm.bind(entry_lbl);
    asm.push(Reg::Rbp);
    asm.mov_rr(Reg::Rbp, Reg::Rsp);
    asm.push(Reg::Rbx);
    asm.push(Reg::R12);
    asm.push(Reg::R13);
    asm.push(Reg::R14);
    asm.push(Reg::R15);
    asm.sub_ri(Reg::Rsp, frame_bytes);
    asm.mov_rr(Reg::Rbx, Reg::Rsp);
    asm.mov_rr(Reg::R12, Reg::Rsi);

    for i in 0..program.arity {
        asm.mov_rm(Reg::Rax, Reg::Rdi, slot_off(i));
        asm.mov_mr(Reg::Rbx, slot_off(i), Reg::Rax);
    }

    asm.bind(body_lbl);
    for (pc, &op) in ops.iter().enumerate() {
        asm.bind(pc_labels[pc]);
        let Some(d) = layout.depths[pc] else {
            continue;
        };
        let fmask = layout.fixnum_masks.get(pc).copied().unwrap_or(0);
        let cmask = layout.cons_masks.get(pc).copied().unwrap_or(0);
        let nmask = layout.non_nil_masks.get(pc).copied().unwrap_or(0);
        let slot_fix = |s: u16| s < 64 && (fmask & (1_u64 << s)) != 0;
        let slot_cons = |s: u16| s < 64 && (cmask & (1_u64 << s)) != 0;
        let slot_non_nil = |s: u16| s < 64 && (nmask & (1_u64 << s)) != 0;

        match op {
            JitOp::Const(v) => {
                load_imm(&mut asm, Reg::Rax, v);
                asm.mov_mr(Reg::Rbx, slot_off(d), Reg::Rax);
            }
            JitOp::Nil => {
                load_imm(&mut asm, Reg::Rax, Value::NIL);
                asm.mov_mr(Reg::Rbx, slot_off(d), Reg::Rax);
            }
            JitOp::True => {
                load_imm(&mut asm, Reg::Rax, Value::T);
                asm.mov_mr(Reg::Rbx, slot_off(d), Reg::Rax);
            }
            JitOp::Dup => {
                asm.mov_rm(Reg::Rax, Reg::Rbx, slot_off(d - 1));
                asm.mov_mr(Reg::Rbx, slot_off(d), Reg::Rax);
            }
            JitOp::Pop => {}
            JitOp::GetLocal(slot) => {
                asm.mov_rm(Reg::Rax, Reg::Rbx, slot_off(slot));
                asm.mov_mr(Reg::Rbx, slot_off(d), Reg::Rax);
            }
            JitOp::SetLocal(slot) | JitOp::PopSetLocal(slot) => {
                asm.mov_rm(Reg::Rax, Reg::Rbx, slot_off(d - 1));
                asm.mov_mr(Reg::Rbx, slot_off(slot), Reg::Rax);
            }
            JitOp::TrimLocals(_) | JitOp::Truncate(_) => {
                if matches!(op, JitOp::TrimLocals(k) if d > k + 1) {
                    if let JitOp::TrimLocals(k) = op {
                        asm.mov_rm(Reg::Rax, Reg::Rbx, slot_off(d - 1));
                        asm.mov_mr(Reg::Rbx, slot_off(k), Reg::Rax);
                    }
                }
            }
            JitOp::Jump(target) => {
                asm.jmp(pc_labels[target as usize]);
            }
            JitOp::JumpIfNil(target) => {
                asm.mov_rm(Reg::Rax, Reg::Rbx, slot_off(d - 1));
                load_imm(&mut asm, Reg::Rcx, Value::NIL);
                asm.cmp_rr(Reg::Rax, Reg::Rcx);
                asm.jcc(Cc::E, pc_labels[target as usize]);
            }
            JitOp::JumpIfTruthy(target) => {
                asm.mov_rm(Reg::Rax, Reg::Rbx, slot_off(d - 1));
                load_imm(&mut asm, Reg::Rcx, Value::NIL);
                asm.cmp_rr(Reg::Rax, Reg::Rcx);
                asm.jcc(Cc::Ne, pc_labels[target as usize]);
            }
            JitOp::JumpIfBound { slot, target } => {
                asm.mov_rm(Reg::Rax, Reg::Rbx, slot_off(slot));
                load_imm(&mut asm, Reg::Rcx, Value::UNBOUND);
                asm.cmp_rr(Reg::Rax, Reg::Rcx);
                asm.jcc(Cc::Ne, pc_labels[target as usize]);
            }
            JitOp::Return => {
                asm.mov_rm(Reg::Rax, Reg::Rbx, slot_off(d - 1));
                asm.jmp(epilogue_lbl);
            }
            JitOp::Add2 | JitOp::Sub2 => {
                asm.mov_rm(Reg::Rax, Reg::Rbx, slot_off(d - 2));
                asm.mov_rm(Reg::Rcx, Reg::Rbx, slot_off(d - 1));
                emit_fixnum_check(&mut asm, Reg::Rax, slot_fix(d - 2), safety_zero, deopt_lbl);
                emit_fixnum_check(&mut asm, Reg::Rcx, slot_fix(d - 1), safety_zero, deopt_lbl);
                if matches!(op, JitOp::Add2) {
                    asm.add_rr(Reg::Rax, Reg::Rcx);
                } else {
                    asm.sub_rr(Reg::Rax, Reg::Rcx);
                }
                asm.jcc(Cc::O, deopt_lbl);
                asm.mov_mr(Reg::Rbx, slot_off(d - 2), Reg::Rax);
            }
            JitOp::Mul2 => {
                asm.mov_rm(Reg::Rax, Reg::Rbx, slot_off(d - 2));
                asm.mov_rm(Reg::Rcx, Reg::Rbx, slot_off(d - 1));
                emit_fixnum_check(&mut asm, Reg::Rax, slot_fix(d - 2), safety_zero, deopt_lbl);
                emit_fixnum_check(&mut asm, Reg::Rcx, slot_fix(d - 1), safety_zero, deopt_lbl);
                asm.sar_ri8(Reg::Rcx, 3);
                asm.imul_rr(Reg::Rax, Reg::Rcx);
                asm.jcc(Cc::O, deopt_lbl);
                asm.mov_mr(Reg::Rbx, slot_off(d - 2), Reg::Rax);
            }
            JitOp::Div2 | JitOp::Mod2 | JitOp::Rem2 => {
                asm.mov_rm(Reg::Rax, Reg::Rbx, slot_off(d - 2));
                asm.mov_rm(Reg::Rcx, Reg::Rbx, slot_off(d - 1));
                emit_fixnum_check(&mut asm, Reg::Rax, slot_fix(d - 2), safety_zero, deopt_lbl);
                emit_fixnum_check(&mut asm, Reg::Rcx, slot_fix(d - 1), safety_zero, deopt_lbl);
                asm.sar_ri8(Reg::Rax, 3);
                asm.sar_ri8(Reg::Rcx, 3);
                asm.test_ri(Reg::Rcx, 0xFFFF_FFFF);
                let ok_div = asm.label();
                asm.cmp_ri(Reg::Rcx, 0);
                asm.jcc(Cc::Ne, ok_div);
                asm.jmp(deopt_lbl);
                asm.bind(ok_div);
                asm.cqo();
                asm.idiv_r(Reg::Rcx);
                if matches!(op, JitOp::Div2) {
                    asm.cmp_ri(Reg::Rdx, 0);
                    asm.jcc(Cc::Ne, deopt_lbl);
                    asm.shl_ri8(Reg::Rax, 3);
                } else {
                    if matches!(op, JitOp::Mod2) {
                        // Adjust remainder to match CL `MOD` sign of divisor when non-zero & opposite sign.
                        let mod_done = asm.label();
                        asm.cmp_ri(Reg::Rdx, 0);
                        asm.jcc(Cc::E, mod_done);
                        asm.mov_rr(Reg::R8, Reg::Rdx);
                        asm.xor_rr(Reg::R8, Reg::Rcx);
                        asm.cmp_ri(Reg::R8, 0);
                        asm.jcc(Cc::Ge, mod_done);
                        asm.add_rr(Reg::Rdx, Reg::Rcx);
                        asm.bind(mod_done);
                    }
                    asm.shl_ri8(Reg::Rdx, 3);
                    asm.mov_rr(Reg::Rax, Reg::Rdx);
                }
                asm.mov_mr(Reg::Rbx, slot_off(d - 2), Reg::Rax);
            }
            JitOp::Abs => {
                asm.mov_rm(Reg::Rax, Reg::Rbx, slot_off(d - 1));
                emit_fixnum_check(&mut asm, Reg::Rax, slot_fix(d - 1), safety_zero, deopt_lbl);
                let pos = asm.label();
                asm.cmp_ri(Reg::Rax, 0);
                asm.jcc(Cc::Ge, pos);
                asm.neg_r(Reg::Rax);
                asm.jcc(Cc::O, deopt_lbl);
                asm.bind(pos);
                asm.mov_mr(Reg::Rbx, slot_off(d - 1), Reg::Rax);
            }
            JitOp::Ash => {
                asm.mov_rm(Reg::Rax, Reg::Rbx, slot_off(d - 2));
                asm.mov_rm(Reg::Rcx, Reg::Rbx, slot_off(d - 1));
                emit_fixnum_check(&mut asm, Reg::Rax, slot_fix(d - 2), safety_zero, deopt_lbl);
                emit_fixnum_check(&mut asm, Reg::Rcx, slot_fix(d - 1), safety_zero, deopt_lbl);
                asm.sar_ri8(Reg::Rax, 3);
                asm.sar_ri8(Reg::Rcx, 3);
                asm.cmp_ri(Reg::Rcx, 59);
                asm.jcc(Cc::G, deopt_lbl);
                asm.cmp_ri(Reg::Rcx, -63);
                asm.jcc(Cc::L, deopt_lbl);
                let neg_shift = asm.label();
                let done_shift = asm.label();
                asm.cmp_ri(Reg::Rcx, 0);
                asm.jcc(Cc::L, neg_shift);
                asm.shl_cl(Reg::Rax);
                asm.jmp(done_shift);
                asm.bind(neg_shift);
                asm.neg_r(Reg::Rcx);
                asm.sar_cl(Reg::Rax);
                asm.bind(done_shift);
                asm.shl_ri8(Reg::Rax, 3);
                asm.mov_mr(Reg::Rbx, slot_off(d - 2), Reg::Rax);
            }
            JitOp::Logand2 | JitOp::Logior2 | JitOp::Logxor2 => {
                asm.mov_rm(Reg::Rax, Reg::Rbx, slot_off(d - 2));
                asm.mov_rm(Reg::Rcx, Reg::Rbx, slot_off(d - 1));
                emit_fixnum_check(&mut asm, Reg::Rax, slot_fix(d - 2), safety_zero, deopt_lbl);
                emit_fixnum_check(&mut asm, Reg::Rcx, slot_fix(d - 1), safety_zero, deopt_lbl);
                match op {
                    JitOp::Logand2 => asm.and_rr(Reg::Rax, Reg::Rcx),
                    JitOp::Logior2 => asm.or_rr(Reg::Rax, Reg::Rcx),
                    _ => asm.xor_rr(Reg::Rax, Reg::Rcx),
                }
                asm.mov_mr(Reg::Rbx, slot_off(d - 2), Reg::Rax);
            }
            JitOp::Cmp2(cmp) => {
                asm.mov_rm(Reg::Rax, Reg::Rbx, slot_off(d - 2));
                asm.mov_rm(Reg::Rcx, Reg::Rbx, slot_off(d - 1));
                emit_fixnum_check(&mut asm, Reg::Rax, slot_fix(d - 2), safety_zero, deopt_lbl);
                emit_fixnum_check(&mut asm, Reg::Rcx, slot_fix(d - 1), safety_zero, deopt_lbl);
                asm.cmp_rr(Reg::Rax, Reg::Rcx);
                load_imm(&mut asm, Reg::Rax, Value::NIL);
                load_imm(&mut asm, Reg::Rdx, Value::T);
                asm.cmovcc(jit_cmp_cc(cmp), Reg::Rax, Reg::Rdx);
                asm.mov_mr(Reg::Rbx, slot_off(d - 2), Reg::Rax);
            }
            JitOp::Eq2 => {
                asm.mov_rm(Reg::Rax, Reg::Rbx, slot_off(d - 2));
                asm.mov_rm(Reg::Rcx, Reg::Rbx, slot_off(d - 1));
                asm.cmp_rr(Reg::Rax, Reg::Rcx);
                load_imm(&mut asm, Reg::Rax, Value::NIL);
                load_imm(&mut asm, Reg::Rdx, Value::T);
                asm.cmovcc(Cc::E, Reg::Rax, Reg::Rdx);
                asm.mov_mr(Reg::Rbx, slot_off(d - 2), Reg::Rax);
            }
            JitOp::Eql2 => {
                asm.mov_rm(Reg::Rax, Reg::Rbx, slot_off(d - 2));
                asm.mov_rm(Reg::Rcx, Reg::Rbx, slot_off(d - 1));
                asm.mov_rr(Reg::Rdx, Reg::Rax);
                asm.and_ri(Reg::Rdx, 0xF);
                asm.cmp_ri(Reg::Rdx, 7);
                asm.jcc(Cc::E, deopt_lbl);
                asm.cmp_rr(Reg::Rax, Reg::Rcx);
                load_imm(&mut asm, Reg::Rax, Value::NIL);
                load_imm(&mut asm, Reg::Rdx, Value::T);
                asm.cmovcc(Cc::E, Reg::Rax, Reg::Rdx);
                asm.mov_mr(Reg::Rbx, slot_off(d - 2), Reg::Rax);
            }
            JitOp::Not => {
                if slot_non_nil(d - 1) {
                    load_imm(&mut asm, Reg::Rax, Value::NIL);
                } else {
                    asm.mov_rm(Reg::Rax, Reg::Rbx, slot_off(d - 1));
                    load_imm(&mut asm, Reg::Rcx, Value::NIL);
                    asm.cmp_rr(Reg::Rax, Reg::Rcx);
                    load_imm(&mut asm, Reg::Rax, Value::NIL);
                    load_imm(&mut asm, Reg::Rdx, Value::T);
                    asm.cmovcc(Cc::E, Reg::Rax, Reg::Rdx);
                }
                asm.mov_mr(Reg::Rbx, slot_off(d - 1), Reg::Rax);
            }
            JitOp::Zerop | JitOp::Minusp | JitOp::Plusp => {
                asm.mov_rm(Reg::Rax, Reg::Rbx, slot_off(d - 1));
                emit_fixnum_check(&mut asm, Reg::Rax, slot_fix(d - 1), safety_zero, deopt_lbl);
                asm.cmp_ri(Reg::Rax, 0);
                load_imm(&mut asm, Reg::Rax, Value::NIL);
                load_imm(&mut asm, Reg::Rdx, Value::T);
                let cc = match op {
                    JitOp::Zerop => Cc::E,
                    JitOp::Minusp => Cc::L,
                    _ => Cc::G,
                };
                asm.cmovcc(cc, Reg::Rax, Reg::Rdx);
                asm.mov_mr(Reg::Rbx, slot_off(d - 1), Reg::Rax);
            }
            JitOp::Consp | JitOp::Atom => {
                asm.mov_rm(Reg::Rax, Reg::Rbx, slot_off(d - 1));
                asm.and_ri(Reg::Rax, 0xF);
                asm.cmp_ri(Reg::Rax, i32::from(TAG_CONS));
                load_imm(&mut asm, Reg::Rax, Value::NIL);
                load_imm(&mut asm, Reg::Rdx, Value::T);
                let cc = if matches!(op, JitOp::Consp) {
                    Cc::E
                } else {
                    Cc::Ne
                };
                asm.cmovcc(cc, Reg::Rax, Reg::Rdx);
                asm.mov_mr(Reg::Rbx, slot_off(d - 1), Reg::Rax);
            }
            JitOp::Symbolp => {
                asm.mov_rm(Reg::Rax, Reg::Rbx, slot_off(d - 1));
                asm.and_ri(Reg::Rax, 0xF);
                asm.cmp_ri(Reg::Rax, 2);
                load_imm(&mut asm, Reg::Rax, Value::NIL);
                load_imm(&mut asm, Reg::Rdx, Value::T);
                asm.cmovcc(Cc::E, Reg::Rax, Reg::Rdx);
                asm.mov_mr(Reg::Rbx, slot_off(d - 1), Reg::Rax);
            }
            JitOp::Functionp => {
                asm.mov_rm(Reg::Rax, Reg::Rbx, slot_off(d - 1));
                asm.and_ri(Reg::Rax, 0xF);
                asm.cmp_ri(Reg::Rax, 5);
                load_imm(&mut asm, Reg::Rax, Value::NIL);
                load_imm(&mut asm, Reg::Rdx, Value::T);
                asm.cmovcc(Cc::E, Reg::Rax, Reg::Rdx);
                asm.mov_mr(Reg::Rbx, slot_off(d - 1), Reg::Rax);
            }
            JitOp::Characterp => {
                asm.mov_rm(Reg::Rax, Reg::Rbx, slot_off(d - 1));
                asm.and_ri(Reg::Rax, 0xFF);
                asm.cmp_ri(Reg::Rax, 0x03);
                load_imm(&mut asm, Reg::Rax, Value::NIL);
                load_imm(&mut asm, Reg::Rdx, Value::T);
                asm.cmovcc(Cc::E, Reg::Rax, Reg::Rdx);
                asm.mov_mr(Reg::Rbx, slot_off(d - 1), Reg::Rax);
            }
            JitOp::Stringp => {
                asm.mov_rm(Reg::Rax, Reg::Rbx, slot_off(d - 1));
                asm.mov_rr(Reg::Rcx, Reg::Rax);
                asm.and_ri(Reg::Rcx, 0xFF);
                asm.cmp_ri(Reg::Rcx, 0x23);
                let is_str = asm.label();
                asm.jcc(Cc::E, is_str);
                asm.and_ri(Reg::Rax, 0xFFFF);
                asm.cmp_ri(Reg::Rax, 0x0104);
                asm.bind(is_str);
                load_imm(&mut asm, Reg::Rax, Value::NIL);
                load_imm(&mut asm, Reg::Rdx, Value::T);
                asm.cmovcc(Cc::E, Reg::Rax, Reg::Rdx);
                asm.mov_mr(Reg::Rbx, slot_off(d - 1), Reg::Rax);
            }
            JitOp::Integerp => {
                asm.mov_rm(Reg::Rax, Reg::Rbx, slot_off(d - 1));
                asm.test_ri(Reg::Rax, 7);
                let ok_int = asm.label();
                asm.jcc(Cc::E, ok_int);
                asm.and_ri(Reg::Rax, 0xF);
                asm.cmp_ri(Reg::Rax, 7);
                asm.jcc(Cc::E, deopt_lbl);
                load_imm(&mut asm, Reg::Rax, Value::NIL);
                let done = asm.label();
                asm.jmp(done);
                asm.bind(ok_int);
                load_imm(&mut asm, Reg::Rax, Value::T);
                asm.bind(done);
                asm.mov_mr(Reg::Rbx, slot_off(d - 1), Reg::Rax);
            }
            JitOp::Listp => {
                asm.mov_rm(Reg::Rax, Reg::Rbx, slot_off(d - 1));
                load_imm(&mut asm, Reg::Rcx, Value::NIL);
                asm.cmp_rr(Reg::Rax, Reg::Rcx);
                let is_t = asm.label();
                asm.jcc(Cc::E, is_t);
                asm.and_ri(Reg::Rax, 0xF);
                asm.cmp_ri(Reg::Rax, i32::from(TAG_CONS));
                asm.jcc(Cc::E, is_t);
                load_imm(&mut asm, Reg::Rax, Value::NIL);
                let done = asm.label();
                asm.jmp(done);
                asm.bind(is_t);
                load_imm(&mut asm, Reg::Rax, Value::T);
                asm.bind(done);
                asm.mov_mr(Reg::Rbx, slot_off(d - 1), Reg::Rax);
            }
            JitOp::AddLocalLocal { lhs, rhs } | JitOp::SubLocalLocal { lhs, rhs } => {
                asm.mov_rm(Reg::Rax, Reg::Rbx, slot_off(lhs));
                asm.mov_rm(Reg::Rcx, Reg::Rbx, slot_off(rhs));
                emit_fixnum_check(&mut asm, Reg::Rax, slot_fix(lhs), safety_zero, deopt_lbl);
                emit_fixnum_check(&mut asm, Reg::Rcx, slot_fix(rhs), safety_zero, deopt_lbl);
                if matches!(op, JitOp::AddLocalLocal { .. }) {
                    asm.add_rr(Reg::Rax, Reg::Rcx);
                } else {
                    asm.sub_rr(Reg::Rax, Reg::Rcx);
                }
                asm.jcc(Cc::O, deopt_lbl);
                asm.mov_mr(Reg::Rbx, slot_off(d), Reg::Rax);
            }
            JitOp::AddLocalConst { slot, imm } | JitOp::SubLocalConst { slot, imm } => {
                asm.mov_rm(Reg::Rax, Reg::Rbx, slot_off(slot));
                emit_fixnum_check(&mut asm, Reg::Rax, slot_fix(slot), safety_zero, deopt_lbl);
                if imm.is_fixnum() {
                    load_imm(&mut asm, Reg::Rcx, imm);
                    if matches!(op, JitOp::AddLocalConst { .. }) {
                        asm.add_rr(Reg::Rax, Reg::Rcx);
                    } else {
                        asm.sub_rr(Reg::Rax, Reg::Rcx);
                    }
                    asm.jcc(Cc::O, deopt_lbl);
                    asm.mov_mr(Reg::Rbx, slot_off(d), Reg::Rax);
                } else {
                    asm.jmp(deopt_lbl);
                }
            }
            JitOp::AddAssignLocal { dst, rhs } => {
                asm.mov_rm(Reg::Rax, Reg::Rbx, slot_off(dst));
                asm.mov_rm(Reg::Rcx, Reg::Rbx, slot_off(rhs));
                emit_fixnum_check(&mut asm, Reg::Rax, slot_fix(dst), safety_zero, deopt_lbl);
                emit_fixnum_check(&mut asm, Reg::Rcx, slot_fix(rhs), safety_zero, deopt_lbl);
                asm.add_rr(Reg::Rax, Reg::Rcx);
                asm.jcc(Cc::O, deopt_lbl);
                asm.mov_mr(Reg::Rbx, slot_off(dst), Reg::Rax);
            }
            JitOp::AddConstAssignLocal { dst, imm } | JitOp::SubConstAssignLocal { dst, imm } => {
                asm.mov_rm(Reg::Rax, Reg::Rbx, slot_off(dst));
                emit_fixnum_check(&mut asm, Reg::Rax, slot_fix(dst), safety_zero, deopt_lbl);
                if imm.is_fixnum() {
                    load_imm(&mut asm, Reg::Rcx, imm);
                    if matches!(op, JitOp::AddConstAssignLocal { .. }) {
                        asm.add_rr(Reg::Rax, Reg::Rcx);
                    } else {
                        asm.sub_rr(Reg::Rax, Reg::Rcx);
                    }
                    asm.jcc(Cc::O, deopt_lbl);
                    asm.mov_mr(Reg::Rbx, slot_off(dst), Reg::Rax);
                } else {
                    asm.jmp(deopt_lbl);
                }
            }
            JitOp::JumpIfNotCmpLocal {
                cmp,
                lhs,
                rhs,
                target,
            } => {
                asm.mov_rm(Reg::Rax, Reg::Rbx, slot_off(lhs));
                asm.mov_rm(Reg::Rcx, Reg::Rbx, slot_off(rhs));
                emit_fixnum_check(&mut asm, Reg::Rax, slot_fix(lhs), safety_zero, deopt_lbl);
                emit_fixnum_check(&mut asm, Reg::Rcx, slot_fix(rhs), safety_zero, deopt_lbl);
                asm.cmp_rr(Reg::Rax, Reg::Rcx);
                let taken_fall = asm.label();
                asm.jcc(jit_cmp_cc(cmp), taken_fall);
                asm.jmp(pc_labels[target as usize]);
                asm.bind(taken_fall);
            }
            JitOp::JumpIfNotCmpLocalConst {
                cmp,
                lhs,
                imm,
                target,
            } => {
                asm.mov_rm(Reg::Rax, Reg::Rbx, slot_off(lhs));
                emit_fixnum_check(&mut asm, Reg::Rax, slot_fix(lhs), safety_zero, deopt_lbl);
                if imm.is_fixnum() {
                    load_imm(&mut asm, Reg::Rcx, imm);
                    asm.cmp_rr(Reg::Rax, Reg::Rcx);
                    let taken_fall = asm.label();
                    asm.jcc(jit_cmp_cc(cmp), taken_fall);
                    asm.jmp(pc_labels[target as usize]);
                    asm.bind(taken_fall);
                } else {
                    asm.jmp(deopt_lbl);
                }
            }
            JitOp::Cons => {
                asm.mov32_rm(Reg::Rcx, Reg::R12, CTX_OFF_NURSERY_LEN);
                asm.mov32_rm(Reg::Rdx, Reg::R12, CTX_OFF_NURSERY_CAP);
                asm.cmp_rr(Reg::Rcx, Reg::Rdx);
                asm.jcc(Cc::Ae, deopt_lbl);
                asm.mov_rm(Reg::R8, Reg::R12, CTX_OFF_NURSERY_PTR);
                asm.mov_rr(Reg::R9, Reg::Rcx);
                asm.shl_ri8(Reg::R9, 4);
                asm.add_rr(Reg::R9, Reg::R8);
                asm.mov_rm(Reg::Rax, Reg::Rbx, slot_off(d - 2));
                asm.mov_rm(Reg::Rdx, Reg::Rbx, slot_off(d - 1));
                asm.mov_mr(Reg::R9, 0, Reg::Rax);
                asm.mov_mr(Reg::R9, 8, Reg::Rdx);
                asm.lea_rm(Reg::Rdx, Reg::Rcx, 1);
                asm.mov32_mr(Reg::R12, CTX_OFF_NURSERY_LEN, Reg::Rdx);
                asm.shl_ri8(Reg::Rcx, 32);
                asm.or_ri(Reg::Rcx, TAG_NURSERY_CONS as i32);
                asm.mov_mr(Reg::Rbx, slot_off(d - 2), Reg::Rcx);
            }
            JitOp::Car | JitOp::Cdr => {
                asm.mov_rm(Reg::Rax, Reg::Rbx, slot_off(d - 1));
                if !slot_cons(d - 1) && !safety_zero {
                    asm.mov_rr(Reg::Rcx, Reg::Rax);
                    asm.and_ri(Reg::Rcx, 0xF);
                    asm.cmp_ri(Reg::Rcx, i32::from(TAG_CONS));
                    asm.jcc(Cc::Ne, deopt_lbl);
                }
                asm.mov_rr(Reg::Rcx, Reg::Rax);
                asm.shr_ri8(Reg::Rcx, 32);
                asm.shl_ri8(Reg::Rcx, 4);
                asm.test_ri(Reg::Rax, 0x10);
                let is_old = asm.label();
                let loaded_base = asm.label();
                asm.jcc(Cc::E, is_old);
                asm.mov_rm(Reg::Rdx, Reg::R12, CTX_OFF_NURSERY_PTR);
                asm.jmp(loaded_base);
                asm.bind(is_old);
                asm.mov_rm(Reg::Rdx, Reg::R12, CTX_OFF_OLD_PTR);
                asm.bind(loaded_base);
                asm.add_rr(Reg::Rdx, Reg::Rcx);
                let field_off = if matches!(op, JitOp::Car) { 0 } else { 8 };
                asm.mov_rm(Reg::Rax, Reg::Rdx, field_off);
                asm.mov_mr(Reg::Rbx, slot_off(d - 1), Reg::Rax);
            }
            JitOp::CallSelf(argc) => {
                let a = u16::from(argc);
                let base = d.checked_sub(a)?;
                asm.lea_rm(Reg::Rdi, Reg::Rbx, slot_off(base));
                asm.mov_rr(Reg::Rsi, Reg::R12);
                asm.call_lbl(entry_lbl);
                load_imm(&mut asm, Reg::Rcx, Value::UNBOUND);
                asm.cmp_rr(Reg::Rax, Reg::Rcx);
                asm.jcc(Cc::E, deopt_lbl);
                asm.mov_mr(Reg::Rbx, slot_off(base), Reg::Rax);
            }
            JitOp::TailCallSelf(argc) => {
                let a = u16::from(argc);
                let base = d.checked_sub(a)?;
                for i in 0..a {
                    asm.mov_rm(Reg::Rax, Reg::Rbx, slot_off(base + i));
                    asm.mov_mr(Reg::Rbx, slot_off(i), Reg::Rax);
                }
                asm.jmp(body_lbl);
            }
            JitOp::CallExtern { callee_idx, argc } => {
                let a = u16::from(argc);
                let base = d.checked_sub(a)?;
                asm.mov32_rm(Reg::Rcx, Reg::R12, CTX_OFF_JIT_ENTRIES_LEN);
                asm.cmp_ri(Reg::Rcx, i32::from(callee_idx));
                asm.jcc(Cc::B, deopt_lbl);
                asm.cmp_ri(Reg::Rcx, i32::from(callee_idx));
                asm.jcc(Cc::E, deopt_lbl);
                asm.mov_rm(Reg::Rdx, Reg::R12, CTX_OFF_JIT_ENTRIES_PTR);
                asm.mov_rm(Reg::Rax, Reg::Rdx, i32::from(callee_idx) * 8);
                asm.cmp_ri(Reg::Rax, 0);
                asm.jcc(Cc::E, deopt_lbl);
                asm.lea_rm(Reg::Rdi, Reg::Rbx, slot_off(base));
                asm.mov_rr(Reg::Rsi, Reg::R12);
                asm.call_r(Reg::Rax);
                load_imm(&mut asm, Reg::Rcx, Value::UNBOUND);
                asm.cmp_rr(Reg::Rax, Reg::Rcx);
                asm.jcc(Cc::E, deopt_lbl);
                asm.mov_mr(Reg::Rbx, slot_off(base), Reg::Rax);
            }
            JitOp::HostCall {
                kind,
                argc,
                pushes,
                arg,
            } => {
                let a = u16::from(argc);
                let base = d.checked_sub(a)?;
                let out_slot_off = slot_off(layout.max_slots);
                asm.mov_rm(Reg::Rax, Reg::R12, CTX_OFF_HOST_FN);
                asm.cmp_ri(Reg::Rax, 0);
                asm.jcc(Cc::E, deopt_lbl);
                // Args: `(ctx, op_kind, op_arg, args_ptr, argc, out_val)` in `rdi, rsi, rdx, rcx, r8, r9`
                asm.mov_rr(Reg::Rdi, Reg::R12);
                asm.mov_ri64(Reg::Rsi, u64::from(kind));
                asm.mov_ri64(Reg::Rdx, arg);
                asm.lea_rm(Reg::Rcx, Reg::Rbx, slot_off(base));
                asm.mov_ri64(Reg::R8, u64::from(argc));
                asm.lea_rm(Reg::R9, Reg::Rbx, out_slot_off);
                asm.call_r(Reg::Rax);
                asm.test32_self(Reg::Rax);
                asm.jcc(Cc::Ne, deopt_lbl);
                if pushes > 0 {
                    asm.mov_rm(Reg::Rax, Reg::Rbx, out_slot_off);
                    asm.mov_mr(Reg::Rbx, slot_off(base), Reg::Rax);
                }
            }
            JitOp::ClearMV => {
                asm.mov_ri64(Reg::Rax, 0);
                asm.mov32_mr(Reg::R12, CTX_OFF_MV_ACTIVE, Reg::Rax);
            }
            JitOp::Aref => {
                let base = d.checked_sub(2)?;
                let out_slot_off = slot_off(layout.max_slots);
                let fb = asm.label();
                let done = asm.label();
                // Fast path: SimpleVector (`(vec & 0xF) == 4`, `desc.kind == 1`, `idx` fixnum in bounds)
                asm.mov_rm(Reg::Rax, Reg::Rbx, slot_off(base));
                asm.mov_rr(Reg::Rcx, Reg::Rax);
                asm.and_ri(Reg::Rcx, 0xF);
                asm.cmp_ri(Reg::Rcx, 4);
                asm.jcc(Cc::Ne, fb);
                asm.mov_rr(Reg::Rdx, Reg::Rax);
                asm.shr_ri8(Reg::Rdx, 32); // v_idx
                asm.mov32_rm(Reg::Rcx, Reg::R12, CTX_OFF_VEC_DESCS_LEN);
                asm.cmp_rr(Reg::Rdx, Reg::Rcx);
                asm.jcc(Cc::Ae, fb);
                asm.shl_ri8(Reg::Rdx, 4); // v_idx * 16
                asm.mov_rm(Reg::R8, Reg::R12, CTX_OFF_VEC_DESCS_PTR);
                asm.add_rr(Reg::R8, Reg::Rdx); // &descs[v_idx]
                asm.mov32_rm(Reg::Rcx, Reg::R8, 12); // kind
                asm.cmp_ri(Reg::Rcx, 1); // KIND_GENERAL
                asm.jcc(Cc::Ne, fb);
                asm.mov_rm(Reg::R9, Reg::Rbx, slot_off(base + 1)); // idx (tagged fixnum)
                asm.test_ri(Reg::R9, 7);
                asm.jcc(Cc::Ne, fb);
                asm.mov_rr(Reg::Rcx, Reg::R9);
                asm.sar_ri8(Reg::Rcx, 3); // untagged idx
                asm.mov32_rm(Reg::Rdx, Reg::R8, 8); // len
                asm.cmp_rr(Reg::Rcx, Reg::Rdx);
                asm.jcc(Cc::Ae, fb); // catches negative & >= len!
                asm.mov_rm(Reg::R8, Reg::R8, 0); // data_ptr
                asm.add_rr(Reg::R8, Reg::R9); // data_ptr + idx*8 (since r9 = idx<<3!)
                asm.mov_rm(Reg::Rax, Reg::R8, 0);
                asm.mov_mr(Reg::Rbx, slot_off(base), Reg::Rax);
                asm.jmp(done);
                asm.bind(fb);
                asm.mov_rm(Reg::Rax, Reg::R12, CTX_OFF_HOST_FN);
                asm.cmp_ri(Reg::Rax, 0);
                asm.jcc(Cc::E, deopt_lbl);
                asm.mov_rr(Reg::Rdi, Reg::R12);
                asm.mov_ri64(Reg::Rsi, u64::from(host_op::AREF));
                asm.mov_ri64(Reg::Rdx, 0);
                asm.lea_rm(Reg::Rcx, Reg::Rbx, slot_off(base));
                asm.mov_ri64(Reg::R8, 2);
                asm.lea_rm(Reg::R9, Reg::Rbx, out_slot_off);
                asm.call_r(Reg::Rax);
                asm.test32_self(Reg::Rax);
                asm.jcc(Cc::Ne, deopt_lbl);
                asm.mov_rm(Reg::Rax, Reg::Rbx, out_slot_off);
                asm.mov_mr(Reg::Rbx, slot_off(base), Reg::Rax);
                asm.bind(done);
            }
            JitOp::SetElem(elem_kind) => {
                let base = d.checked_sub(3)?;
                let out_slot_off = slot_off(layout.max_slots);
                let fb = asm.label();
                let done = asm.label();
                if elem_kind == 0 {
                    asm.mov_rm(Reg::Rax, Reg::Rbx, slot_off(base));
                    asm.mov_rr(Reg::Rcx, Reg::Rax);
                    asm.and_ri(Reg::Rcx, 0xF);
                    asm.cmp_ri(Reg::Rcx, 4);
                    asm.jcc(Cc::Ne, fb);
                    asm.mov_rr(Reg::Rdx, Reg::Rax);
                    asm.shr_ri8(Reg::Rdx, 32);
                    asm.mov32_rm(Reg::Rcx, Reg::R12, CTX_OFF_VEC_DESCS_LEN);
                    asm.cmp_rr(Reg::Rdx, Reg::Rcx);
                    asm.jcc(Cc::Ae, fb);
                    asm.shl_ri8(Reg::Rdx, 4);
                    asm.mov_rm(Reg::R8, Reg::R12, CTX_OFF_VEC_DESCS_PTR);
                    asm.add_rr(Reg::R8, Reg::Rdx);
                    asm.mov32_rm(Reg::Rcx, Reg::R8, 12);
                    asm.cmp_ri(Reg::Rcx, 1);
                    asm.jcc(Cc::Ne, fb);
                    asm.mov_rm(Reg::R9, Reg::Rbx, slot_off(base + 1));
                    asm.test_ri(Reg::R9, 7);
                    asm.jcc(Cc::Ne, fb);
                    asm.mov_rr(Reg::Rcx, Reg::R9);
                    asm.sar_ri8(Reg::Rcx, 3);
                    asm.mov32_rm(Reg::Rdx, Reg::R8, 8);
                    asm.cmp_rr(Reg::Rcx, Reg::Rdx);
                    asm.jcc(Cc::Ae, fb);
                    asm.mov_rm(Reg::R8, Reg::R8, 0);
                    asm.add_rr(Reg::R8, Reg::R9);
                    asm.mov_rm(Reg::Rax, Reg::Rbx, slot_off(base + 2));
                    asm.mov_mr(Reg::R8, 0, Reg::Rax);
                    asm.mov_mr(Reg::Rbx, slot_off(base), Reg::Rax);
                    asm.jmp(done);
                }
                asm.bind(fb);
                asm.mov_rm(Reg::Rax, Reg::R12, CTX_OFF_HOST_FN);
                asm.cmp_ri(Reg::Rax, 0);
                asm.jcc(Cc::E, deopt_lbl);
                asm.mov_rr(Reg::Rdi, Reg::R12);
                asm.mov_ri64(Reg::Rsi, u64::from(host_op::SET_ELEM));
                asm.mov_ri64(Reg::Rdx, u64::from(elem_kind));
                asm.lea_rm(Reg::Rcx, Reg::Rbx, slot_off(base));
                asm.mov_ri64(Reg::R8, 3);
                asm.lea_rm(Reg::R9, Reg::Rbx, out_slot_off);
                asm.call_r(Reg::Rax);
                asm.test32_self(Reg::Rax);
                asm.jcc(Cc::Ne, deopt_lbl);
                asm.mov_rm(Reg::Rax, Reg::Rbx, out_slot_off);
                asm.mov_mr(Reg::Rbx, slot_off(base), Reg::Rax);
                asm.bind(done);
            }
            JitOp::ConsStep {
                cur_slot,
                var_slot,
                target,
            } => {
                asm.mov_rm(Reg::Rax, Reg::Rbx, slot_off(cur_slot));
                asm.mov_rr(Reg::Rcx, Reg::Rax);
                asm.and_ri(Reg::Rcx, 0xF);
                asm.cmp_ri(Reg::Rcx, i32::from(TAG_CONS));
                asm.jcc(Cc::Ne, pc_labels[target as usize]);
                asm.mov_rr(Reg::Rcx, Reg::Rax);
                asm.shr_ri8(Reg::Rcx, 32);
                asm.shl_ri8(Reg::Rcx, 4);
                asm.test_ri(Reg::Rax, 0x10);
                let is_old = asm.label();
                let loaded = asm.label();
                asm.jcc(Cc::E, is_old);
                asm.mov_rm(Reg::Rdx, Reg::R12, CTX_OFF_NURSERY_PTR);
                asm.jmp(loaded);
                asm.bind(is_old);
                asm.mov_rm(Reg::Rdx, Reg::R12, CTX_OFF_OLD_PTR);
                asm.bind(loaded);
                asm.add_rr(Reg::Rdx, Reg::Rcx);
                asm.mov_rm(Reg::R8, Reg::Rdx, 0);
                asm.mov_rm(Reg::R9, Reg::Rdx, 8);
                asm.mov_mr(Reg::Rbx, slot_off(var_slot), Reg::R8);
                asm.mov_mr(Reg::Rbx, slot_off(cur_slot), Reg::R9);
            }
            JitOp::CallGeneric {
                argc,
                expected_cid0,
                callee_bc0,
                expected_cid1,
                callee_bc1,
                sym_raw,
            } => {
                let a = u16::from(argc);
                let base = d.checked_sub(a)?;
                let out_slot_off = slot_off(layout.max_slots);
                let miss = asm.label();
                let done = asm.label();
                let try_cid1 = asm.label();
                // Extract 24-bit ClassId from arg0 (`(val & 0xF) == 6`)
                asm.mov_rm(Reg::Rax, Reg::Rbx, slot_off(base));
                asm.mov_rr(Reg::Rcx, Reg::Rax);
                asm.and_ri(Reg::Rcx, 0xF);
                asm.cmp_ri(Reg::Rcx, 6);
                asm.jcc(Cc::Ne, miss);
                asm.shr_ri8(Reg::Rax, 8);
                asm.and_ri(Reg::Rax, 0x00FF_FFFF);
                asm.cmp_ri(Reg::Rax, expected_cid0 as i32);
                asm.jcc(Cc::Ne, try_cid1);
                asm.mov32_rm(Reg::Rcx, Reg::R12, CTX_OFF_JIT_ENTRIES_LEN);
                asm.cmp_ri(Reg::Rcx, i32::from(callee_bc0));
                asm.jcc(Cc::B, miss);
                asm.cmp_ri(Reg::Rcx, i32::from(callee_bc0));
                asm.jcc(Cc::E, miss);
                asm.mov_rm(Reg::Rdx, Reg::R12, CTX_OFF_JIT_ENTRIES_PTR);
                asm.mov_rm(Reg::Rax, Reg::Rdx, i32::from(callee_bc0) * 8);
                asm.cmp_ri(Reg::Rax, 0);
                asm.jcc(Cc::E, miss);
                asm.lea_rm(Reg::Rdi, Reg::Rbx, slot_off(base));
                asm.mov_rr(Reg::Rsi, Reg::R12);
                asm.call_r(Reg::Rax);
                load_imm(&mut asm, Reg::Rcx, Value::UNBOUND);
                asm.cmp_rr(Reg::Rax, Reg::Rcx);
                asm.jcc(Cc::E, miss);
                asm.mov_mr(Reg::Rbx, slot_off(base), Reg::Rax);
                asm.jmp(done);

                asm.bind(try_cid1);
                if expected_cid1 != u32::MAX {
                    asm.cmp_ri(Reg::Rax, expected_cid1 as i32);
                    asm.jcc(Cc::Ne, miss);
                    asm.mov32_rm(Reg::Rcx, Reg::R12, CTX_OFF_JIT_ENTRIES_LEN);
                    asm.cmp_ri(Reg::Rcx, i32::from(callee_bc1));
                    asm.jcc(Cc::B, miss);
                    asm.cmp_ri(Reg::Rcx, i32::from(callee_bc1));
                    asm.jcc(Cc::E, miss);
                    asm.mov_rm(Reg::Rdx, Reg::R12, CTX_OFF_JIT_ENTRIES_PTR);
                    asm.mov_rm(Reg::Rax, Reg::Rdx, i32::from(callee_bc1) * 8);
                    asm.cmp_ri(Reg::Rax, 0);
                    asm.jcc(Cc::E, miss);
                    asm.lea_rm(Reg::Rdi, Reg::Rbx, slot_off(base));
                    asm.mov_rr(Reg::Rsi, Reg::R12);
                    asm.call_r(Reg::Rax);
                    load_imm(&mut asm, Reg::Rcx, Value::UNBOUND);
                    asm.cmp_rr(Reg::Rax, Reg::Rcx);
                    asm.jcc(Cc::E, miss);
                    asm.mov_mr(Reg::Rbx, slot_off(base), Reg::Rax);
                    asm.jmp(done);
                }

                asm.bind(miss);
                asm.mov_rm(Reg::Rax, Reg::R12, CTX_OFF_HOST_FN);
                asm.cmp_ri(Reg::Rax, 0);
                asm.jcc(Cc::E, deopt_lbl);
                asm.mov_rr(Reg::Rdi, Reg::R12);
                asm.mov_ri64(Reg::Rsi, u64::from(host_op::CALL_GLOBAL));
                asm.mov_ri64(Reg::Rdx, u64::from(sym_raw));
                asm.lea_rm(Reg::Rcx, Reg::Rbx, slot_off(base));
                asm.mov_ri64(Reg::R8, u64::from(argc));
                asm.lea_rm(Reg::R9, Reg::Rbx, out_slot_off);
                asm.call_r(Reg::Rax);
                asm.test32_self(Reg::Rax);
                asm.jcc(Cc::Ne, deopt_lbl);
                asm.mov_rm(Reg::Rax, Reg::Rbx, out_slot_off);
                asm.mov_mr(Reg::Rbx, slot_off(base), Reg::Rax);
                asm.bind(done);
            }
            JitOp::InstanceSlotGet(slot_idx) => {
                let base = d.checked_sub(1)?;
                let miss = asm.label();
                let done = asm.label();
                asm.mov_rm(Reg::Rax, Reg::Rbx, slot_off(base));
                asm.mov_rr(Reg::Rcx, Reg::Rax);
                asm.and_ri(Reg::Rcx, 0xF);
                asm.cmp_ri(Reg::Rcx, 6);
                asm.jcc(Cc::Ne, miss);
                asm.shr_ri8(Reg::Rax, 32); // inst_idx
                asm.mov32_rm(Reg::Rcx, Reg::R12, CTX_OFF_INST_DESCS_LEN);
                asm.cmp_rr(Reg::Rax, Reg::Rcx);
                asm.jcc(Cc::Ae, miss);
                asm.shl_ri8(Reg::Rax, 4); // inst_idx * 16
                asm.mov_rm(Reg::Rdx, Reg::R12, CTX_OFF_INST_DESCS_PTR);
                asm.add_rr(Reg::Rdx, Reg::Rax);
                asm.mov32_rm(Reg::Rcx, Reg::Rdx, 8); // slots_len
                asm.cmp_ri(Reg::Rcx, i32::from(slot_idx));
                asm.jcc(Cc::B, miss);
                asm.cmp_ri(Reg::Rcx, i32::from(slot_idx));
                asm.jcc(Cc::E, miss);
                asm.mov_rm(Reg::Rdx, Reg::Rdx, 0); // slots_ptr
                asm.mov_rm(Reg::Rax, Reg::Rdx, i32::from(slot_idx) * 8);
                load_imm(&mut asm, Reg::Rcx, Value::UNBOUND);
                asm.cmp_rr(Reg::Rax, Reg::Rcx);
                asm.jcc(Cc::E, miss);
                asm.mov_mr(Reg::Rbx, slot_off(base), Reg::Rax);
                asm.jmp(done);
                asm.bind(miss);
                asm.jmp(deopt_lbl);
                asm.bind(done);
            }
            JitOp::GetGlobal(sym_raw) => {
                asm.mov32_rm(Reg::Rcx, Reg::R12, CTX_OFF_SYMBOLS_LEN);
                asm.cmp_ri(Reg::Rcx, sym_raw as i32);
                asm.jcc(Cc::B, deopt_lbl);
                asm.cmp_ri(Reg::Rcx, sym_raw as i32);
                asm.jcc(Cc::E, deopt_lbl);
                asm.mov_rm(Reg::Rdx, Reg::R12, CTX_OFF_SYMBOLS_PTR);
                asm.mov_ri64(Reg::Rax, u64::from(sym_raw) << 6);
                asm.add_rr(Reg::Rdx, Reg::Rax);
                asm.mov_rm(Reg::Rax, Reg::Rdx, 0);
                load_imm(&mut asm, Reg::Rcx, Value::UNBOUND);
                asm.cmp_rr(Reg::Rax, Reg::Rcx);
                asm.jcc(Cc::E, deopt_lbl);
                asm.mov_mr(Reg::Rbx, slot_off(d), Reg::Rax);
            }
            JitOp::SetGlobal(sym_raw) => {
                asm.mov32_rm(Reg::Rcx, Reg::R12, CTX_OFF_SYMBOLS_LEN);
                asm.cmp_ri(Reg::Rcx, sym_raw as i32);
                asm.jcc(Cc::B, deopt_lbl);
                asm.cmp_ri(Reg::Rcx, sym_raw as i32);
                asm.jcc(Cc::E, deopt_lbl);
                asm.mov_rm(Reg::Rdx, Reg::R12, CTX_OFF_SYMBOLS_PTR);
                asm.mov_ri64(Reg::Rax, u64::from(sym_raw) << 6);
                asm.add_rr(Reg::Rdx, Reg::Rax);
                asm.mov_rm(Reg::Rax, Reg::Rbx, slot_off(d - 1));
                asm.mov_mr(Reg::Rdx, 0, Reg::Rax);
            }
            _ => return None,
        }
    }

    // Fallback return / Deopt stub
    asm.bind(deopt_lbl);
    load_imm(&mut asm, Reg::Rax, Value::UNBOUND);
    asm.bind(epilogue_lbl);
    asm.add_ri(Reg::Rsp, frame_bytes);
    asm.pop(Reg::R15);
    asm.pop(Reg::R14);
    asm.pop(Reg::R13);
    asm.pop(Reg::R12);
    asm.pop(Reg::Rbx);
    asm.pop(Reg::Rbp);
    asm.ret();

    // Direct entry trampoline for `internal_entry_addr()` -> simply forwards to C entry at offset 0.
    let internal_entry_offset = asm.bytes.len();
    asm.jmp(entry_lbl);

    let bytes = asm.finalize()?;
    Some(X86_64CodeBuf {
        bytes,
        internal_entry_offset,
    })
}

/// Compile `program` into executable x86-64 machine code on `x86_64` hosts.
#[cfg(target_arch = "x86_64")]
#[must_use]
pub fn compile_x86_64(
    program: &JitProgram,
    layout: &VerifiedLayout,
    min_arity: u16,
    safety_zero: bool,
    builtins: &FastBuiltinIds,
) -> Option<Arc<JitCode>> {
    const PROT_READ: i32 = 1;
    const PROT_WRITE: i32 = 2;
    const PROT_EXEC: i32 = 4;
    const MAP_PRIVATE: i32 = 0x0002;
    #[cfg(target_os = "macos")]
    const MAP_ANON: i32 = 0x1000;
    #[cfg(not(target_os = "macos"))]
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
    }

    let buf = emit_x86_64_bytes(program, layout, min_arity, safety_zero, builtins)?;
    let code_bytes = buf.bytes.len();
    let alloc_len = code_bytes.max(16384).next_multiple_of(16384);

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
        std::ptr::copy_nonoverlapping(buf.bytes.as_ptr(), ptr.cast::<u8>(), code_bytes);
        if mprotect(ptr, alloc_len, PROT_READ | PROT_EXEC) != 0 {
            let _ = munmap(ptr, alloc_len);
            return None;
        }
        let entry: unsafe extern "C" fn(*const u64, *mut JitRuntimeCtx) -> u64 =
            std::mem::transmute(ptr);
        let internal_entry = ptr.cast::<u8>().add(buf.internal_entry_offset) as usize;
        Some(Arc::new(JitCode {
            ptr,
            len: alloc_len,
            min_arity,
            max_arity: program.arity,
            entry,
            internal_entry,
            code_bytes,
        }))
    }
}

#[cfg(target_arch = "x86_64")]
pub(crate) unsafe fn munmap_jit(ptr: *mut c_void, len: usize) {
    unsafe extern "C" {
        fn munmap(addr: *mut c_void, len: usize) -> i32;
    }
    unsafe {
        let _ = munmap(ptr, len);
    }
}
