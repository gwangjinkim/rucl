//! Safe-API Native ARM64 Regex JIT Compiler (`crates/rucl-jit/src/regex_arm64.rs`).
//!
//! Compiles deterministic ASCII regex sequences directly into native ARM64 machine code with
//! zero `match` dispatch loop, zero heap allocation, and 1-instruction capture recording.
//! Keeps `#![forbid(unsafe_code)]` intact in `rucl-vm`.

use std::ffi::c_void;
use std::sync::Arc;

/// Flat deterministic regex opcode understood by the ARM64 regex JIT.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum RegexJitOp {
    /// Match exact ASCII byte.
    Byte(u8),
    /// Match single ASCII byte in 128-bit bitmask.
    Mask([u64; 2]),
    /// Greedily match `>= min` ASCII bytes in 128-bit bitmask (caller verified disjointness).
    RepeatMaskDisjoint { mask: [u64; 2], min: u16 },
    /// Require `pos == 0`.
    StartAnchor,
    /// Require `pos == end`.
    EndAnchor,
    /// Record capture `idx` start offset (`caps_out[idx*2] = pos`).
    CaptureStart(u8),
    /// Record capture `idx` end offset (`caps_out[idx*2 + 1] = pos`).
    CaptureEnd(u8),
    /// Save `pos` into `x14` before trying an alternation branch.
    SavePos,
    /// Restore `pos` from `x14` when entering the next alternation branch.
    RestorePos,
    /// Set branch-failure target to `target_op` (paired with `SavePos` / `RestorePos` / `EndAlt`).
    SetFailOp(u32),
    /// Clear branch-failure target back to the global mismatch return (`-1`).
    ClearFail,
    /// Unconditional jump to `target_op`.
    JumpOp(u32),
}

/// Immutable compiled ARM64 regex function handle.
pub struct CompiledRegexJit {
    ptr: *mut c_void,
    alloc_len: usize,
    entry: unsafe extern "C" fn(*const u8, usize, usize, *mut i64) -> i64,
}

// SAFETY: Emitted machine code is immutable/read-only-exec after sealing and stateless per call.
unsafe impl Send for CompiledRegexJit {}
unsafe impl Sync for CompiledRegexJit {}

impl Drop for CompiledRegexJit {
    fn drop(&mut self) {
        if !self.ptr.is_null() && self.alloc_len > 0 {
            unsafe extern "C" {
                fn munmap(addr: *mut c_void, len: usize) -> i32;
            }
            unsafe {
                munmap(self.ptr, self.alloc_len);
            }
        }
    }
}

impl CompiledRegexJit {
    /// Execute compiled native regex on `bytes[start..end]`, writing capture offsets into `caps`
    /// (`caps.len() >= num_captures * 2`). Returns `Some(match_end)` or `None`.
    #[inline]
    pub fn exec(&self, bytes: &[u8], start: usize, end: usize, caps: &mut [i64]) -> Option<usize> {
        let len = end.min(bytes.len());
        // SAFETY: Entry matches `extern "C" fn(bytes_ptr, end, start, caps_out) -> i64`.
        let res = unsafe { (self.entry)(bytes.as_ptr(), len, start, caps.as_mut_ptr()) };
        if res >= 0 {
            Some(res as usize)
        } else {
            None
        }
    }
}

#[inline]
const fn enc_movz(rd: u8, imm16: u16, hw: u8) -> u32 {
    0xD280_0000 | ((hw as u32) << 21) | ((imm16 as u32) << 5) | (rd as u32)
}

#[inline]
const fn enc_movk(rd: u8, imm16: u16, hw: u8) -> u32 {
    0xF280_0000 | ((hw as u32) << 21) | ((imm16 as u32) << 5) | (rd as u32)
}

#[inline]
const fn enc_mov_reg(rd: u8, rm: u8) -> u32 {
    0xAA00_03E0 | ((rm as u32) << 16) | (rd as u32)
}

#[inline]
const fn enc_movn(rd: u8, imm16: u16, hw: u8) -> u32 {
    0x9280_0000 | ((hw as u32) << 21) | ((imm16 as u32) << 5) | (rd as u32)
}

#[inline]
const fn enc_add_imm12(rd: u8, rn: u8, imm12: u16) -> u32 {
    0x9100_0000 | ((imm12 as u32) << 10) | ((rn as u32) << 5) | (rd as u32)
}

#[inline]
const fn enc_sub_reg(rd: u8, rn: u8, rm: u8) -> u32 {
    0xCB00_0000 | ((rm as u32) << 16) | ((rn as u32) << 5) | (rd as u32)
}

#[inline]
const fn enc_cmp_reg(rn: u8, rm: u8) -> u32 {
    0xEB00_001F | ((rm as u32) << 16) | ((rn as u32) << 5)
}

#[inline]
const fn enc_cmp_imm12(rn: u8, imm12: u16) -> u32 {
    0xF100_001F | ((imm12 as u32) << 10) | ((rn as u32) << 5)
}

#[inline]
const fn enc_ldrb_reg(rt: u8, rn: u8, rm: u8) -> u32 {
    0x3860_6800 | ((rm as u32) << 16) | ((rn as u32) << 5) | (rt as u32)
}

#[inline]
const fn enc_str_uimm(rt: u8, rn: u8, byte_off: u16) -> u32 {
    0xF900_0000 | (((byte_off / 8) as u32) << 10) | ((rn as u32) << 5) | (rt as u32)
}

#[inline]
const fn enc_lsrv(rd: u8, rn: u8, rm: u8) -> u32 {
    0x9AC0_2400 | ((rm as u32) << 16) | ((rn as u32) << 5) | (rd as u32)
}

#[inline]
const fn enc_csel_hi(rd: u8, rn: u8, rm: u8) -> u32 {
    // CSEL rd, rn, rm, LS (pick `hi` when byte >= 64, i.e. NOT LS) -> use HS (cond=2)
    0x9A80_2000 | ((rm as u32) << 16) | ((rn as u32) << 5) | (rd as u32)
}

#[inline]
const fn enc_and_imm63(rd: u8, rn: u8) -> u32 {
    // AND rd, rn, #63 (N=1, immr=0, imms=5)
    0x9240_1400 | ((rn as u32) << 5) | (rd as u32)
}

#[inline]
const fn enc_tbnz(rt: u8, bit: u8, off: i32) -> u32 {
    let b5 = ((bit >> 5) as u32) << 31;
    let b40 = ((bit & 31) as u32) << 19;
    0x3700_0000 | b5 | b40 | (((off as u32) & 0x3FFF) << 5) | (rt as u32)
}

#[inline]
const fn enc_tbz(rt: u8, bit: u8, off: i32) -> u32 {
    let b5 = ((bit >> 5) as u32) << 31;
    let b40 = ((bit & 31) as u32) << 19;
    0x3600_0000 | b5 | b40 | (((off as u32) & 0x3FFF) << 5) | (rt as u32)
}

#[inline]
const fn enc_b_off(off: i32) -> u32 {
    0x1400_0000 | ((off as u32) & 0x03FF_FFFF)
}

#[inline]
const fn enc_b_cond(cond: u8, off: i32) -> u32 {
    0x5400_0000 | (((off as u32) & 0x0007_FFFF) << 5) | (cond as u32)
}

const COND_NE: u8 = 0x1;
const COND_HS: u8 = 0x2;
const COND_LO: u8 = 0x3;

const RET: u32 = 0xD65F_03C0;

fn emit_mov_u64(code: &mut Vec<u32>, rd: u8, val: u64) {
    code.push(enc_movz(rd, val as u16, 0));
    if (val >> 16) as u16 != 0 {
        code.push(enc_movk(rd, (val >> 16) as u16, 1));
    }
    if (val >> 32) as u16 != 0 {
        code.push(enc_movk(rd, (val >> 32) as u16, 2));
    }
    if (val >> 48) as u16 != 0 {
        code.push(enc_movk(rd, (val >> 48) as u16, 3));
    }
}

/// Emit mask test: leaves `bit = (mask >> (b & 63)) & 1` in `x11` bit 0 (clobbers x11, x12, x13).
fn emit_mask_test(code: &mut Vec<u32>, b_reg: u8, mask: [u64; 2]) {
    let hi_only = mask[0] == 0;
    let lo_only = mask[1] == 0;
    if lo_only {
        emit_mov_u64(code, 11, mask[0]);
        code.push(enc_cmp_imm12(b_reg, 64));
        // If b >= 64, select 0.
        code.push(enc_movz(12, 0, 0));
        code.push(enc_csel_hi(11, 12, 11));
    } else if hi_only {
        emit_mov_u64(code, 12, mask[1]);
        code.push(enc_cmp_imm12(b_reg, 64));
        code.push(enc_movz(11, 0, 0));
        code.push(enc_csel_hi(11, 12, 11));
    } else {
        emit_mov_u64(code, 11, mask[0]);
        emit_mov_u64(code, 12, mask[1]);
        code.push(enc_cmp_imm12(b_reg, 64));
        code.push(enc_csel_hi(11, 12, 11));
    }
    code.push(enc_and_imm63(13, b_reg));
    code.push(enc_lsrv(11, 11, 13));
}

#[derive(Copy, Clone)]
enum FailPatch {
    GlobalFail,
    Op(u32),
}

/// Compile a slice of `RegexJitOp` into executable ARM64 machine code.
///
/// Returns `None` on non-ARM64 targets or if an opcode/offset exceeds encoding limits.
#[cfg(target_arch = "aarch64")]
pub fn compile_regex_arm64(ops: &[RegexJitOp]) -> Option<Arc<CompiledRegexJit>> {
    if ops.is_empty() || ops.len() > 256 {
        return None;
    }
    let mut code: Vec<u32> = Vec::with_capacity(ops.len() * 10 + 16);
    let mut op_offsets = vec![0_usize; ops.len() + 1];
    let mut cond_patches: Vec<(usize, u8, FailPatch)> = Vec::new();
    let mut jump_patches: Vec<(usize, FailPatch)> = Vec::new();
    let mut tbz_patches: Vec<(usize, FailPatch)> = Vec::new();
    let mut cur_fail = FailPatch::GlobalFail;

    // Registers: x0=bytes_ptr, x1=end, x2=pos, x3=caps_out, x14=saved_pos.
    for (idx, &op) in ops.iter().enumerate() {
        op_offsets[idx] = code.len();
        match op {
            RegexJitOp::Byte(b) => {
                if b >= 128 {
                    return None;
                }
                code.push(enc_cmp_reg(2, 1));
                cond_patches.push((code.len(), COND_HS, cur_fail));
                code.push(0);
                code.push(enc_ldrb_reg(9, 0, 2));
                code.push(enc_cmp_imm12(9, u16::from(b)));
                cond_patches.push((code.len(), COND_NE, cur_fail));
                code.push(0);
                code.push(enc_add_imm12(2, 2, 1));
            }
            RegexJitOp::Mask(mask) => {
                code.push(enc_cmp_reg(2, 1));
                cond_patches.push((code.len(), COND_HS, cur_fail));
                code.push(0);
                code.push(enc_ldrb_reg(9, 0, 2));
                emit_mask_test(&mut code, 9, mask);
                tbz_patches.push((code.len(), cur_fail));
                code.push(0);
                code.push(enc_add_imm12(2, 2, 1));
            }
            RegexJitOp::RepeatMaskDisjoint { mask, min } => {
                // Save start pos in x10.
                code.push(enc_mov_reg(10, 2));
                let loop_hdr = code.len();
                code.push(enc_cmp_reg(2, 1));
                let br_end = code.len();
                code.push(0); // b.hs done
                code.push(enc_ldrb_reg(9, 0, 2));
                // Test mask; if 0, exit loop.
                emit_mask_test(&mut code, 9, mask);
                let br_exit = code.len();
                code.push(0); // tbz x11, #0, done
                code.push(enc_add_imm12(2, 2, 1));
                let back_off = loop_hdr as i32 - code.len() as i32;
                code.push(enc_b_off(back_off));
                let done = code.len();
                code[br_end] = enc_b_cond(COND_HS, done as i32 - br_end as i32);
                code[br_exit] = enc_tbz(11, 0, done as i32 - br_exit as i32);
                if min > 0 {
                    code.push(enc_sub_reg(9, 2, 10));
                    code.push(enc_cmp_imm12(9, min));
                    cond_patches.push((code.len(), COND_LO, cur_fail));
                    code.push(0);
                }
            }
            RegexJitOp::StartAnchor => {
                let p = code.len();
                tbz_patches.push((usize::MAX, cur_fail)); // sentinel popped below
                let _ = tbz_patches.pop();
                code.push(0);
                // Use tbnz? Simpler: cmp x2, #0; b.ne fail.
                code[p] = enc_cmp_imm12(2, 0);
                cond_patches.push((code.len(), COND_NE, cur_fail));
                code.push(0);
            }
            RegexJitOp::EndAnchor => {
                code.push(enc_cmp_reg(2, 1));
                cond_patches.push((code.len(), COND_NE, cur_fail));
                code.push(0);
            }
            RegexJitOp::CaptureStart(ci) => {
                let off = u16::from(ci) * 16;
                if off > 4096 {
                    return None;
                }
                code.push(enc_str_uimm(2, 3, off));
            }
            RegexJitOp::CaptureEnd(ci) => {
                let off = u16::from(ci) * 16 + 8;
                if off > 4096 {
                    return None;
                }
                code.push(enc_str_uimm(2, 3, off));
            }
            RegexJitOp::SavePos => {
                code.push(enc_mov_reg(14, 2));
            }
            RegexJitOp::RestorePos => {
                code.push(enc_mov_reg(2, 14));
            }
            RegexJitOp::SetFailOp(t) => {
                if t as usize > ops.len() {
                    return None;
                }
                cur_fail = FailPatch::Op(t);
            }
            RegexJitOp::ClearFail => {
                cur_fail = FailPatch::GlobalFail;
            }
            RegexJitOp::JumpOp(t) => {
                if t as usize > ops.len() {
                    return None;
                }
                jump_patches.push((code.len(), FailPatch::Op(t)));
                code.push(0);
            }
        }
    }
    op_offsets[ops.len()] = code.len();
    // Success epilogue: return pos (`x2`).
    code.push(enc_mov_reg(0, 2));
    code.push(RET);

    // Global failure epilogue: return -1.
    let fail_lbl = code.len();
    code.push(enc_movn(0, 0, 0));
    code.push(RET);

    let resolve = |target: FailPatch| -> usize {
        match target {
            FailPatch::GlobalFail => fail_lbl,
            FailPatch::Op(t) => op_offsets[t as usize],
        }
    };
    for (pc, cond, tgt) in cond_patches {
        let off = resolve(tgt) as i32 - pc as i32;
        code[pc] = enc_b_cond(cond, off);
    }
    for (pc, tgt) in jump_patches {
        let off = resolve(tgt) as i32 - pc as i32;
        code[pc] = enc_b_off(off);
    }
    for (pc, tgt) in tbz_patches {
        let off = resolve(tgt) as i32 - pc as i32;
        if !(-8192..=8191).contains(&off) {
            return None;
        }
        code[pc] = enc_tbz(11, 0, off);
    }

    let _ = enc_tbnz;
    alloc_and_seal_regex_jit(&code)
}

#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
fn alloc_and_seal_regex_jit(words: &[u32]) -> Option<Arc<CompiledRegexJit>> {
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
        let entry: unsafe extern "C" fn(*const u8, usize, usize, *mut i64) -> i64 =
            std::mem::transmute(ptr);
        Some(Arc::new(CompiledRegexJit {
            ptr,
            alloc_len,
            entry,
        }))
    }
}

#[cfg(all(target_arch = "aarch64", not(target_os = "macos")))]
fn alloc_and_seal_regex_jit(_words: &[u32]) -> Option<Arc<CompiledRegexJit>> {
    None
}

#[cfg(not(target_arch = "aarch64"))]
pub fn compile_regex_arm64(_ops: &[RegexJitOp]) -> Option<Arc<CompiledRegexJit>> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn regex_arm64_matches_digits_and_captures() {
        let mut digit_mask = [0_u64; 2];
        for b in b'0'..=b'9' {
            digit_mask[(b / 64) as usize] |= 1_u64 << (b % 64);
        }
        // ^(\d+):(\d+)$
        let ops = [
            RegexJitOp::StartAnchor,
            RegexJitOp::CaptureStart(0),
            RegexJitOp::RepeatMaskDisjoint {
                mask: digit_mask,
                min: 1,
            },
            RegexJitOp::CaptureEnd(0),
            RegexJitOp::Byte(b':'),
            RegexJitOp::CaptureStart(1),
            RegexJitOp::RepeatMaskDisjoint {
                mask: digit_mask,
                min: 1,
            },
            RegexJitOp::CaptureEnd(1),
            RegexJitOp::EndAnchor,
        ];
        let Some(jit) = compile_regex_arm64(&ops) else {
            return;
        };
        let mut caps = [-1_i64; 4];
        assert_eq!(jit.exec(b"123:4567", 0, 8, &mut caps), Some(8));
        assert_eq!(caps, [0, 3, 4, 8]);
        assert_eq!(jit.exec(b"123:abc", 0, 7, &mut caps), None);
    }
}
