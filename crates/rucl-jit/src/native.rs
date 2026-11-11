use rucl_core::Value;
use std::sync::Arc;

/// Integer / numeric comparison kind supported by the Tier-2 JIT.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum JitCmp {
    Le,
    Lt,
    Ge,
    Gt,
    NumEq,
}

/// Self-contained, side-effect-free JIT bytecode operation.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum JitOp {
    Const(Value),
    Nil,
    True,
    Dup,
    Pop,
    GetLocal(u16),
    SetLocal(u16),
    PopSetLocal(u16),
    Jump(u32),
    JumpIfNil(u32),
    JumpIfTruthy(u32),
    Add2,
    Sub2,
    Mul2,
    Cmp2(JitCmp),
    Eq2,
    Not,
    AddLocalLocal {
        lhs: u16,
        rhs: u16,
    },
    SubLocalLocal {
        lhs: u16,
        rhs: u16,
    },
    AddLocalConst {
        slot: u16,
        imm: Value,
    },
    SubLocalConst {
        slot: u16,
        imm: Value,
    },
    AddAssignLocal {
        dst: u16,
        rhs: u16,
    },
    AddConstAssignLocal {
        dst: u16,
        imm: Value,
    },
    SubConstAssignLocal {
        dst: u16,
        imm: Value,
    },
    JumpIfNotCmpLocal {
        cmp: JitCmp,
        lhs: u16,
        rhs: u16,
        target: u32,
    },
    JumpIfNotCmpLocalConst {
        cmp: JitCmp,
        lhs: u16,
        imm: Value,
        target: u32,
    },
    CallSelf(u8),
    TailCallSelf(u8),
    TrimLocals(u16),
    Truncate(u16),
    Return,
}

impl JitOp {
    #[must_use]
    pub const fn branch_target(&self) -> Option<u32> {
        match *self {
            Self::Jump(t)
            | Self::JumpIfNil(t)
            | Self::JumpIfTruthy(t)
            | Self::JumpIfNotCmpLocal { target: t, .. }
            | Self::JumpIfNotCmpLocalConst { target: t, .. } => Some(t),
            _ => None,
        }
    }
}

/// Pure function chunk lowered for native Tier-2 compilation.
#[derive(Clone, Debug)]
pub struct JitProgram {
    pub arity: u16,
    pub ops: Vec<JitOp>,
}

/// Verified operand stack depth at every instruction plus maximum frame slot usage.
#[derive(Clone, Debug)]
pub struct VerifiedLayout {
    pub depths: Vec<Option<u16>>,
    pub max_slots: u16,
}

/// Compute static stack depths across branches and fail cleanly on uneven joins or invalid stacks.
#[must_use]
pub fn verify_layout(program: &JitProgram) -> Option<VerifiedLayout> {
    let len = program.ops.len();
    if len == 0 || program.arity > 8 {
        return None;
    }
    let mut depths = vec![None; len];
    let mut work = Vec::with_capacity(16);
    depths[0] = Some(program.arity);
    work.push((0_usize, program.arity));
    let mut max_slots = program.arity;

    let visit_edge = |target: usize,
                      d: u16,
                      depths: &mut [Option<u16>],
                      work: &mut Vec<(usize, u16)>|
     -> Option<()> {
        if target >= depths.len() {
            return None;
        }
        match depths[target] {
            Some(prev) if prev != d => return None,
            Some(_) => {}
            None => {
                depths[target] = Some(d);
                work.push((target, d));
            }
        }
        Some(())
    };

    while let Some((pc, d)) = work.pop() {
        max_slots = max_slots.max(d);
        let op = program.ops[pc];
        match op {
            JitOp::Const(_) | JitOp::Nil | JitOp::True | JitOp::Dup | JitOp::GetLocal(_) => {
                if matches!(op, JitOp::Dup) && d == 0 {
                    return None;
                }
                if let JitOp::GetLocal(s) = op
                    && s >= d
                {
                    return None;
                }
                let nd = d + 1;
                max_slots = max_slots.max(nd);
                visit_edge(pc + 1, nd, &mut depths, &mut work)?;
            }
            JitOp::Pop => {
                if d == 0 {
                    return None;
                }
                visit_edge(pc + 1, d - 1, &mut depths, &mut work)?;
            }
            JitOp::SetLocal(s) => {
                if d == 0 || s >= d {
                    return None;
                }
                visit_edge(pc + 1, d, &mut depths, &mut work)?;
            }
            JitOp::PopSetLocal(s) => {
                if d == 0 || s >= d - 1 {
                    return None;
                }
                visit_edge(pc + 1, d - 1, &mut depths, &mut work)?;
            }
            JitOp::Add2 | JitOp::Sub2 | JitOp::Mul2 | JitOp::Cmp2(_) | JitOp::Eq2 => {
                if d < 2 {
                    return None;
                }
                visit_edge(pc + 1, d - 1, &mut depths, &mut work)?;
            }
            JitOp::Not => {
                if d == 0 {
                    return None;
                }
                visit_edge(pc + 1, d, &mut depths, &mut work)?;
            }
            JitOp::AddLocalLocal { lhs, rhs } | JitOp::SubLocalLocal { lhs, rhs } => {
                if lhs >= d || rhs >= d {
                    return None;
                }
                let nd = d + 1;
                max_slots = max_slots.max(nd);
                visit_edge(pc + 1, nd, &mut depths, &mut work)?;
            }
            JitOp::AddLocalConst { slot, .. } | JitOp::SubLocalConst { slot, .. } => {
                if slot >= d {
                    return None;
                }
                let nd = d + 1;
                max_slots = max_slots.max(nd);
                visit_edge(pc + 1, nd, &mut depths, &mut work)?;
            }
            JitOp::AddAssignLocal { dst, rhs } => {
                if dst >= d || rhs >= d {
                    return None;
                }
                visit_edge(pc + 1, d, &mut depths, &mut work)?;
            }
            JitOp::AddConstAssignLocal { dst, .. } | JitOp::SubConstAssignLocal { dst, .. } => {
                if dst >= d {
                    return None;
                }
                visit_edge(pc + 1, d, &mut depths, &mut work)?;
            }
            JitOp::Jump(target) => {
                visit_edge(target as usize, d, &mut depths, &mut work)?;
            }
            JitOp::JumpIfNil(target) | JitOp::JumpIfTruthy(target) => {
                if d == 0 {
                    return None;
                }
                visit_edge(pc + 1, d - 1, &mut depths, &mut work)?;
                visit_edge(target as usize, d - 1, &mut depths, &mut work)?;
            }
            JitOp::JumpIfNotCmpLocal {
                lhs, rhs, target, ..
            } => {
                if lhs >= d || rhs >= d {
                    return None;
                }
                visit_edge(pc + 1, d, &mut depths, &mut work)?;
                visit_edge(target as usize, d, &mut depths, &mut work)?;
            }
            JitOp::JumpIfNotCmpLocalConst { lhs, target, .. } => {
                if lhs >= d {
                    return None;
                }
                visit_edge(pc + 1, d, &mut depths, &mut work)?;
                visit_edge(target as usize, d, &mut depths, &mut work)?;
            }
            JitOp::CallSelf(argc) => {
                if u16::from(argc) != program.arity || d < program.arity {
                    return None;
                }
                visit_edge(pc + 1, d - program.arity + 1, &mut depths, &mut work)?;
            }
            JitOp::TailCallSelf(argc) => {
                if u16::from(argc) != program.arity || d < program.arity {
                    return None;
                }
            }
            JitOp::TrimLocals(keep) => {
                if d < keep + 1 {
                    return None;
                }
                visit_edge(pc + 1, keep + 1, &mut depths, &mut work)?;
            }
            JitOp::Truncate(keep) => {
                if d < keep {
                    return None;
                }
                visit_edge(pc + 1, keep, &mut depths, &mut work)?;
            }
            JitOp::Return => {
                if d == 0 {
                    return None;
                }
            }
        }
    }

    if max_slots > 64 {
        return None;
    }
    Some(VerifiedLayout { depths, max_slots })
}

/// Native compiled code handle backed by executable memory.
///
/// Cloning is O(1) via `Arc<JitCode>` and dropping unmaps the JIT slab automatically.
pub struct JitCode {
    pub(crate) ptr: *mut std::ffi::c_void,
    pub(crate) len: usize,
    pub(crate) arity: u16,
    pub(crate) entry: unsafe extern "C" fn(*const u64) -> u64,
    pub(crate) code_bytes: usize,
}

// Compiled machine code is immutable read-only/exec-only after emission and stateless across calls.
unsafe impl Send for JitCode {}
unsafe impl Sync for JitCode {}

impl std::fmt::Debug for JitCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JitCode")
            .field("arity", &self.arity)
            .field("code_bytes", &self.code_bytes)
            .finish_non_exhaustive()
    }
}

impl JitCode {
    /// Execute native code with `args`, returning `None` if execution deoptimized (e.g. non-fixnum or overflow).
    #[inline]
    #[must_use]
    pub fn call(&self, args: &[Value]) -> Option<Value> {
        if args.len() != usize::from(self.arity) {
            return None;
        }
        // SAFETY: `Value` is `#[repr(transparent)]` around `u64` and `self.entry` expects `arity` elements.
        let raw = unsafe { (self.entry)(args.as_ptr().cast::<u64>()) };
        let val = Value(raw);
        if val == Value::UNBOUND {
            None
        } else {
            Some(val)
        }
    }

    /// Machine code size in bytes.
    #[must_use]
    pub const fn code_bytes(&self) -> usize {
        self.code_bytes
    }
}

impl Drop for JitCode {
    fn drop(&mut self) {
        #[cfg(target_arch = "aarch64")]
        // SAFETY: `self.ptr` and `self.len` come from `mmap` in `arm64::compile_arm64`.
        unsafe {
            crate::arm64::munmap_jit(self.ptr, self.len);
        }
    }
}

/// Compile a verified `JitProgram` to native executable machine code on supported architectures.
#[must_use]
pub fn compile_jit(program: &JitProgram) -> Option<Arc<JitCode>> {
    let layout = verify_layout(program)?;
    #[cfg(target_arch = "aarch64")]
    {
        crate::arm64::compile_arm64(program, &layout)
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        let _ = layout;
        None
    }
}
