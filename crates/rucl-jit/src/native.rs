use rucl_core::{Cons, SpecializedVector, Value, VectorMeta};
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::Arc;

/// Host operation kinds invoked from Tier-2 ARM64 JIT.
/// `0..=0x7FFF`: Explicit VM operations (`JitOp::HostCall`).
/// `0x8000..`: Cold fallback handlers for inline ARM64 operations when `host_fn != 0`
/// (prevents whole-function deopt replay after side effects).
pub mod host_op {
    pub const GET_GLOBAL: u32 = 1;
    pub const SET_GLOBAL: u32 = 2;
    pub const GET_GLOBAL_FN: u32 = 3;
    pub const GET_SETF_FN: u32 = 4;
    pub const CALL_GLOBAL: u32 = 5;
    pub const CALL_BUILTIN: u32 = 6;
    pub const CALL_BC: u32 = 7;
    pub const CALL_INDIRECT: u32 = 8;
    pub const CALL_SETF_FN: u32 = 9;
    pub const MAKE_CLOSURE: u32 = 10;
    pub const BOX_LOCAL: u32 = 11;
    pub const GET_CELL: u32 = 12;
    pub const SET_CELL: u32 = 13;
    pub const GET_UPVAL: u32 = 14;
    pub const SET_UPVAL: u32 = 15;
    pub const CLEAR_MV: u32 = 16;
    pub const COLLECT_MV: u32 = 17;
    pub const BIND_MV_1: u32 = 18;
    pub const BIND_MV_STASH: u32 = 19;
    pub const BIND_MV_SLOT: u32 = 20;
    pub const PUSH_MV: u32 = 21;
    pub const POP_MV: u32 = 22;
    pub const APPLY_COLLECTED_MV: u32 = 23;
    pub const AREF: u32 = 24;
    pub const SET_CAR: u32 = 25;
    pub const SET_CDR: u32 = 26;
    pub const SET_ELEM: u32 = 27;
    pub const SET_GETHASH: u32 = 28;
    pub const SLOT_SET: u32 = 29;
    pub const SET_SLOT_DYN: u32 = 30;
    pub const SET_FILL_POINTER: u32 = 31;
    pub const SET_SYMBOL_VALUE: u32 = 32;
    pub const TYPEP_CONST: u32 = 33;
    pub const ASSERT_FAIL: u32 = 34;
    pub const SIGNAL_CONDITION: u32 = 35;
    pub const BIND_DYNAMIC: u32 = 36;
    pub const UNBIND_DYNAMIC: u32 = 37;
    pub const RETURN_FROM_NON_LOCAL: u32 = 38;
    pub const RAISE_TYPE_ERROR: u32 = 39;
    pub const GET_CONST: u32 = 40;
    pub const SET_SUBSEQ: u32 = 41;
    pub const TAKE_MV_PAIR: u32 = 42;
    pub const NTH_VALUE_CONST: u32 = 43;
    pub const RUCL_INSTANCE_OF_P: u32 = 44;
    pub const FILL_POINTER: u32 = 45;
    pub const VECTOR_PUSH2: u32 = 46;
    pub const GETHASH: u32 = 47;
    pub const VECTOR_PUSH_EXTEND: u32 = 48;
    pub const VALUES: u32 = 49;
    pub const CONCAT_STR: u32 = 50;
    pub const SUBSEQ: u32 = 51;
    pub const NREVERSE: u32 = 52;
    pub const REVERSE: u32 = 53;
    pub const COPY_LIST: u32 = 54;
    pub const BOX_F64: u32 = 55;

    pub const FALLBACK_ADD2: u32 = 0x8001;
    pub const FALLBACK_SUB2: u32 = 0x8002;
    pub const FALLBACK_MUL2: u32 = 0x8003;
    pub const FALLBACK_DIV2: u32 = 0x8004;
    pub const FALLBACK_CMP_LE: u32 = 0x8005;
    pub const FALLBACK_CMP_LT: u32 = 0x8006;
    pub const FALLBACK_CMP_GE: u32 = 0x8007;
    pub const FALLBACK_CMP_GT: u32 = 0x8008;
    pub const FALLBACK_CMP_EQ: u32 = 0x8009;
    pub const FALLBACK_EQL2: u32 = 0x800A;
    pub const FALLBACK_ASH: u32 = 0x800B;
    pub const FALLBACK_LOGAND2: u32 = 0x800C;
    pub const FALLBACK_LOGIOR2: u32 = 0x800D;
    pub const FALLBACK_LOGXOR2: u32 = 0x800E;
    pub const FALLBACK_MOD2: u32 = 0x800F;
    pub const FALLBACK_CHAR_CODE: u32 = 0x8010;
    pub const FALLBACK_CODE_CHAR: u32 = 0x8011;
    pub const FALLBACK_CHAR_EQ2: u32 = 0x8012;
    pub const FALLBACK_ZEROP: u32 = 0x8013;
    pub const FALLBACK_MINUSP: u32 = 0x8014;
    pub const FALLBACK_PLUSP: u32 = 0x8015;
    pub const FALLBACK_CAR: u32 = 0x8016;
    pub const FALLBACK_CDR: u32 = 0x8017;
    pub const FALLBACK_CONS: u32 = 0x8018;
    pub const FALLBACK_SCHAR: u32 = 0x8019;
    pub const FALLBACK_LENGTH: u32 = 0x801A;
    pub const FALLBACK_CHAR_DOWNCASE: u32 = 0x801B;
    pub const FALLBACK_CHAR_UPCASE: u32 = 0x801C;
    pub const FALLBACK_POSITION2: u32 = 0x801D;
    pub const FALLBACK_STR_EQ2: u32 = 0x801E;
    pub const FALLBACK_NTH: u32 = 0x801F;
    pub const FALLBACK_LAST1: u32 = 0x8020;
    pub const FALLBACK_ASSOC: u32 = 0x8021;
    pub const FALLBACK_LOGBITP: u32 = 0x8022;
    pub const FALLBACK_MEMBER2: u32 = 0x8023;
    pub const FALLBACK_CADR: u32 = 0x8024;
    pub const FALLBACK_CADDR: u32 = 0x8025;
    pub const FALLBACK_RASSOC_EQ_P: u32 = 0x8026;
    pub const FALLBACK_ADD_CONST_UPVAL: u32 = 0x8027;
    pub const FALLBACK_CHAR_PRED_DIGIT: u32 = 0x8031;
    pub const FALLBACK_CHAR_PRED_ALPHA: u32 = 0x8032;
    pub const FALLBACK_CHAR_PRED_ALNUM: u32 = 0x8033;
    pub const FALLBACK_MAX2: u32 = 0x8028;
    pub const FALLBACK_MIN2: u32 = 0x8029;
    pub const FALLBACK_ASSOC_CDR: u32 = 0x802A;
    pub const FALLBACK_FUSED_AREF_MUL_ADD: u32 = 0x802B;
    pub const FALLBACK_REM2: u32 = 0x802C;
    pub const FALLBACK_ABS: u32 = 0x802D;
    pub const FALLBACK_INTEGERP: u32 = 0x802E;
    pub const FALLBACK_TRUNCATE2: u32 = 0x802F;
    pub const FALLBACK_FLOOR2: u32 = 0x8030;

    /// Human-readable opcode name for profiling (`RUCL_PROFILE_HOST_CALLS=1`).
    #[must_use]
    pub const fn name(kind: u32) -> &'static str {
        match kind {
            GET_GLOBAL => "GET_GLOBAL",
            SET_GLOBAL => "SET_GLOBAL",
            GET_GLOBAL_FN => "GET_GLOBAL_FN",
            GET_SETF_FN => "GET_SETF_FN",
            CALL_GLOBAL => "CALL_GLOBAL",
            CALL_BUILTIN => "CALL_BUILTIN",
            CALL_BC => "CALL_BC",
            CALL_INDIRECT => "CALL_INDIRECT",
            CALL_SETF_FN => "CALL_SETF_FN",
            MAKE_CLOSURE => "MAKE_CLOSURE",
            BOX_LOCAL => "BOX_LOCAL",
            GET_CELL => "GET_CELL",
            SET_CELL => "SET_CELL",
            GET_UPVAL => "GET_UPVAL",
            SET_UPVAL => "SET_UPVAL",
            CLEAR_MV => "CLEAR_MV",
            COLLECT_MV => "COLLECT_MV",
            BIND_MV_1 => "BIND_MV_1",
            BIND_MV_STASH => "BIND_MV_STASH",
            BIND_MV_SLOT => "BIND_MV_SLOT",
            PUSH_MV => "PUSH_MV",
            POP_MV => "POP_MV",
            APPLY_COLLECTED_MV => "APPLY_COLLECTED_MV",
            AREF => "AREF",
            SET_CAR => "SET_CAR",
            SET_CDR => "SET_CDR",
            SET_ELEM => "SET_ELEM",
            SET_GETHASH => "SET_GETHASH",
            SLOT_SET => "SLOT_SET",
            SET_SLOT_DYN => "SET_SLOT_DYN",
            SET_FILL_POINTER => "SET_FILL_POINTER",
            SET_SYMBOL_VALUE => "SET_SYMBOL_VALUE",
            TYPEP_CONST => "TYPEP_CONST",
            ASSERT_FAIL => "ASSERT_FAIL",
            SIGNAL_CONDITION => "SIGNAL_CONDITION",
            BIND_DYNAMIC => "BIND_DYNAMIC",
            UNBIND_DYNAMIC => "UNBIND_DYNAMIC",
            RETURN_FROM_NON_LOCAL => "RETURN_FROM_NON_LOCAL",
            RAISE_TYPE_ERROR => "RAISE_TYPE_ERROR",
            GET_CONST => "GET_CONST",
            SET_SUBSEQ => "SET_SUBSEQ",
            TAKE_MV_PAIR => "TAKE_MV_PAIR",
            NTH_VALUE_CONST => "NTH_VALUE_CONST",
            RUCL_INSTANCE_OF_P => "RUCL_INSTANCE_OF_P",
            FILL_POINTER => "FILL_POINTER",
            VECTOR_PUSH2 => "VECTOR_PUSH2",
            GETHASH => "GETHASH",
            VECTOR_PUSH_EXTEND => "VECTOR_PUSH_EXTEND",
            VALUES => "VALUES",
            CONCAT_STR => "CONCAT_STR",
            SUBSEQ => "SUBSEQ",
            NREVERSE => "NREVERSE",
            REVERSE => "REVERSE",
            COPY_LIST => "COPY_LIST",
            BOX_F64 => "BOX_F64",
            FALLBACK_ADD2 => "FALLBACK_ADD2",
            FALLBACK_SUB2 => "FALLBACK_SUB2",
            FALLBACK_MUL2 => "FALLBACK_MUL2",
            FALLBACK_DIV2 => "FALLBACK_DIV2",
            FALLBACK_CMP_LE => "FALLBACK_CMP_LE",
            FALLBACK_CMP_LT => "FALLBACK_CMP_LT",
            FALLBACK_CMP_GE => "FALLBACK_CMP_GE",
            FALLBACK_CMP_GT => "FALLBACK_CMP_GT",
            FALLBACK_CMP_EQ => "FALLBACK_CMP_EQ",
            FALLBACK_EQL2 => "FALLBACK_EQL2",
            FALLBACK_ASH => "FALLBACK_ASH",
            FALLBACK_LOGAND2 => "FALLBACK_LOGAND2",
            FALLBACK_LOGIOR2 => "FALLBACK_LOGIOR2",
            FALLBACK_LOGXOR2 => "FALLBACK_LOGXOR2",
            FALLBACK_MOD2 => "FALLBACK_MOD2",
            FALLBACK_CHAR_CODE => "FALLBACK_CHAR_CODE",
            FALLBACK_CODE_CHAR => "FALLBACK_CODE_CHAR",
            FALLBACK_CHAR_EQ2 => "FALLBACK_CHAR_EQ2",
            FALLBACK_ZEROP => "FALLBACK_ZEROP",
            FALLBACK_MINUSP => "FALLBACK_MINUSP",
            FALLBACK_PLUSP => "FALLBACK_PLUSP",
            FALLBACK_CAR => "FALLBACK_CAR",
            FALLBACK_CDR => "FALLBACK_CDR",
            FALLBACK_CONS => "FALLBACK_CONS",
            FALLBACK_SCHAR => "FALLBACK_SCHAR",
            FALLBACK_LENGTH => "FALLBACK_LENGTH",
            FALLBACK_CHAR_DOWNCASE => "FALLBACK_CHAR_DOWNCASE",
            FALLBACK_CHAR_UPCASE => "FALLBACK_CHAR_UPCASE",
            FALLBACK_POSITION2 => "FALLBACK_POSITION2",
            FALLBACK_STR_EQ2 => "FALLBACK_STR_EQ2",
            FALLBACK_NTH => "FALLBACK_NTH",
            FALLBACK_LAST1 => "FALLBACK_LAST1",
            FALLBACK_ASSOC => "FALLBACK_ASSOC",
            FALLBACK_LOGBITP => "FALLBACK_LOGBITP",
            FALLBACK_MEMBER2 => "FALLBACK_MEMBER2",
            FALLBACK_CADR => "FALLBACK_CADR",
            FALLBACK_CADDR => "FALLBACK_CADDR",
            FALLBACK_RASSOC_EQ_P => "FALLBACK_RASSOC_EQ_P",
            FALLBACK_ADD_CONST_UPVAL => "FALLBACK_ADD_CONST_UPVAL",
            FALLBACK_CHAR_PRED_DIGIT => "FALLBACK_CHAR_PRED_DIGIT",
            FALLBACK_CHAR_PRED_ALPHA => "FALLBACK_CHAR_PRED_ALPHA",
            FALLBACK_CHAR_PRED_ALNUM => "FALLBACK_CHAR_PRED_ALNUM",
            FALLBACK_MAX2 => "FALLBACK_MAX2",
            FALLBACK_MIN2 => "FALLBACK_MIN2",
            FALLBACK_ASSOC_CDR => "FALLBACK_ASSOC_CDR",
            FALLBACK_FUSED_AREF_MUL_ADD => "FALLBACK_FUSED_AREF_MUL_ADD",
            FALLBACK_REM2 => "FALLBACK_REM2",
            FALLBACK_ABS => "FALLBACK_ABS",
            FALLBACK_INTEGERP => "FALLBACK_INTEGERP",
            FALLBACK_TRUNCATE2 => "FALLBACK_TRUNCATE2",
            FALLBACK_FLOOR2 => "FALLBACK_FLOOR2",
            _ => "UNKNOWN_HOST_OP",
        }
    }

    /// Returns `true` if `kind` can populate `Vm::multiple_values` on return.
    #[must_use]
    pub const fn may_produce_mv(kind: u32) -> bool {
        matches!(
            kind,
            CALL_GLOBAL
                | CALL_BUILTIN
                | CALL_BC
                | CALL_INDIRECT
                | CALL_SETF_FN
                | APPLY_COLLECTED_MV
                | POP_MV
                | SIGNAL_CONDITION
                | GETHASH
                | VALUES
                | FALLBACK_TRUNCATE2
                | FALLBACK_FLOOR2
        )
    }

    /// Returns `true` if `kind` is a scope-cleanup / binding op that preserves active `multiple_values`.
    #[must_use]
    pub const fn preserves_mv(kind: u32) -> bool {
        matches!(kind, UNBIND_DYNAMIC)
    }

    /// Returns `true` if `kind` consumes active `multiple_values` from `Vm::multiple_values`.
    #[must_use]
    pub const fn consumes_mv(kind: u32) -> bool {
        matches!(
            kind,
            COLLECT_MV | NTH_VALUE_CONST | BIND_MV_1 | BIND_MV_STASH | PUSH_MV
        )
    }

    /// Refresh scope required after a successful host call.
    #[repr(u8)]
    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    pub enum RefreshKind {
        None = 0,
        ConsAndFloats = 1,
        Full = 2,
    }

    /// Returns the minimal [`RefreshKind`] required after `kind` succeeds so non-structural
    /// host ops skip resynchronizing vector/instance/hash-table/closure/symbol descriptors.
    #[must_use]
    pub const fn refresh_kind(kind: u32) -> RefreshKind {
        match kind {
            COPY_LIST
            | FALLBACK_CONS
            | BOX_F64
            | COLLECT_MV
            | PUSH_MV
            | SUBSEQ
            | NREVERSE
            | REVERSE
            | FALLBACK_ADD2
            | FALLBACK_SUB2
            | FALLBACK_MUL2
            | FALLBACK_DIV2
            | FALLBACK_MOD2
            | FALLBACK_REM2
            | FALLBACK_ABS
            | FALLBACK_TRUNCATE2
            | FALLBACK_FLOOR2
            | FALLBACK_FUSED_AREF_MUL_ADD => RefreshKind::ConsAndFloats,
            CALL_GLOBAL
            | CALL_BUILTIN
            | CALL_BC
            | CALL_INDIRECT
            | CALL_SETF_FN
            | APPLY_COLLECTED_MV
            | SET_ELEM
            | SET_GETHASH
            | SET_FILL_POINTER
            | TYPEP_CONST
            | ASSERT_FAIL
            | SIGNAL_CONDITION
            | SET_SUBSEQ
            | VECTOR_PUSH2
            | VECTOR_PUSH_EXTEND => RefreshKind::Full,
            _ => RefreshKind::None,
        }
    }

    /// Returns `true` if `kind` may allocate/mutate `conses`, `floats`, `vectors`,
    /// `instances`, or `jit_entries` (or invoke arbitrary Lisp handlers), requiring
    /// `refresh_jit_ctx` before resuming native JIT execution.
    #[must_use]
    pub const fn may_reallocate_jit_ctx(kind: u32) -> bool {
        !matches!(refresh_kind(kind), RefreshKind::None)
    }
}

/// Safe callback trait implemented by `Vm` for host-assisted Tier-2 JIT operations.
pub trait JitHost {
    /// Execute a host operation or fallback instruction.
    /// Returning `None` indicates an active Lisp `ControlSignal` / error unwind recorded on `self`.
    fn host_call(
        &mut self,
        ctx: &mut JitRuntimeCtx,
        op_kind: u32,
        op_arg: u64,
        args: &[Value],
    ) -> Option<Value>;
}

/// Result of executing a `JitCode` frame via [`JitCode::call_with_host`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum JitHostCallResult {
    Value(Value),
    Deopt,
    HostError,
}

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
pub enum CharPredKind {
    Digit,
    Alpha,
    Alphanumeric,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct JitDynSave {
    pub sym: u32,
    pub pad: u32,
    pub val: u64,
}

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
    JumpIfBound {
        slot: u16,
        target: u32,
    },
    Add2,
    Sub2,
    Mul2,
    Div2,
    Cmp2(JitCmp),
    Eq2,
    Eql2,
    Not,
    Ash,
    Logand2,
    Logior2,
    Logxor2,
    Logbitp,
    Mod2,
    Rem2,
    Truncate2,
    Floor2,
    Abs,
    Atom,
    Symbolp,
    Functionp,
    Characterp,
    Stringp,
    Integerp,
    CharCode,
    CodeChar,
    CharEq2,
    StrEq2,
    CharCase {
        up: bool,
    },
    CharPred(CharPredKind),
    Position2,
    Schar,
    Length,
    Zerop,
    Minusp,
    Plusp,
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
    FusedArefMulAddLocal {
        acc: u16,
        vec_a: u16,
        vec_b: u16,
        idx: u16,
    },
    Subseq {
        has_end: bool,
    },
    Nreverse,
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
    ConsStep {
        cur_slot: u16,
        var_slot: u16,
        target: u32,
    },
    CallSelf(u8),
    TailCallSelf(u8),
    CallExtern {
        callee_idx: u16,
        argc: u8,
    },
    CallExternPadded {
        callee_idx: u16,
        argc: u8,
        pad_to: u8,
    },
    CallIndirect(u8),
    /// Specialized direct call to a known flat closure `c_idx` (bypasses tag check,
    /// `arity_packed` check, kind-2/builtin dispatch, and variadic range check).
    CallDirectClosure {
        argc: u8,
        c_idx: u32,
    },
    CallGeneric {
        argc: u8,
        expected_cid0: u32,
        callee_bc0: u16,
        expected_cid1: u32,
        callee_bc1: u16,
        sym_raw: u32,
    },
    Cons,
    Car,
    Cdr,
    Cadr,
    Caddr,
    Nth,
    Last1,
    Assoc,
    RassocEqP,
    Member2,
    Max2,
    Min2,
    Consp,
    Listp,
    Aref,
    SetElem(u8),
    FillPointer,
    InstanceSlotGet(u16),
    ClosSlotRead {
        slot_idx: u16,
        expected_cid0: u32,
        expected_cid1: u32,
        sym_raw: u32,
    },
    InstanceSlotSet {
        slot_idx: u16,
        expected_cid: u32,
        slot_sym_raw: u32,
    },
    InstanceOfP(u32),
    HostCall {
        kind: u16,
        argc: u8,
        pushes: u8,
        arg: u64,
    },
    ClearMV,
    BindMV1,
    SetCar,
    SetCdr,
    GetCellLocal(u16),
    SetCellLocal(u16),
    GetUpval(u16),
    GetFlatUpval(u16),
    SetUpval(u16),
    AddConstUpval {
        up_idx: u16,
        imm: Value,
    },
    GetGlobal(u32),
    SetGlobal(u32),
    BindDynamic(u32),
    UnbindDynamic(u16),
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
            | Self::JumpIfBound { target: t, .. }
            | Self::JumpIfNotCmpLocal { target: t, .. }
            | Self::JumpIfNotCmpLocalConst { target: t, .. }
            | Self::ConsStep { target: t, .. } => Some(t),
            _ => None,
        }
    }

    #[must_use]
    const fn falls_through(&self) -> bool {
        !matches!(self, Self::Jump(_) | Self::TailCallSelf(_) | Self::Return)
    }
}

/// Pure function chunk lowered for native Tier-2 compilation.
#[derive(Clone, Debug)]
pub struct JitProgram {
    pub arity: u16,
    pub ops: Vec<JitOp>,
}

/// Verified operand stack depth at every instruction plus maximum frame slot usage
/// and per-PC sound type/tag facts from forward dataflow + preheader hoisting.
#[derive(Clone, Debug)]
pub struct VerifiedLayout {
    pub depths: Vec<Option<u16>>,
    pub max_slots: u16,
    pub fixnum_masks: Vec<u64>,
    pub non_nil_masks: Vec<u64>,
    pub cons_masks: Vec<u64>,
    pub f64_masks: Vec<u64>,
    pub preheader_fixnum_guards: Vec<u64>,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
struct TypeMasks {
    fixnum: u64,
    non_nil: u64,
    cons: u64,
    f64: u64,
}

impl TypeMasks {
    #[inline]
    const fn bit(slot: u16) -> u64 {
        if slot < 64 { 1_u64 << slot } else { 0 }
    }

    #[inline]
    const fn copy_slot(&mut self, src: u16, dst: u16) {
        let sb = Self::bit(src);
        let db = Self::bit(dst);
        if db == 0 {
            return;
        }
        if (self.fixnum & sb) != 0 {
            self.fixnum |= db;
        } else {
            self.fixnum &= !db;
        }
        if (self.non_nil & sb) != 0 {
            self.non_nil |= db;
        } else {
            self.non_nil &= !db;
        }
        if (self.cons & sb) != 0 {
            self.cons |= db;
        } else {
            self.cons &= !db;
        }
        if (self.f64 & sb) != 0 {
            self.f64 |= db;
        } else {
            self.f64 &= !db;
        }
    }

    #[inline]
    const fn clear_slot(&mut self, slot: u16) {
        let b = !Self::bit(slot);
        self.fixnum &= b;
        self.non_nil &= b;
        self.cons &= b;
        self.f64 &= b;
    }

    #[inline]
    const fn truncate(&mut self, depth: u16) {
        let keep = if depth >= 64 {
            u64::MAX
        } else {
            (1_u64 << depth) - 1
        };
        self.fixnum &= keep;
        self.non_nil &= keep;
        self.cons &= keep;
        self.f64 &= keep;
    }

    #[inline]
    const fn intersect(self, other: Self) -> Self {
        Self {
            fixnum: self.fixnum & other.fixnum,
            non_nil: self.non_nil & other.non_nil,
            cons: self.cons & other.cons,
            f64: self.f64 & other.f64,
        }
    }
}

#[must_use]
const fn slot_modified_by_op(op: JitOp, d: u16, slot: u16) -> bool {
    let unaffected_limit = match op {
        JitOp::Const(_)
        | JitOp::Nil
        | JitOp::True
        | JitOp::Dup
        | JitOp::GetLocal(_)
        | JitOp::GetCellLocal(_)
        | JitOp::GetUpval(_)
        | JitOp::GetFlatUpval(_)
        | JitOp::AddConstUpval { .. }
        | JitOp::GetGlobal(_)
        | JitOp::AddLocalLocal { .. }
        | JitOp::SubLocalLocal { .. }
        | JitOp::AddLocalConst { .. }
        | JitOp::SubLocalConst { .. }
        | JitOp::Jump(_)
        | JitOp::JumpIfBound { .. }
        | JitOp::JumpIfNotCmpLocal { .. }
        | JitOp::JumpIfNotCmpLocalConst { .. }
        | JitOp::ConsStep { .. }
        | JitOp::SetLocal(_)
        | JitOp::AddAssignLocal { .. }
        | JitOp::AddConstAssignLocal { .. }
        | JitOp::SubConstAssignLocal { .. }
        | JitOp::FusedArefMulAddLocal { .. }
        | JitOp::ClearMV
        | JitOp::UnbindDynamic(_)
        | JitOp::Return => d,
        JitOp::Pop
        | JitOp::PopSetLocal(_)
        | JitOp::Not
        | JitOp::CharCode
        | JitOp::CodeChar
        | JitOp::CharCase { .. }
        | JitOp::CharPred(_)
        | JitOp::Length
        | JitOp::Last1
        | JitOp::FillPointer
        | JitOp::Nreverse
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
        | JitOp::Car
        | JitOp::Cdr
        | JitOp::Cadr
        | JitOp::Caddr
        | JitOp::Consp
        | JitOp::Listp
        | JitOp::InstanceSlotGet(_)
        | JitOp::ClosSlotRead { .. }
        | JitOp::InstanceOfP(_)
        | JitOp::JumpIfNil(_)
        | JitOp::JumpIfTruthy(_)
        | JitOp::BindMV1
        | JitOp::SetCellLocal(_)
        | JitOp::SetUpval(_)
        | JitOp::SetGlobal(_)
        | JitOp::BindDynamic(_) => d.saturating_sub(1),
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
        | JitOp::CharEq2
        | JitOp::StrEq2
        | JitOp::Position2
        | JitOp::Nth
        | JitOp::Assoc
        | JitOp::RassocEqP
        | JitOp::Member2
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
        | JitOp::Cons => d.saturating_sub(2),
        JitOp::SetElem(_) => d.saturating_sub(3),
        JitOp::Subseq { has_end } => d.saturating_sub(if has_end { 3 } else { 2 }),
        JitOp::CallIndirect(argc) | JitOp::CallDirectClosure { argc, .. } => {
            d.saturating_sub(argc as u16 + 1)
        }
        JitOp::CallSelf(argc)
        | JitOp::TailCallSelf(argc)
        | JitOp::CallExtern { argc, .. }
        | JitOp::CallExternPadded { argc, .. }
        | JitOp::HostCall { argc, .. }
        | JitOp::CallGeneric { argc, .. } => d.saturating_sub(argc as u16),
        JitOp::TrimLocals(keep) | JitOp::Truncate(keep) => keep,
    };
    if slot >= unaffected_limit {
        return true;
    }
    match op {
        JitOp::SetLocal(dst)
        | JitOp::PopSetLocal(dst)
        | JitOp::AddAssignLocal { dst, .. }
        | JitOp::AddConstAssignLocal { dst, .. }
        | JitOp::SubConstAssignLocal { dst, .. }
        | JitOp::FusedArefMulAddLocal { acc: dst, .. } => dst == slot,
        _ => false,
    }
}

fn run_forward_masks(
    program: &JitProgram,
    depths: &[Option<u16>],
    branch_targets: &[bool],
    extra_fixnum: &[u64],
) -> Vec<TypeMasks> {
    let len = program.ops.len();
    let mut states: Vec<Option<TypeMasks>> = vec![None; len];
    states[0] = Some(TypeMasks {
        fixnum: extra_fixnum[0],
        non_nil: extra_fixnum[0],
        cons: 0,
        f64: 0,
    });
    let mut work = vec![0_usize];

    while let Some(pc) = work.pop() {
        let Some(d) = depths[pc] else {
            continue;
        };
        let Some(mut st) = states[pc] else {
            continue;
        };
        st.fixnum |= extra_fixnum[pc];
        st.non_nil |= extra_fixnum[pc];

        let mut push_edge = |target: usize, mut edge_st: TypeMasks| {
            if target >= len || depths[target].is_none() {
                return;
            }
            edge_st.fixnum |= extra_fixnum[target];
            edge_st.non_nil |= extra_fixnum[target];
            match states[target] {
                None => {
                    states[target] = Some(edge_st);
                    work.push(target);
                }
                Some(prev) => {
                    let mut joined = prev.intersect(edge_st);
                    joined.fixnum |= extra_fixnum[target];
                    joined.non_nil |= extra_fixnum[target];
                    if joined != prev {
                        states[target] = Some(joined);
                        work.push(target);
                    }
                }
            }
        };

        let op = program.ops[pc];
        let prev_get_local = if pc > 0 && !branch_targets[pc] {
            if let JitOp::GetLocal(s) = program.ops[pc - 1] {
                Some(s)
            } else {
                None
            }
        } else {
            None
        };
        let prev_consp_local = if pc > 1 && !branch_targets[pc] && !branch_targets[pc - 1] {
            if let (JitOp::GetLocal(s), JitOp::Consp) = (program.ops[pc - 2], program.ops[pc - 1]) {
                Some(s)
            } else {
                None
            }
        } else {
            None
        };

        match op {
            JitOp::Const(v) => {
                st.clear_slot(d);
                let b = TypeMasks::bit(d);
                if v.as_fixnum().is_some() {
                    st.fixnum |= b;
                }
                if v != Value::NIL && v != Value::UNBOUND {
                    st.non_nil |= b;
                }
                if v.as_cons().is_some() {
                    st.cons |= b;
                }
                if matches!(v.as_heap_number(), Some((0, _))) {
                    st.f64 |= b;
                }
                push_edge(pc + 1, st);
            }
            JitOp::Nil
            | JitOp::GetCellLocal(_)
            | JitOp::GetUpval(_)
            | JitOp::GetFlatUpval(_)
            | JitOp::AddConstUpval { .. }
            | JitOp::GetGlobal(_) => {
                st.clear_slot(d);
                push_edge(pc + 1, st);
            }
            JitOp::True => {
                st.clear_slot(d);
                st.non_nil |= TypeMasks::bit(d);
                push_edge(pc + 1, st);
            }
            JitOp::Dup => {
                st.copy_slot(d - 1, d);
                push_edge(pc + 1, st);
            }
            JitOp::Pop | JitOp::BindDynamic(_) => {
                st.truncate(d - 1);
                push_edge(pc + 1, st);
            }
            JitOp::GetLocal(s) => {
                st.copy_slot(s, d);
                push_edge(pc + 1, st);
            }
            JitOp::SetLocal(s) => {
                st.copy_slot(d - 1, s);
                push_edge(pc + 1, st);
            }
            JitOp::PopSetLocal(s) => {
                st.copy_slot(d - 1, s);
                st.truncate(d - 1);
                push_edge(pc + 1, st);
            }
            JitOp::Add2 | JitOp::Sub2 | JitOp::Mul2 => {
                let b_lhs = TypeMasks::bit(d - 2);
                let b_rhs = TypeMasks::bit(d - 1);
                let is_fix = (st.fixnum & b_lhs) != 0 && (st.fixnum & b_rhs) != 0;
                let is_f64 = ((st.f64 & b_lhs) != 0 && ((st.f64 | st.fixnum) & b_rhs) != 0)
                    || ((st.f64 & b_rhs) != 0 && ((st.f64 | st.fixnum) & b_lhs) != 0);
                st.clear_slot(d - 2);
                st.non_nil |= b_lhs;
                if is_fix {
                    st.fixnum |= b_lhs;
                } else if is_f64 {
                    st.f64 |= b_lhs;
                }
                st.truncate(d - 1);
                push_edge(pc + 1, st);
            }
            JitOp::Div2
            | JitOp::Ash
            | JitOp::Mod2
            | JitOp::Rem2
            | JitOp::Truncate2
            | JitOp::Floor2 => {
                let b_lhs = TypeMasks::bit(d - 2);
                st.clear_slot(d - 2);
                st.non_nil |= b_lhs;
                st.truncate(d - 1);
                push_edge(pc + 1, st);
            }
            JitOp::Logand2 | JitOp::Logior2 | JitOp::Logxor2 => {
                let b_lhs = TypeMasks::bit(d - 2);
                let b_rhs = TypeMasks::bit(d - 1);
                let is_fix = (st.fixnum & b_lhs) != 0 && (st.fixnum & b_rhs) != 0;
                st.clear_slot(d - 2);
                if is_fix {
                    st.fixnum |= b_lhs;
                }
                st.non_nil |= b_lhs;
                st.truncate(d - 1);
                push_edge(pc + 1, st);
            }
            JitOp::Cmp2(_)
            | JitOp::Eq2
            | JitOp::Logbitp
            | JitOp::Eql2
            | JitOp::CharEq2
            | JitOp::StrEq2
            | JitOp::Position2
            | JitOp::Nth
            | JitOp::Assoc
            | JitOp::RassocEqP
            | JitOp::Member2
            | JitOp::Max2
            | JitOp::Min2
            | JitOp::Aref => {
                st.clear_slot(d - 2);
                st.truncate(d - 1);
                push_edge(pc + 1, st);
            }
            JitOp::Subseq { has_end } => {
                let argc = if has_end { 3 } else { 2 };
                st.clear_slot(d - argc);
                st.truncate(d - argc + 1);
                push_edge(pc + 1, st);
            }
            JitOp::Schar => {
                st.clear_slot(d - 2);
                st.non_nil |= TypeMasks::bit(d - 2);
                st.truncate(d - 1);
                push_edge(pc + 1, st);
            }
            JitOp::SetElem(_) | JitOp::InstanceSlotSet { .. } | JitOp::SetCar | JitOp::SetCdr => {
                let dst = if matches!(op, JitOp::SetElem(_)) {
                    d - 3
                } else {
                    d - 2
                };
                st.copy_slot(d - 1, dst);
                st.truncate(dst + 1);
                push_edge(pc + 1, st);
            }
            JitOp::ClearMV
            | JitOp::SetCellLocal(_)
            | JitOp::SetUpval(_)
            | JitOp::SetGlobal(_)
            | JitOp::UnbindDynamic(_) => {
                push_edge(pc + 1, st);
            }
            JitOp::Length | JitOp::FillPointer => {
                st.clear_slot(d - 1);
                st.fixnum |= TypeMasks::bit(d - 1);
                st.non_nil |= TypeMasks::bit(d - 1);
                st.truncate(d);
                push_edge(pc + 1, st);
            }
            JitOp::Nreverse => {
                st.clear_slot(d - 1);
                st.truncate(d);
                push_edge(pc + 1, st);
            }
            JitOp::BindMV1
            | JitOp::InstanceSlotGet(_)
        | JitOp::ClosSlotRead { .. }
            | JitOp::InstanceOfP(_)
            | JitOp::Not
            | JitOp::Consp
            | JitOp::Listp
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
            | JitOp::Last1
            | JitOp::CharPred(_) => {
                st.clear_slot(d - 1);
                push_edge(pc + 1, st);
            }
            JitOp::CallGeneric { argc, .. } => {
                st.clear_slot(d - u16::from(argc));
                push_edge(pc + 1, st);
            }
            JitOp::CharCode => {
                let b = TypeMasks::bit(d - 1);
                st.clear_slot(d - 1);
                st.fixnum |= b;
                st.non_nil |= b;
                push_edge(pc + 1, st);
            }
            JitOp::CodeChar | JitOp::CharCase { .. } => {
                let b = TypeMasks::bit(d - 1);
                st.clear_slot(d - 1);
                st.non_nil |= b;
                push_edge(pc + 1, st);
            }
            JitOp::Car | JitOp::Cdr | JitOp::Cadr | JitOp::Caddr => {
                let top_bit = TypeMasks::bit(d - 1);
                let was_non_nil = (st.non_nil & top_bit) != 0;
                if was_non_nil {
                    if let Some(s) = prev_get_local {
                        if s < d - 1 {
                            st.cons |= TypeMasks::bit(s);
                            st.non_nil |= TypeMasks::bit(s);
                        }
                    }
                }
                st.clear_slot(d - 1);
                push_edge(pc + 1, st);
            }
            JitOp::Cons => {
                let res_b = TypeMasks::bit(d - 2);
                st.clear_slot(d - 2);
                st.non_nil |= res_b;
                st.cons |= res_b;
                st.truncate(d - 1);
                push_edge(pc + 1, st);
            }
            JitOp::AddLocalLocal { lhs, rhs } | JitOp::SubLocalLocal { lhs, rhs } => {
                let bl = TypeMasks::bit(lhs);
                let br = TypeMasks::bit(rhs);
                let known_fix = (st.fixnum & bl) != 0 && (st.fixnum & br) != 0;
                let known_f64 = ((st.f64 & bl) != 0 && ((st.f64 | st.fixnum) & br) != 0)
                    || ((st.f64 & br) != 0 && ((st.f64 | st.fixnum) & bl) != 0);
                st.non_nil |= bl | br;
                st.clear_slot(d);
                st.non_nil |= TypeMasks::bit(d);
                if known_fix {
                    st.fixnum |= TypeMasks::bit(d);
                } else if known_f64 {
                    st.f64 |= TypeMasks::bit(d);
                }
                push_edge(pc + 1, st);
            }
            JitOp::AddLocalConst { slot, imm } | JitOp::SubLocalConst { slot, imm } => {
                let bs = TypeMasks::bit(slot);
                let imm_fix = imm.as_fixnum().is_some();
                let imm_f64 = matches!(imm.as_heap_number(), Some((0, _)));
                let known_fix = imm_fix && (st.fixnum & bs) != 0;
                let known_f64 = ((st.f64 & bs) != 0 && (imm_f64 || imm_fix))
                    || ((st.fixnum & bs) != 0 && imm_f64);
                st.clear_slot(d);
                st.non_nil |= TypeMasks::bit(d) | bs;
                if known_fix {
                    st.fixnum |= TypeMasks::bit(d);
                } else if known_f64 {
                    st.f64 |= TypeMasks::bit(d);
                }
                push_edge(pc + 1, st);
            }
            JitOp::AddAssignLocal { dst, rhs } => {
                let bd = TypeMasks::bit(dst);
                let br = TypeMasks::bit(rhs);
                let known_fix = (st.fixnum & bd) != 0 && (st.fixnum & br) != 0;
                let known_f64 = ((st.f64 & bd) != 0 && ((st.f64 | st.fixnum) & br) != 0)
                    || ((st.f64 & br) != 0 && ((st.f64 | st.fixnum) & bd) != 0);
                st.clear_slot(dst);
                st.non_nil |= bd | br;
                if known_fix {
                    st.fixnum |= bd;
                } else if known_f64 {
                    st.f64 |= bd;
                }
                push_edge(pc + 1, st);
            }
            JitOp::FusedArefMulAddLocal { acc, vec_a, vec_b, idx } => {
                st.clear_slot(acc);
                st.non_nil |= TypeMasks::bit(acc)
                    | TypeMasks::bit(vec_a)
                    | TypeMasks::bit(vec_b)
                    | TypeMasks::bit(idx);
                push_edge(pc + 1, st);
            }
            JitOp::AddConstAssignLocal { dst, imm } | JitOp::SubConstAssignLocal { dst, imm } => {
                let bd = TypeMasks::bit(dst);
                let imm_fix = imm.as_fixnum().is_some();
                let imm_f64 = matches!(imm.as_heap_number(), Some((0, _)));
                let known_fix = imm_fix && (st.fixnum & bd) != 0;
                let known_f64 = ((st.f64 & bd) != 0 && (imm_f64 || imm_fix))
                    || ((st.fixnum & bd) != 0 && imm_f64);
                st.clear_slot(dst);
                st.non_nil |= bd;
                if known_fix {
                    st.fixnum |= bd;
                } else if known_f64 {
                    st.f64 |= bd;
                }
                push_edge(pc + 1, st);
            }
            JitOp::JumpIfBound { target, .. } => {
                push_edge(pc + 1, st);
                push_edge(target as usize, st);
            }
            JitOp::Jump(target) => {
                push_edge(target as usize, st);
            }
            JitOp::JumpIfNil(target) => {
                st.truncate(d - 1);
                push_edge(target as usize, st);
                let mut fall = st;
                if let Some(s) = prev_get_local
                    && s < d - 1
                {
                    fall.non_nil |= TypeMasks::bit(s);
                }
                if let Some(s) = prev_consp_local
                    && s < d - 1
                {
                    fall.non_nil |= TypeMasks::bit(s);
                    fall.cons |= TypeMasks::bit(s);
                }
                push_edge(pc + 1, fall);
            }
            JitOp::JumpIfTruthy(target) => {
                st.truncate(d - 1);
                push_edge(pc + 1, st);
                let mut taken = st;
                if let Some(s) = prev_get_local
                    && s < d - 1
                {
                    taken.non_nil |= TypeMasks::bit(s);
                }
                if let Some(s) = prev_consp_local
                    && s < d - 1
                {
                    taken.non_nil |= TypeMasks::bit(s);
                    taken.cons |= TypeMasks::bit(s);
                }
                push_edge(target as usize, taken);
            }
            JitOp::JumpIfNotCmpLocal {
                lhs, rhs, target, ..
            } => {
                st.non_nil |= TypeMasks::bit(lhs) | TypeMasks::bit(rhs);
                push_edge(pc + 1, st);
                push_edge(target as usize, st);
            }
            JitOp::JumpIfNotCmpLocalConst { lhs, target, .. } => {
                st.non_nil |= TypeMasks::bit(lhs);
                push_edge(pc + 1, st);
                push_edge(target as usize, st);
            }
            JitOp::ConsStep {
                cur_slot,
                var_slot,
                target,
            } => {
                push_edge(target as usize, st);
                st.clear_slot(cur_slot);
                st.clear_slot(var_slot);
                push_edge(pc + 1, st);
            }
            JitOp::CallSelf(argc)
            | JitOp::CallExtern { argc, .. }
            | JitOp::CallExternPadded { argc, .. } => {
                let base = d - u16::from(argc);
                st.clear_slot(base);
                st.truncate(base + 1);
                push_edge(pc + 1, st);
            }
            JitOp::CallIndirect(argc) | JitOp::CallDirectClosure { argc, .. } => {
                let base = d - 1 - u16::from(argc);
                st.clear_slot(base);
                st.truncate(base + 1);
                push_edge(pc + 1, st);
            }
            JitOp::HostCall {
                kind, argc, pushes, ..
            } => {
                let base = d - u16::from(argc);
                if pushes > 0 {
                    st.clear_slot(base);
                    let bit = TypeMasks::bit(base);
                    match u32::from(kind) {
                        host_op::VECTOR_PUSH_EXTEND | host_op::FILL_POINTER => {
                            st.fixnum |= bit;
                            st.non_nil |= bit;
                        }
                        host_op::CONCAT_STR => {
                            st.non_nil |= bit;
                        }
                        _ => {}
                    }
                }
                st.truncate(base + u16::from(pushes));
                push_edge(pc + 1, st);
            }
            JitOp::TailCallSelf(_) | JitOp::Return => {}
            JitOp::TrimLocals(keep) => {
                st.copy_slot(d - 1, keep);
                st.truncate(keep + 1);
                push_edge(pc + 1, st);
            }
            JitOp::Truncate(keep) => {
                st.truncate(keep);
                push_edge(pc + 1, st);
            }
        }
    }

    states.into_iter().map(Option::unwrap_or_default).collect()
}

fn is_float_value(v: Value) -> bool {
    v.as_f32().is_some() || v.as_heap_number().is_some()
}

fn compute_preheader_guards(
    program: &JitProgram,
    depths: &[Option<u16>],
    masks: &[TypeMasks],
) -> Vec<u64> {
    let len = program.ops.len();
    if program.ops.iter().any(|op| {
        matches!(
            *op,
            JitOp::Const(v)
                | JitOp::AddLocalConst { imm: v, .. }
                | JitOp::SubLocalConst { imm: v, .. }
                | JitOp::AddConstAssignLocal { imm: v, .. }
                | JitOp::SubConstAssignLocal { imm: v, .. }
                | JitOp::JumpIfNotCmpLocalConst { imm: v, .. }
                if is_float_value(v)
        ) || matches!(
            *op,
            JitOp::Div2
                | JitOp::HostCall { .. }
                | JitOp::CallIndirect(_)
                | JitOp::CallDirectClosure { .. }
                | JitOp::CallGeneric { .. }
        )
    }) {
        return vec![0_u64; len];
    }
    let mut max_backedge: Vec<Option<usize>> = vec![None; len];
    let mut forward_branch_to_pc = vec![false; len];

    for (src, &op) in program.ops.iter().enumerate() {
        if depths[src].is_none() {
            continue;
        }
        if let Some(t) = op.branch_target() {
            let dst = t as usize;
            if dst < len && depths[dst].is_some() {
                if dst <= src {
                    max_backedge[dst] = Some(max_backedge[dst].map_or(src, |cur| cur.max(src)));
                } else {
                    forward_branch_to_pc[dst] = true;
                }
            }
        }
    }

    let mut guards = vec![0_u64; len];
    for (h, loop_end_opt) in max_backedge.iter().enumerate() {
        let Some(loop_end) = *loop_end_opt else {
            continue;
        };
        let Some(d_h) = depths[h] else {
            continue;
        };
        // Preheader sits right before `op_offsets[h]`: only valid if initial entry falls through
        // cleanly from `h - 1` (or `h == 0`) with NO forward jump skipping the preheader.
        let entry_falls_through =
            h == 0 || (depths[h - 1].is_some() && program.ops[h - 1].falls_through());
        if !entry_falls_through || forward_branch_to_pc[h] {
            continue;
        }

        // Require single-entry region `h..=loop_end`: no external edge enters `(h + 1)..=loop_end`.
        let mut single_entry = true;
        for (src, &op) in program.ops.iter().enumerate() {
            if (src < h || src > loop_end) && depths[src].is_some() {
                if let Some(t) = op.branch_target() {
                    let dst = t as usize;
                    if dst > h && dst <= loop_end {
                        single_entry = false;
                        break;
                    }
                }
            }
        }
        if !single_entry {
            continue;
        }

        let candidates: Vec<u16> = match program.ops[h] {
            JitOp::JumpIfNotCmpLocal { lhs, rhs, .. } => {
                let lhs_fix = (masks[h].fixnum & TypeMasks::bit(lhs)) != 0;
                let rhs_fix = (masks[h].fixnum & TypeMasks::bit(rhs)) != 0;
                if lhs_fix && !rhs_fix {
                    vec![rhs]
                } else if rhs_fix && !lhs_fix {
                    vec![lhs]
                } else {
                    vec![]
                }
            }
            JitOp::JumpIfNotCmpLocalConst { lhs, imm, .. } => {
                if imm.as_fixnum().is_some() && (masks[h].fixnum & TypeMasks::bit(lhs)) == 0 {
                    vec![lhs]
                } else {
                    vec![]
                }
            }
            _ => vec![],
        };

        for s in candidates {
            if s >= d_h || s >= 64 {
                continue;
            }
            let invariant = (h..=loop_end)
                .all(|pc| depths[pc].is_none_or(|dp| !slot_modified_by_op(program.ops[pc], dp, s)));
            if invariant {
                guards[h] |= TypeMasks::bit(s);
            }
        }
    }
    guards
}

struct DataflowResult {
    fixnum_masks: Vec<u64>,
    non_nil_masks: Vec<u64>,
    cons_masks: Vec<u64>,
    f64_masks: Vec<u64>,
    preheader_fixnum_guards: Vec<u64>,
}

/// Infer entry-guarded fixnum parameters from direct vector/string indexing ops
/// (`Schar`, `Aref`, `Subseq`). Non-fixnum calls deopt seamlessly to Tier-1.
fn infer_fixnum_index_params(program: &JitProgram, min_arity: u16) -> u64 {
    let limit = min_arity.min(64);
    if limit == 0 {
        return 0;
    }
    let mut mask = 0_u64;
    let mut modified = 0_u64;
    let mut non_fixnum = 0_u64;
    let ops = &program.ops;
    for (pc, &op) in ops.iter().enumerate() {
        match op {
            JitOp::SetLocal(s)
            | JitOp::PopSetLocal(s)
            | JitOp::AddConstAssignLocal { dst: s, .. }
            | JitOp::SubConstAssignLocal { dst: s, .. }
            | JitOp::AddAssignLocal { dst: s, .. }
                if s < limit =>
            {
                modified |= 1_u64 << s;
            }
            JitOp::InstanceSlotGet(_)
            | JitOp::InstanceSlotSet { .. }
            | JitOp::InstanceOfP(_)
            | JitOp::Car
            | JitOp::Cdr
            | JitOp::Cadr
            | JitOp::Caddr
            | JitOp::Length
            | JitOp::FillPointer
            | JitOp::CharCode
            | JitOp::CharCase { .. }
            | JitOp::CharPred(_)
            | JitOp::Consp
            | JitOp::Atom
            | JitOp::Listp
            | JitOp::Symbolp
            | JitOp::Functionp
            | JitOp::Characterp
            | JitOp::Stringp
            | JitOp::Nreverse
                if pc > 0 =>
            {
                if let JitOp::GetLocal(s) = ops[pc - 1]
                    && s < limit
                    && (modified & (1_u64 << s)) == 0
                {
                    non_fixnum |= 1_u64 << s;
                }
            }
            JitOp::Schar | JitOp::Aref | JitOp::Subseq { has_end: false } if pc > 0 => {
                if let JitOp::GetLocal(s) = ops[pc - 1]
                    && s < limit
                    && (modified & (1_u64 << s)) == 0
                {
                    mask |= 1_u64 << s;
                }
            }
            JitOp::Subseq { has_end: true } if pc >= 2 => {
                if let JitOp::GetLocal(s) = ops[pc - 1]
                    && s < limit
                    && (modified & (1_u64 << s)) == 0
                {
                    mask |= 1_u64 << s;
                }
                if let JitOp::GetLocal(s) = ops[pc - 2]
                    && s < limit
                    && (modified & (1_u64 << s)) == 0
                {
                    mask |= 1_u64 << s;
                }
            }
            _ => {}
        }
    }
    mask & !non_fixnum
}

fn analyze_dataflow(
    program: &JitProgram,
    depths: &[Option<u16>],
    declared_fixnum_params: u64,
    min_arity: u16,
) -> DataflowResult {
    let declared_fixnum_params =
        declared_fixnum_params | infer_fixnum_index_params(program, min_arity);
    let len = program.ops.len();
    let mut branch_targets = vec![false; len];
    for (src, &op) in program.ops.iter().enumerate() {
        if depths[src].is_none() {
            continue;
        }
        if let Some(t) = op.branch_target()
            && (t as usize) < len
        {
            branch_targets[t as usize] = true;
        }
    }

    let mut entry_extra = vec![0_u64; len];
    if !entry_extra.is_empty() {
        entry_extra[0] = declared_fixnum_params;
    }
    let pass1 = run_forward_masks(program, depths, &branch_targets, &entry_extra);
    let mut preheader_fixnum_guards = compute_preheader_guards(program, depths, &pass1);
    if !preheader_fixnum_guards.is_empty() {
        preheader_fixnum_guards[0] |= declared_fixnum_params;
    }
    let final_masks = if preheader_fixnum_guards.iter().any(|&g| g != 0) {
        run_forward_masks(program, depths, &branch_targets, &preheader_fixnum_guards)
    } else {
        pass1
    };

    let fixnum_masks = final_masks.iter().map(|m| m.fixnum).collect();
    let non_nil_masks = final_masks.iter().map(|m| m.non_nil).collect();
    let cons_masks = final_masks.iter().map(|m| m.cons).collect();
    let f64_masks = final_masks.iter().map(|m| m.f64).collect();
    DataflowResult {
        fixnum_masks,
        non_nil_masks,
        cons_masks,
        f64_masks,
        preheader_fixnum_guards,
    }
}

/// Compute static stack depths across branches and fail cleanly on uneven joins or invalid stacks.
#[must_use]
pub fn verify_layout(program: &JitProgram) -> Option<VerifiedLayout> {
    verify_layout_with_min(program, program.arity)
}

/// Verify stack layout and compute typeflow for fixed or `&optional` (`min_arity..=program.arity`) programs.
#[must_use]
pub fn verify_layout_with_min(program: &JitProgram, min_arity: u16) -> Option<VerifiedLayout> {
    verify_layout_with_declared(program, min_arity, 0)
}

/// Verify stack layout and compute typeflow seeding `declared_fixnum_params` at `pc = 0`.
#[must_use]
pub fn verify_layout_with_declared(
    program: &JitProgram,
    min_arity: u16,
    declared_fixnum_params: u64,
) -> Option<VerifiedLayout> {
    let len = program.ops.len();
    if len == 0
        || min_arity > program.arity
        || (program.arity > 8 && (min_arity != program.arity || program.arity > 64))
    {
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
            JitOp::Const(_)
            | JitOp::Nil
            | JitOp::True
            | JitOp::Dup
            | JitOp::GetLocal(_)
            | JitOp::GetCellLocal(_)
            | JitOp::GetUpval(_)
            | JitOp::GetFlatUpval(_)
            | JitOp::AddConstUpval { .. }
            | JitOp::GetGlobal(_) => {
                if matches!(op, JitOp::Dup) && d == 0 {
                    return None;
                }
                if let JitOp::GetLocal(s) | JitOp::GetCellLocal(s) = op
                    && s >= d
                {
                    return None;
                }
                let nd = d + 1;
                max_slots = max_slots.max(nd);
                visit_edge(pc + 1, nd, &mut depths, &mut work)?;
            }
            JitOp::Pop | JitOp::BindDynamic(_) => {
                if d == 0 {
                    return None;
                }
                visit_edge(pc + 1, d - 1, &mut depths, &mut work)?;
            }
            JitOp::SetLocal(s) | JitOp::SetCellLocal(s) => {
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
            | JitOp::CharEq2
            | JitOp::StrEq2
            | JitOp::Position2
            | JitOp::Nth
            | JitOp::Assoc
            | JitOp::RassocEqP
            | JitOp::Member2
            | JitOp::Max2
            | JitOp::Min2
            | JitOp::Subseq { has_end: false }
            | JitOp::Schar
            | JitOp::Aref
            | JitOp::InstanceSlotSet { .. }
            | JitOp::SetCar
            | JitOp::SetCdr
            | JitOp::Cmp2(_)
            | JitOp::Eq2
            | JitOp::Logbitp
            | JitOp::Eql2
            | JitOp::Cons => {
                if d < 2 {
                    return None;
                }
                visit_edge(pc + 1, d - 1, &mut depths, &mut work)?;
            }
            JitOp::SetElem(_) | JitOp::Subseq { has_end: true } => {
                if d < 3 {
                    return None;
                }
                visit_edge(pc + 1, d - 2, &mut depths, &mut work)?;
            }
            JitOp::Not
            | JitOp::Car
            | JitOp::Cdr
            | JitOp::Cadr
            | JitOp::Caddr
            | JitOp::Consp
            | JitOp::Listp
            | JitOp::CharCode
            | JitOp::CodeChar
            | JitOp::CharCase { .. }
            | JitOp::CharPred(_)
            | JitOp::Length
            | JitOp::Last1
            | JitOp::FillPointer
            | JitOp::Nreverse
            | JitOp::InstanceSlotGet(_)
        | JitOp::ClosSlotRead { .. }
            | JitOp::InstanceOfP(_)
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
            | JitOp::BindMV1
            | JitOp::SetUpval(_)
            | JitOp::SetGlobal(_) => {
                if d == 0 {
                    return None;
                }
                visit_edge(pc + 1, d, &mut depths, &mut work)?;
            }
            JitOp::CallGeneric { argc, .. } => {
                if argc == 0 || argc > 8 || d < u16::from(argc) {
                    return None;
                }
                visit_edge(pc + 1, d - u16::from(argc) + 1, &mut depths, &mut work)?;
            }
            JitOp::ClearMV | JitOp::UnbindDynamic(_) => {
                visit_edge(pc + 1, d, &mut depths, &mut work)?;
            }
            JitOp::HostCall { argc, pushes, .. } => {
                if argc > 16 || pushes > 1 || d < u16::from(argc) {
                    return None;
                }
                let nd = d - u16::from(argc) + u16::from(pushes);
                max_slots = max_slots.max(nd);
                visit_edge(pc + 1, nd, &mut depths, &mut work)?;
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
            JitOp::FusedArefMulAddLocal {
                acc,
                vec_a,
                vec_b,
                idx,
            } => {
                if acc >= d || vec_a >= d || vec_b >= d || idx >= d {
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
            JitOp::ConsStep {
                cur_slot,
                var_slot,
                target,
            } => {
                if cur_slot >= d || var_slot >= d {
                    return None;
                }
                visit_edge(pc + 1, d, &mut depths, &mut work)?;
                visit_edge(target as usize, d, &mut depths, &mut work)?;
            }
            JitOp::JumpIfBound { slot, target } => {
                if slot >= d {
                    return None;
                }
                visit_edge(pc + 1, d, &mut depths, &mut work)?;
                visit_edge(target as usize, d, &mut depths, &mut work)?;
            }
            JitOp::CallSelf(argc) => {
                if program.arity > 8
                    || u16::from(argc) < min_arity
                    || u16::from(argc) > program.arity
                    || d < u16::from(argc)
                {
                    return None;
                }
                visit_edge(pc + 1, d - u16::from(argc) + 1, &mut depths, &mut work)?;
            }
            JitOp::CallIndirect(argc) | JitOp::CallDirectClosure { argc, .. } => {
                if argc > 8 || d < u16::from(argc) + 1 {
                    return None;
                }
                visit_edge(pc + 1, d - u16::from(argc), &mut depths, &mut work)?;
            }
            JitOp::TailCallSelf(argc) => {
                if program.arity > 8
                    || u16::from(argc) < min_arity
                    || u16::from(argc) > program.arity
                    || d < u16::from(argc)
                {
                    return None;
                }
            }
            JitOp::CallExtern { argc, .. } => {
                if argc > 8 || d < u16::from(argc) {
                    return None;
                }
                visit_edge(pc + 1, d - u16::from(argc) + 1, &mut depths, &mut work)?;
            }
            JitOp::CallExternPadded { argc, pad_to, .. } => {
                if argc > 8 || pad_to > 8 || argc > pad_to || d < u16::from(argc) {
                    return None;
                }
                visit_edge(pc + 1, d - u16::from(argc) + 1, &mut depths, &mut work)?;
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

    if max_slots > 450 {
        return None;
    }
    let df = analyze_dataflow(program, &depths, declared_fixnum_params, min_arity);
    Some(VerifiedLayout {
        depths,
        max_slots,
        fixnum_masks: df.fixnum_masks,
        non_nil_masks: df.non_nil_masks,
        cons_masks: df.cons_masks,
        f64_masks: df.f64_masks,
        preheader_fixnum_guards: df.preheader_fixnum_guards,
    })
}

/// Shared execution context passed in `x28` across native JIT frames for L2 nursery
/// allocation, cons inspection, direct cross-chunk calls, and host callbacks.
/// Flat `#[repr(C)]` descriptor for direct ARM64 JIT read/write of simple vectors and ASCII strings.
#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct JitVecDesc {
    pub ptr: *mut u8,
    pub len: u32,
    pub kind: u32,
}

impl JitVecDesc {
    pub const KIND_INELIGIBLE: u32 = 0;
    pub const KIND_GENERAL: u32 = 1;
    pub const KIND_ASCII_STR: u32 = 2;
    pub const KIND_U8: u32 = 3;
    pub const KIND_I32: u32 = 4;
    pub const KIND_F64: u32 = 5;
    /// Read-only ASCII string slice (`SpecializedVector::StringSlice`). Read paths accept
    /// both `KIND_ASCII_STR` (2) and `KIND_ASCII_STR_RO` (6); write paths (`emit_set_elem`)
    /// require `KIND_ASCII_STR` (2) so mutations fall back to `host_op::SET_ELEM` -> CoW.
    pub const KIND_ASCII_STR_RO: u32 = 6;

    #[inline]
    pub fn from_sv_in(items: &mut [SpecializedVector], idx: usize) -> Self {
        match items[idx] {
            SpecializedVector::StringSlice {
                base_idx,
                start,
                len,
            } => {
                if let Some(SpecializedVector::String(s)) = items.get(base_idx as usize) {
                    let st = start as usize;
                    let ln = len as usize;
                    if let Some(sub) = s.get(st..st + ln)
                        && sub.is_ascii()
                    {
                        return Self {
                            ptr: sub.as_ptr().cast_mut(),
                            len,
                            kind: Self::KIND_ASCII_STR_RO,
                        };
                    }
                }
                return Self::default();
            }
            SpecializedVector::GeneralSlice {
                base_idx,
                start,
                len,
            } => {
                if let Some(SpecializedVector::General(vec)) = items.get_mut(base_idx as usize) {
                    let st = start as usize;
                    let ln = len as usize;
                    if let Some(sub) = vec.get_mut(st..st + ln) {
                        return Self {
                            ptr: sub.as_mut_ptr().cast::<u8>(),
                            len,
                            kind: Self::KIND_GENERAL,
                        };
                    }
                }
                return Self::default();
            }
            _ => {}
        }
        Self::from_sv(&mut items[idx])
    }

    #[inline]
    pub fn from_sv(sv: &mut SpecializedVector) -> Self {
        match sv {
            SpecializedVector::General(vec) => Self {
                ptr: vec.as_mut_ptr().cast::<u8>(),
                len: vec.len().min(u32::MAX as usize) as u32,
                kind: Self::KIND_GENERAL,
            },
            SpecializedVector::GeneralSlice { .. } | SpecializedVector::StringSlice { .. } => {
                Self::default()
            }
            SpecializedVector::String(s) => {
                if s.is_ascii() {
                    // SAFETY: Verified ASCII-only UTF-8 string; ARM64 JIT only writes bytes < 0x80.
                    let ptr = unsafe { s.as_mut_vec().as_mut_ptr() };
                    Self {
                        ptr,
                        len: s.len().min(u32::MAX as usize) as u32,
                        kind: Self::KIND_ASCII_STR,
                    }
                } else {
                    Self::default()
                }
            }
            SpecializedVector::U8(vec) => Self {
                ptr: vec.as_mut_ptr(),
                len: vec.len().min(u32::MAX as usize) as u32,
                kind: Self::KIND_U8,
            },
            SpecializedVector::I32(vec) => Self {
                ptr: vec.as_mut_ptr().cast::<u8>(),
                len: vec.len().min(u32::MAX as usize) as u32,
                kind: Self::KIND_I32,
            },
            SpecializedVector::F64(vec) => Self {
                ptr: vec.as_mut_ptr().cast::<u8>(),
                len: vec.len().min(u32::MAX as usize) as u32,
                kind: Self::KIND_F64,
            },
        }
    }
}

/// Incrementally synchronize `descs` and `fps` against `items` in `O(new + dirty)` time.
pub fn sync_jit_vec_descs<S: std::hash::BuildHasher>(
    descs: &mut Vec<JitVecDesc>,
    fps: &mut Vec<i32>,
    items: &mut [SpecializedVector],
    dirty: &mut Vec<u32>,
    meta_map: &HashMap<u32, VectorMeta, S>,
) {
    if descs.len() > items.len() {
        descs.clear();
        fps.clear();
    }
    if fps.len() != descs.len() {
        fps.clear();
        descs.clear();
    }
    let start = descs.len();
    let has_meta = !meta_map.is_empty();
    for i in start..items.len() {
        let idx = i as u32;
        let meta = if has_meta { meta_map.get(&idx) } else { None };
        let fp_i32 = meta.map_or(-1, |m| {
            if m.displaced_to.is_some() {
                -1
            } else {
                m.fill_pointer
                    .and_then(|fp| i32::try_from(fp).ok())
                    .unwrap_or(-1)
            }
        });
        fps.push(fp_i32);
        let ineligible = meta.is_some_and(|m| {
            m.displaced_to.is_some() || m.fill_pointer.is_some() || m.string_chars.is_some()
        });
        descs.push(if ineligible {
            JitVecDesc::default()
        } else {
            JitVecDesc::from_sv_in(items, i)
        });
    }
    for idx in dirty.drain(..) {
        let i = idx as usize;
        if i >= items.len() {
            continue;
        }
        let meta = if has_meta { meta_map.get(&idx) } else { None };
        fps[i] = meta.map_or(-1, |m| {
            if m.displaced_to.is_some() {
                -1
            } else {
                m.fill_pointer
                    .and_then(|fp| i32::try_from(fp).ok())
                    .unwrap_or(-1)
            }
        });
        let ineligible = meta.is_some_and(|m| {
            m.displaced_to.is_some() || m.fill_pointer.is_some() || m.string_chars.is_some()
        });
        descs[i] = if ineligible {
            JitVecDesc::default()
        } else {
            JitVecDesc::from_sv_in(items, i)
        };
    }
}

/// Flat 16-byte instance storage descriptor exposed to Tier-2 ARM64 JIT (`InstanceSlotGet`/`Set`).
#[repr(C)]
#[derive(Copy, Clone, Debug, Default)]
pub struct JitInstDesc {
    pub ptr: *mut Value,
    pub len: u64,
}

/// Incrementally synchronize instance descriptors against `instances` in `O(new + dirty)` time.
pub fn sync_jit_inst_descs(
    descs: &mut Vec<JitInstDesc>,
    instances: &mut rucl_core::InstanceSlab,
    dirty: &mut Vec<u32>,
) {
    if instances.all_dirty || descs.len() > instances.len() {
        descs.clear();
        instances.all_dirty = false;
    }
    let start = descs.len();
    for i in start..instances.len() {
        if let Some((ptr, len)) = instances.slots_ptr_and_len(i) {
            descs.push(JitInstDesc { ptr, len });
        }
    }
    for idx in dirty.drain(..) {
        let i = idx as usize;
        if i < descs.len()
            && let Some((ptr, len)) = instances.slots_ptr_and_len(i)
        {
            descs[i] = JitInstDesc { ptr, len };
        }
    }
}

/// Pre-allocated small general vector slot (`SpecializedVector::General(vec![NIL; len])`)
/// for zero-`host_call` inline ARM64 `MAKE-ARRAY`.
#[repr(C)]
#[derive(Copy, Clone, Debug)]
pub struct JitVecPoolSlot {
    pub data_ptr: *mut u8,
    pub vec_idx: u32,
    pub pad: u32,
}

impl Default for JitVecPoolSlot {
    fn default() -> Self {
        Self {
            data_ptr: std::ptr::null_mut(),
            vec_idx: 0,
            pad: 0,
        }
    }
}

/// Exact-length bucket header for the 16-bucket (`len = 0..=15`) inline ARM64 `MAKE-ARRAY` pool.
#[repr(C)]
#[derive(Copy, Clone, Debug)]
pub struct JitVecPoolBucket {
    pub ptr: *const JitVecPoolSlot,
    pub len: u32,
    pub pad: u32,
}

impl Default for JitVecPoolBucket {
    fn default() -> Self {
        Self {
            ptr: std::ptr::null(),
            len: 0,
            pad: 0,
        }
    }
}

#[repr(C)]
pub struct JitRuntimeCtx {
    pub nursery_ptr: *mut Cons,
    pub nursery_len: u32,
    pub nursery_cap: u32,
    pub old_ptr: *const Cons,
    pub old_len: u32,
    pub jit_entries_len: u32,
    pub jit_entries_ptr: *const usize,
    pub floats_ptr: *mut f64,
    pub floats_len: u32,
    pub floats_cap: u32,
    pub host_ptr: *mut c_void,
    pub host_fn: usize,
    pub host_status: u32,
    pub mv_active: u32,
    pub cur_closure_idx: u32,
    pub vec_descs_len: u32,
    pub vec_descs_ptr: *const JitVecDesc,
    pub inst_descs_ptr: *const JitInstDesc,
    pub inst_descs_len: u32,
    pub vec_fps_len: u32,
    pub vec_fps_ptr: *const i32,
    pub jit_arities_ptr: *const u32,
    pub jit_arities_len: u32,
    pub closure_bcs_len: u32,
    pub closure_bcs_ptr: *const u32,
    pub lexical_cells_ptr: *mut Value,
    pub lexical_cells_len: u32,
    pub closure_upvals_meta_len: u32,
    pub closure_upvals_meta_ptr: *const u64,
    pub closure_upvals_data_ptr: *const u32,
    pub closure_upvals_data_len: u32,
    pub symbols_len: u32,
    pub symbols_ptr: *mut rucl_core::SymbolEntry,
    pub cur_upvals_ptr: *const u32,
    pub cur_upvals_len: u32,
    pub cur_upvals_pad: u32,
    pub native_closures_ptr: *const JitNativeClosure,
    pub native_closures_len: u32,
    pub native_closures_pad: u32,
    pub mv_val1: u64,
    pub ht_descs_ptr: *mut JitHtDesc,
    pub ht_descs_len: u32,
    pub ht_dirty: u32,
    pub dyn_saves_ptr: *mut JitDynSave,
    pub dyn_saves_len: u32,
    pub dyn_saves_cap: u32,
    pub ht_dirty_buf: [u32; 8],
    pub mv_val2: u64,
    pub mv_val3: u64,
    pub closure_descs_ptr: *const JitClosureDesc,
    pub closure_descs_len: u32,
    pub closure_descs_pad: u32,
    pub vec_pool_buckets_ptr: *mut JitVecPoolBucket,
    pub vec_pool_buckets_len: u32,
    pub vec_pool_buckets_pad: u32,
    pub sym_values_ptr: *mut Value,
    pub str_slice_pool_ptr: *mut u32,
    pub str_slice_pool_len: u32,
    pub str_slice_log_len: u32,
    pub str_slice_log_ptr: *mut JitStrSliceEntry,
    pub str_slice_log_cap: u32,
    pub str_slice_pad: u32,
}

/// 16-byte log entry written by inline ARM64 `SUBSEQ` when allocating a `StringSlice`
/// directly from `JitRuntimeCtx::str_slice_pool_ptr`, flushed back into `VectorSlab`
/// before any Rust host call or GC cycle.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct JitStrSliceEntry {
    pub slice_idx: u32,
    pub parent_idx: u32,
    pub start: u32,
    pub len: u32,
}

/// Flat 32-byte per-closure direct-call descriptor inspired by SBCL's `(LDR LR, [LEXENV, #-3]; BLR LR)`.
/// Replaces 6 dependent table loads & 4 bounds checks in `JitOp::CallIndirect` with a single cache-line load.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct JitClosureDesc {
    pub entry_addr: usize,
    pub upvals_ptr: *const u32,
    pub arity_packed: u32,
    pub upvals_len: u32,
    pub pad: u64,
}

impl Default for JitClosureDesc {
    fn default() -> Self {
        Self {
            entry_addr: 0,
            upvals_ptr: std::ptr::null(),
            arity_packed: 0,
            upvals_len: 0,
            pad: 0,
        }
    }
}

/// Flat 32-byte open-addressed hash table descriptor for zero-FFI inline ARM64 `GETHASH` / `SET_GETHASH`.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct JitHtDesc {
    pub buckets_ptr: *mut u32,
    pub entries_ptr: *mut u64,
    pub buckets_mask: u32,
    pub entries_len: u32,
    pub entries_cap: u32,
    pub test_kind: u32,
}

impl Default for JitHtDesc {
    fn default() -> Self {
        Self {
            buckets_ptr: std::ptr::null_mut(),
            entries_ptr: std::ptr::null_mut(),
            buckets_mask: 0,
            entries_len: 0,
            entries_cap: 0,
            test_kind: 0,
        }
    }
}

/// Populate `descs` from `hash_tables`, pre-reserving `entries` up to the 0.7 load limit so
/// inline ARM64 `SET_GETHASH` only falls back to Rust on actual bucket-array rehashes.
fn build_ht_desc(ht: &mut rucl_core::LispHashTable) -> JitHtDesc {
    let test_kind = match ht.test {
        rucl_core::HashTest::Eq => 0,
        rucl_core::HashTest::Eql => 1,
        rucl_core::HashTest::Equal => 2,
        rucl_core::HashTest::Equalp => 3,
    };
    let tombstones = ht.tombstones();
    let b_len = ht.buckets_slice_mut().len();
    let b_ptr = ht.buckets_slice_mut().as_mut_ptr();
    let entries = ht.entries_vec_mut();
    let e_len = entries.len();
    let load_limit = if b_len == 0 {
        0
    } else {
        ((b_len * 3) / 4).saturating_sub(tombstones + 1)
    };
    if load_limit > entries.capacity() {
        entries.reserve(load_limit - entries.len());
    }
    let e_cap = load_limit.min(entries.capacity());
    JitHtDesc {
        buckets_ptr: b_ptr,
        entries_ptr: entries.as_mut_ptr().cast::<u64>(),
        buckets_mask: b_len.saturating_sub(1) as u32,
        entries_len: e_len as u32,
        entries_cap: e_cap as u32,
        test_kind,
    }
}

/// Incrementally synchronize hash-table descriptors in `O(new + dirty)` time.
pub fn fill_ht_descs(
    descs: &mut Vec<JitHtDesc>,
    hash_tables: &mut [rucl_core::LispHashTable],
    dirty: &mut Vec<u32>,
) {
    if descs.len() > hash_tables.len() {
        descs.clear();
    }
    for ht in &mut hash_tables[descs.len()..] {
        descs.push(build_ht_desc(ht));
    }
    for idx in dirty.drain(..) {
        let i = idx as usize;
        if i < descs.len()
            && let Some(ht) = hash_tables.get_mut(i)
        {
            descs[i] = build_ht_desc(ht);
        }
    }
}

/// Sync any inline ARM64 `SET_GETHASH` insertions back to `LispHashTable::entries` lengths.
#[inline(always)]
pub fn sync_ht_desc_one(desc: &JitHtDesc, ht: &mut rucl_core::LispHashTable) {
    let new_len = desc.entries_len as usize;
    let entries = ht.entries_vec_mut();
    if new_len > entries.len() && new_len <= entries.capacity() {
        // SAFETY: Inline ARM64 `SET_GETHASH` initialized `entries[old_len..new_len]`
        // with valid `(hash, key, val)` `HtEntry` structs before incrementing `desc.entries_len`.
        unsafe {
            entries.set_len(new_len);
        }
    }
}

pub fn sync_ht_descs_from_slice(
    descs: &[JitHtDesc],
    hash_tables: &mut [rucl_core::LispHashTable],
) {
    for (desc, ht) in descs.iter().zip(hash_tables.iter_mut()) {
        sync_ht_desc_one(desc, ht);
    }
}

/// Flat 32-byte mirror of simple `NativeClosure` variants for inline ARM64 JIT dispatch.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct JitNativeClosure {
    pub kind: u64,
    pub a: u64,
    pub b: u64,
    pub pad: u64,
}

impl JitNativeClosure {
    pub const KIND_FALLBACK: u64 = 0;
    pub const KIND_CONJOIN2: u64 = 1;
    pub const KIND_DISJOIN2: u64 = 2;
    pub const KIND_COMPOSE2: u64 = 3;
    pub const KIND_CURRY1: u64 = 4;
    pub const KIND_RCURRY1: u64 = 5;
    pub const KIND_CONSTANTLY: u64 = 6;
}

impl JitRuntimeCtx {
    /// Create a zeroed `JitRuntimeCtx` ready for `refresh_from_vecs` + `JitCode::call_with_ctx`.
    #[inline]
    #[must_use]
    pub fn new_empty(closure_idx: Option<u32>) -> Self {
        Self {
            nursery_ptr: std::ptr::null_mut(),
            nursery_len: 0,
            nursery_cap: 0,
            old_ptr: std::ptr::null(),
            old_len: 0,
            jit_entries_len: 0,
            jit_entries_ptr: std::ptr::null(),
            floats_ptr: std::ptr::null_mut(),
            floats_len: 0,
            floats_cap: 0,
            host_ptr: std::ptr::null_mut(),
            host_fn: 0,
            host_status: 0,
            mv_active: 0,
            cur_closure_idx: closure_idx.unwrap_or(u32::MAX),
            vec_descs_len: 0,
            vec_descs_ptr: std::ptr::null(),
            inst_descs_ptr: std::ptr::null(),
            inst_descs_len: 0,
            vec_fps_len: 0,
            vec_fps_ptr: std::ptr::null(),
            jit_arities_ptr: std::ptr::null(),
            jit_arities_len: 0,
            closure_bcs_len: 0,
            closure_bcs_ptr: std::ptr::null(),
            lexical_cells_ptr: std::ptr::null_mut(),
            lexical_cells_len: 0,
            closure_upvals_meta_len: 0,
            closure_upvals_meta_ptr: std::ptr::null(),
            closure_upvals_data_ptr: std::ptr::null(),
            closure_upvals_data_len: 0,
            symbols_len: 0,
            symbols_ptr: std::ptr::null_mut(),
            cur_upvals_ptr: std::ptr::null(),
            cur_upvals_len: 0,
            cur_upvals_pad: 0,
            native_closures_ptr: std::ptr::null(),
            native_closures_len: 0,
            native_closures_pad: 0,
            mv_val1: 0,
            ht_descs_ptr: std::ptr::null_mut(),
            ht_descs_len: 0,
            ht_dirty: 0,
            dyn_saves_ptr: std::ptr::null_mut(),
            dyn_saves_len: 0,
            dyn_saves_cap: 0,
            ht_dirty_buf: [0; 8],
            mv_val2: 0,
            mv_val3: 0,
            closure_descs_ptr: std::ptr::null(),
            closure_descs_len: 0,
            closure_descs_pad: 0,
            vec_pool_buckets_ptr: std::ptr::null_mut(),
            vec_pool_buckets_len: 0,
            vec_pool_buckets_pad: 0,
            sym_values_ptr: std::ptr::null_mut(),
            str_slice_pool_ptr: std::ptr::null_mut(),
            str_slice_pool_len: 0,
            str_slice_log_len: 0,
            str_slice_log_ptr: std::ptr::null_mut(),
            str_slice_log_cap: 0,
            str_slice_pad: 0,
        }
    }

    /// Synchronize `cur_upvals_ptr` (offset 192) and `cur_upvals_len` (offset 200) for `cur_closure_idx`.
    #[inline]
    pub fn sync_cur_closure_upvals(&mut self) {
        let c_idx = self.cur_closure_idx as usize;
        if c_idx < self.closure_upvals_meta_len as usize && !self.closure_upvals_meta_ptr.is_null() {
            let meta = unsafe { *self.closure_upvals_meta_ptr.add(c_idx) };
            let off = (meta >> 32) as usize;
            let len = (meta & 0xFFFF_FFFF) as usize;
            if off.saturating_add(len) <= self.closure_upvals_data_len as usize
                && !self.closure_upvals_data_ptr.is_null()
            {
                self.cur_upvals_ptr = unsafe { self.closure_upvals_data_ptr.add(off) };
                self.cur_upvals_len = len as u32;
                return;
            }
        }
        self.cur_upvals_ptr = std::ptr::null();
        self.cur_upvals_len = 0;
    }

    /// Expose `SymbolTable` entries (`sizeof == 64`, `offset_of(value) == 0`) for inline `GetGlobal`/`SetGlobal`.
    #[inline]
    pub fn set_symbols(&mut self, symbols: &mut [rucl_core::SymbolEntry]) {
        self.symbols_len = symbols.len().min(u32::MAX as usize) as u32;
        self.symbols_ptr = symbols.as_mut_ptr();
    }

    /// Expose `Vm::lexical_cells` for inline `GetCellLocal`/`SetCellLocal`/`GetUpval`/`SetUpval`.
    /// Passing an empty slice disables inline access cleanly (forcing bridged AST host fallback).
    #[inline]
    pub fn set_lexical_cells(&mut self, cells: &mut [Value]) {
        self.lexical_cells_len = cells.len().min(u32::MAX as usize) as u32;
        self.lexical_cells_ptr = cells.as_mut_ptr();
    }

    /// Expose per-closure upvalue cell spans `(offset << 32) | len` and packed cell indices.
    #[inline]
    pub fn set_closure_upvals(&mut self, meta: &[u64], data: &[u32]) {
        self.closure_upvals_meta_len = meta.len().min(u32::MAX as usize) as u32;
        self.closure_upvals_meta_ptr = meta.as_ptr();
        self.closure_upvals_data_len = data.len().min(u32::MAX as usize) as u32;
        self.closure_upvals_data_ptr = data.as_ptr();
        self.sync_cur_closure_upvals();
    }

    /// Expose packed `(min_arity | (max_arity << 16))` array for direct native `CallIndirect`.
    #[inline]
    pub fn set_jit_arities(&mut self, arities: &[u32]) {
        self.jit_arities_len = arities.len().min(u32::MAX as usize) as u32;
        self.jit_arities_ptr = arities.as_ptr();
    }

    /// Expose flat `Closure -> Option<bc_idx>` (`u32::MAX` if None) map for inline closure dispatch.
    #[inline]
    pub fn set_closure_bcs(&mut self, bcs: &[u32]) {
        self.closure_bcs_len = bcs.len().min(u32::MAX as usize) as u32;
        self.closure_bcs_ptr = bcs.as_ptr();
    }

    /// Expose flat 32-byte `JitClosureDesc` slice for single-cache-line ARM64 `CallIndirect`.
    #[inline]
    pub fn set_closure_descs(&mut self, descs: &[JitClosureDesc]) {
        self.closure_descs_len = descs.len().min(u32::MAX as usize) as u32;
        self.closure_descs_ptr = descs.as_ptr();
    }

    /// Expose 16 exact-length buckets for zero-`host_call` ARM64 `MAKE-ARRAY`.
    #[inline]
    pub fn set_vec_pool_buckets(&mut self, buckets: &mut [JitVecPoolBucket; 16]) {
        self.vec_pool_buckets_len = 16;
        self.vec_pool_buckets_ptr = buckets.as_mut_ptr();
    }

    /// Expose pre-allocated `StringSlice` vector-ID pool and write-log for zero-FFI
    /// inline ARM64 `SUBSEQ` on `KIND_ASCII_STR_RO` strings (`> 6` bytes).
    pub fn set_str_slice_pool(&mut self, pool: &mut Vec<u32>, log: &mut Vec<JitStrSliceEntry>) {
        self.str_slice_pool_ptr = pool.as_mut_ptr();
        self.str_slice_pool_len = pool.len().min(u32::MAX as usize) as u32;
        self.str_slice_log_ptr = log.as_mut_ptr();
        self.str_slice_log_cap = log.capacity().min(u32::MAX as usize) as u32;
        self.str_slice_log_len = log.len().min(u32::MAX as usize) as u32;
    }

    /// Sync inline ARM64 `SUBSEQ` pool length and write-log back into VM `Vec`s.
    #[inline]
    pub fn sync_str_slice_log_to_vec(
        &self,
        pool: &mut Vec<u32>,
        log: &mut Vec<JitStrSliceEntry>,
    ) {
        let new_pool_len = self.str_slice_pool_len as usize;
        if new_pool_len < pool.len() {
            pool.truncate(new_pool_len);
        }
        let new_log_len = self.str_slice_log_len as usize;
        if new_log_len != log.len() && new_log_len <= log.capacity() {
            // SAFETY: Inline ARM64 `SUBSEQ` initializes all 4 `u32` fields of each
            // `JitStrSliceEntry` before incrementing `str_slice_log_len`.
            unsafe {
                log.set_len(new_log_len);
            }
        }
    }

    /// Expose flat `JitVecDesc` slice to Tier-2 ARM64 JIT (`AREF`, `SCHAR`, `LENGTH`, `SET_ELEM`).
    #[inline]
    pub fn set_vec_descs(&mut self, descs: &[JitVecDesc]) {
        self.vec_descs_len = descs.len().min(u32::MAX as usize) as u32;
        self.vec_descs_ptr = descs.as_ptr();
    }

    /// Expose flat fill-pointer `i32` slice (`-1` if absent) to Tier-2 ARM64 JIT (`FillPointer`).
    #[inline]
    pub fn set_vec_fps(&mut self, fps: &[i32]) {
        self.vec_fps_len = fps.len().min(u32::MAX as usize) as u32;
        self.vec_fps_ptr = fps.as_ptr();
    }

    /// Expose flat `JitInstDesc` slice to Tier-2 ARM64 JIT (`InstanceSlotGet`, `InstanceSlotSet`).
    #[inline]
    pub fn set_inst_descs(&mut self, descs: &[JitInstDesc]) {
        self.inst_descs_len = descs.len().min(u32::MAX as usize) as u32;
        self.inst_descs_ptr = descs.as_ptr();
    }

    /// Expose flat `JitHtDesc` slice to Tier-2 ARM64 JIT (`GETHASH`, `SET_GETHASH`).
    #[inline]
    pub fn set_dyn_saves(&mut self, saves: &mut Vec<JitDynSave>) {
        self.dyn_saves_ptr = saves.as_mut_ptr();
        self.dyn_saves_len = saves.len().min(u32::MAX as usize) as u32;
        self.dyn_saves_cap = saves.capacity().min(u32::MAX as usize) as u32;
    }

    #[inline]
    pub fn sync_dyn_saves_to_vec(&self, saves: &mut Vec<JitDynSave>) {
        let new_len = self.dyn_saves_len as usize;
        if new_len != saves.len() && new_len <= saves.capacity() {
            // SAFETY: Inline ARM64 `BindDynamic` initializes `(sym, pad, val)` before
            // incrementing `dyn_saves_len`, and `UnbindDynamic` only decrements it.
            unsafe {
                saves.set_len(new_len);
            }
        }
    }

    #[inline]
    pub fn set_ht_descs(&mut self, descs: &mut [JitHtDesc]) {
        self.ht_descs_len = descs.len().min(u32::MAX as usize) as u32;
        self.ht_descs_ptr = descs.as_mut_ptr();
    }

    /// Flush any native JIT bump-allocated conses and floats back into VM heap vectors.
    #[inline]
    pub fn sync_to_vecs(
        &self,
        nursery: &mut Vec<Cons>,
        total_cons_allocated: &mut u64,
        floats: &mut Vec<f64>,
    ) {
        let orig_n = nursery.len();
        let final_n = self.nursery_len as usize;
        debug_assert!(final_n >= orig_n && final_n <= nursery.capacity());
        if final_n > orig_n && final_n <= nursery.capacity() {
            // SAFETY: Native `Cons` path initialized every cell in `orig_n..final_n`.
            unsafe {
                nursery.set_len(final_n);
            }
            *total_cons_allocated += (final_n - orig_n) as u64;
        }
        let orig_f = floats.len();
        let final_f = self.floats_len as usize;
        debug_assert!(final_f >= orig_f && final_f <= floats.capacity());
        if final_f > orig_f && final_f <= floats.capacity() {
            // SAFETY: Native `DoubleFloat` boxing initialized every f64 in `orig_f..final_f`.
            unsafe {
                floats.set_len(final_f);
            }
        }
    }

    /// Refresh buffer pointers and lengths after a host callback may have mutated/reallocated heaps.
    #[inline]
    pub fn refresh_from_vecs(
        &mut self,
        nursery: &mut Vec<Cons>,
        old: &[Cons],
        floats: &mut Vec<f64>,
        jit_entries: &[usize],
    ) {
        self.nursery_ptr = nursery.as_mut_ptr();
        self.nursery_len = nursery.len().min(u32::MAX as usize) as u32;
        self.nursery_cap = nursery.capacity().min(u32::MAX as usize) as u32;
        self.old_ptr = old.as_ptr();
        self.old_len = old.len().min(u32::MAX as usize) as u32;
        self.jit_entries_len = jit_entries.len().min(u32::MAX as usize) as u32;
        self.jit_entries_ptr = jit_entries.as_ptr();
        self.floats_ptr = floats.as_mut_ptr();
        self.floats_len = floats.len().min(u32::MAX as usize) as u32;
        self.floats_cap = floats.capacity().min(u32::MAX as usize) as u32;
    }
}

unsafe extern "C" fn jit_host_trampoline(
    ctx: *mut JitRuntimeCtx,
    op_kind: u32,
    op_arg: u64,
    args_ptr: *const u64,
    argc: u32,
    out_val: *mut u64,
) -> u32 {
    // SAFETY: `ctx` is a valid `&mut JitRuntimeCtx` from `call_with_host_full`, `host_ptr` points to
    // `&mut dyn JitHost` alive on the caller frame, and `args_ptr` holds `argc` initialized `u64` Values.
    unsafe {
        let ctx_ref = &mut *ctx;
        if ctx_ref.host_ptr.is_null() {
            ctx_ref.host_status = 1;
            return 1;
        }
        let host: &mut dyn JitHost = &mut **ctx_ref.host_ptr.cast::<&mut dyn JitHost>();
        let args_slice = if argc == 0 || args_ptr.is_null() {
            &[][..]
        } else {
            std::slice::from_raw_parts(args_ptr.cast::<Value>(), argc as usize)
        };
        if let Some(v) = host.host_call(ctx_ref, op_kind, op_arg, args_slice) {
            if !out_val.is_null() {
                *out_val = v.0;
            }
            0
        } else {
            ctx_ref.host_status = 1;
            1
        }
    }
}

/// Native compiled code handle backed by executable memory.
///
/// Cloning is O(1) via `Arc<JitCode>` and dropping unmaps the JIT slab automatically.
pub struct JitCode {
    pub(crate) ptr: *mut std::ffi::c_void,
    pub(crate) len: usize,
    pub(crate) min_arity: u16,
    pub(crate) max_arity: u16,
    pub(crate) entry: unsafe extern "C" fn(*const u64, *mut JitRuntimeCtx) -> u64,
    pub(crate) internal_entry: usize,
    pub(crate) code_bytes: usize,
}

// Compiled machine code is immutable read-only/exec-only after emission and stateless across calls.
unsafe impl Send for JitCode {}
unsafe impl Sync for JitCode {}

impl std::fmt::Debug for JitCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JitCode")
            .field("min_arity", &self.min_arity)
            .field("max_arity", &self.max_arity)
            .field("code_bytes", &self.code_bytes)
            .finish_non_exhaustive()
    }
}

impl JitCode {
    /// Emitted native machine code size in bytes.
    #[inline]
    #[must_use]
    pub const fn code_len(&self) -> usize {
        self.code_bytes
    }

    /// Execute native code with `args`, returning `None` if execution deoptimized (e.g. non-fixnum or overflow).
    #[inline]
    #[must_use]
    pub fn call(&self, args: &[Value]) -> Option<Value> {
        let mut ctx = JitRuntimeCtx::new_empty(None);
        self.call_raw(args, &mut ctx)
    }

    /// Execute native code with direct L2-cache nursery access and cross-chunk JIT call table.
    #[inline]
    #[must_use]
    pub fn call_with_arena(
        &self,
        args: &[Value],
        nursery: &mut Vec<Cons>,
        old: &[Cons],
        total_cons_allocated: &mut u64,
        jit_entries: &[usize],
    ) -> Option<Value> {
        let mut empty_floats = Vec::new();
        self.call_with_heaps(
            args,
            nursery,
            old,
            total_cons_allocated,
            &mut empty_floats,
            jit_entries,
        )
    }

    /// Execute native code with direct L2 nursery, `f64` heap arena, and cross-chunk JIT table.
    #[inline]
    #[must_use]
    pub fn call_with_heaps(
        &self,
        args: &[Value],
        nursery: &mut Vec<Cons>,
        old: &[Cons],
        total_cons_allocated: &mut u64,
        floats: &mut Vec<f64>,
        jit_entries: &[usize],
    ) -> Option<Value> {
        if args.len() < usize::from(self.min_arity) || args.len() > usize::from(self.max_arity) {
            return None;
        }
        let mut ctx = JitRuntimeCtx::new_empty(None);
        ctx.refresh_from_vecs(nursery, old, floats, jit_entries);
        let val = self.call_raw(args, &mut ctx)?;
        ctx.sync_to_vecs(nursery, total_cons_allocated, floats);
        Some(val)
    }

    /// Execute native code with full host callback bridge (`JitHost`), L2 nursery, and float heap.
    #[inline]
    #[allow(clippy::too_many_arguments)]
    pub fn call_with_host(
        &self,
        args: &[Value],
        nursery: &mut Vec<Cons>,
        old: &[Cons],
        total_cons_allocated: &mut u64,
        floats: &mut Vec<f64>,
        jit_entries: &[usize],
        host: &mut dyn JitHost,
    ) -> JitHostCallResult {
        let mut mv_active = false;
        self.call_with_host_full(
            args,
            nursery,
            old,
            total_cons_allocated,
            floats,
            jit_entries,
            None,
            &mut mv_active,
            host,
        )
    }

    /// Execute native code using a caller-prepared `JitRuntimeCtx` (caller calls `refresh_from_vecs`
    /// before and `sync_to_vecs` after, avoiding disjoint borrow conflicts on host structs).
    #[inline]
    pub fn call_with_ctx(
        &self,
        args: &[Value],
        ctx: &mut JitRuntimeCtx,
        mut host: &mut dyn JitHost,
    ) -> JitHostCallResult {
        if args.len() < usize::from(self.min_arity) || args.len() > usize::from(self.max_arity) {
            return JitHostCallResult::Deopt;
        }
        let saved_host_ptr = ctx.host_ptr;
        let saved_host_fn = ctx.host_fn;
        let host_fat_ptr: *mut &mut dyn JitHost = &raw mut host;
        ctx.host_ptr = host_fat_ptr.cast::<c_void>();
        ctx.host_fn = jit_host_trampoline as *const () as usize;
        ctx.host_status = 0;
        let res = self.call_raw(args, ctx);
        ctx.host_ptr = saved_host_ptr;
        ctx.host_fn = saved_host_fn;
        if ctx.host_status != 0 {
            JitHostCallResult::HostError
        } else if let Some(val) = res {
            JitHostCallResult::Value(val)
        } else {
            JitHostCallResult::Deopt
        }
    }

    /// Execute a compiled 2-argument function across `(k, v)` pairs while hoisting
    /// `host_ptr`/`host_fn` setup across the entire batch.
    #[inline]
    pub fn call_2arg_batch(
        &self,
        pairs: &[(Value, Value)],
        ctx: &mut JitRuntimeCtx,
        mut host: &mut dyn JitHost,
    ) -> Result<(), (usize, JitHostCallResult)> {
        if pairs.is_empty() {
            return Ok(());
        }
        if self.min_arity > 2 || self.max_arity < 2 {
            return Err((0, JitHostCallResult::Deopt));
        }
        let host_fat_ptr: *mut &mut dyn JitHost = &raw mut host;
        ctx.host_ptr = host_fat_ptr.cast::<c_void>();
        ctx.host_fn = jit_host_trampoline as *const () as usize;
        let mut padded = [Value::UNBOUND; 8];
        let mut idx = 0usize;
        while idx < pairs.len() {
            let (k, v) = pairs[idx];
            padded[0] = k;
            padded[1] = v;
            ctx.host_status = 0;
            ctx.mv_active = 0;
            // SAFETY: `padded` has length 8 (`>= max_arity`) with `k, v` in slots 0..2 and
            // `Value::UNBOUND` for any omitted `&optional` slots; `ctx` points to valid runtime buffers.
            let raw = unsafe { (self.entry)(padded.as_ptr().cast::<u64>(), ctx) };
            let val = Value(raw);
            if ctx.host_status != 0 {
                ctx.host_ptr = std::ptr::null_mut();
                return Err((idx, JitHostCallResult::HostError));
            }
            if val == Value::UNBOUND {
                ctx.host_ptr = std::ptr::null_mut();
                return Err((idx, JitHostCallResult::Deopt));
            }
            idx += 1;
        }
        ctx.host_ptr = std::ptr::null_mut();
        Ok(())
    }

    /// Execute native code with host bridge, active closure index, and multiple-value flag tracking.
    #[inline]
    #[allow(clippy::too_many_arguments)]
    pub fn call_with_host_full(
        &self,
        args: &[Value],
        nursery: &mut Vec<Cons>,
        old: &[Cons],
        total_cons_allocated: &mut u64,
        floats: &mut Vec<f64>,
        jit_entries: &[usize],
        closure_idx: Option<u32>,
        mv_active: &mut bool,
        host: &mut dyn JitHost,
    ) -> JitHostCallResult {
        let mut ctx = JitRuntimeCtx::new_empty(closure_idx);
        ctx.refresh_from_vecs(nursery, old, floats, jit_entries);
        let outcome = self.call_with_ctx(args, &mut ctx, host);
        ctx.sync_to_vecs(nursery, total_cons_allocated, floats);
        *mv_active = ctx.mv_active != 0;
        outcome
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
        // SAFETY: `Value` is `#[repr(transparent)]` around `u64`, `args_ptr` has `max_arity`
        // initialized elements (`UNBOUND` for omitted `&optional` parameters),
        // and `ctx` points to valid buffers matching `orig_len..cap`, `floats`, and `jit_entries`.
        let raw = unsafe { (self.entry)(args_ptr.cast::<u64>(), ctx) };
        let val = Value(raw);
        if val == Value::UNBOUND {
            None
        } else {
            Some(val)
        }
    }

    /// Direct internal entry address (`x28 = ctx` already live) for cross-chunk `BLR` calls.
    #[must_use]
    pub const fn internal_entry_addr(&self) -> usize {
        self.internal_entry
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
        #[cfg(target_arch = "x86_64")]
        // SAFETY: `self.ptr` and `self.len` come from `mmap` in `x86_64::compile_x86_64`.
        unsafe {
            crate::x86_64::munmap_jit(self.ptr, self.len);
        }
    }
}

/// Compile a verified `JitProgram` to native executable machine code on supported architectures.
#[must_use]
pub fn compile_jit(program: &JitProgram) -> Option<Arc<JitCode>> {
    compile_jit_with_min_arity(program, program.arity)
}

/// Compile a `JitProgram` supporting omitted `&optional` parameters (`min_arity..=program.arity`).
#[must_use]
pub fn compile_jit_with_min_arity(program: &JitProgram, min_arity: u16) -> Option<Arc<JitCode>> {
    compile_jit_with_opts(program, min_arity, false)
}

/// Well-known 1-argument and 2-argument `COMMON-LISP` builtin table indices for inline `CallIndirect` fast paths.
#[derive(Debug, Clone, Copy)]
pub struct FastBuiltinIds {
    pub evenp: u32,
    pub oddp: u32,
    pub plusp: u32,
    pub minusp: u32,
    pub zerop: u32,
    pub null_id: u32,
    pub not_id: u32,
    pub inc1: u32,
    pub dec1: u32,
    pub add_id: u32,
    pub sub_id: u32,
    pub mul_id: u32,
    pub identity_id: u32,
    pub consp_id: u32,
    pub atom_id: u32,
    pub listp_id: u32,
    pub symbolp_id: u32,
    pub abs_id: u32,
    pub car_id: u32,
    pub cdr_id: u32,
    pub eq_id: u32,
    pub eql_id: u32,
    pub subseq_id: u32,
    pub simple_string_p_id: u32,
    pub equalp_id: u32,
    pub parse_integer_id: u32,
    pub make_array_id: u32,
    pub kw_init_elem_id: u32,
    pub char_equal_id: u32,
    pub equal_id: u32,
    pub find_id: u32,
}

impl Default for FastBuiltinIds {
    fn default() -> Self {
        Self {
            evenp: u32::MAX,
            oddp: u32::MAX,
            plusp: u32::MAX,
            minusp: u32::MAX,
            zerop: u32::MAX,
            null_id: u32::MAX,
            not_id: u32::MAX,
            inc1: u32::MAX,
            dec1: u32::MAX,
            add_id: u32::MAX,
            sub_id: u32::MAX,
            mul_id: u32::MAX,
            identity_id: u32::MAX,
            consp_id: u32::MAX,
            atom_id: u32::MAX,
            listp_id: u32::MAX,
            symbolp_id: u32::MAX,
            abs_id: u32::MAX,
            car_id: u32::MAX,
            cdr_id: u32::MAX,
            eq_id: u32::MAX,
            eql_id: u32::MAX,
            subseq_id: u32::MAX,
            simple_string_p_id: u32::MAX,
            equalp_id: u32::MAX,
            parse_integer_id: u32::MAX,
            make_array_id: u32::MAX,
            kw_init_elem_id: u32::MAX,
            char_equal_id: u32::MAX,
            equal_id: u32::MAX,
            find_id: u32::MAX,
        }
    }
}

/// Compile a `JitProgram` with optional `(optimize (safety 0))` check elision.
#[must_use]
pub fn compile_jit_with_opts(
    program: &JitProgram,
    min_arity: u16,
    safety_zero: bool,
) -> Option<Arc<JitCode>> {
    compile_jit_with_opts_and_builtins(program, min_arity, safety_zero, &FastBuiltinIds::default())
}

/// Compile a `JitProgram` with `(optimize (safety 0))` elision and well-known builtin IDs.
#[must_use]
pub fn compile_jit_with_opts_and_builtins(
    program: &JitProgram,
    min_arity: u16,
    safety_zero: bool,
    builtins: &FastBuiltinIds,
) -> Option<Arc<JitCode>> {
    compile_jit_with_declared(program, min_arity, safety_zero, builtins, 0)
}

/// Compile a `JitProgram` with declared `FIXNUM` parameter bitmask seeded at entry.
#[must_use]
pub fn compile_jit_with_declared(
    program: &JitProgram,
    min_arity: u16,
    safety_zero: bool,
    builtins: &FastBuiltinIds,
    declared_fixnum_params: u64,
) -> Option<Arc<JitCode>> {
    compile_jit_with_declared_and_floats(
        program,
        min_arity,
        safety_zero,
        builtins,
        declared_fixnum_params,
        &[],
    )
}

/// Compile a `JitProgram` with declared `FIXNUM` parameters and read-only `f64` constant pool
/// so ARM64 codegen can emit 1-instruction `FMOV #imm8` / `FMOV Dd, XZR` / PC-relative `LDR`
/// literals instead of indirect `ctx.floats_ptr` loads.
#[must_use]
pub fn compile_jit_with_declared_and_floats(
    program: &JitProgram,
    min_arity: u16,
    safety_zero: bool,
    builtins: &FastBuiltinIds,
    declared_fixnum_params: u64,
    float_pool: &[f64],
) -> Option<Arc<JitCode>> {
    let layout = verify_layout_with_declared(program, min_arity, declared_fixnum_params)?;
    #[cfg(target_arch = "aarch64")]
    {
        crate::arm64::compile_arm64(
            program,
            &layout,
            min_arity,
            safety_zero,
            builtins,
            float_pool,
        )
    }
    #[cfg(target_arch = "x86_64")]
    {
        let _ = float_pool;
        crate::x86_64::compile_x86_64(program, &layout, min_arity, safety_zero, builtins)
    }
    #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
    {
        let _ = (layout, safety_zero, builtins, float_pool);
        None
    }
}

#[cfg(test)]
mod tests {
    use super::JitRuntimeCtx;

    #[test]
    fn jit_runtime_ctx_field_offsets_match_arm64_codegen() {
        assert_eq!(std::mem::offset_of!(JitRuntimeCtx, jit_entries_len), 28);
        assert_eq!(std::mem::offset_of!(JitRuntimeCtx, jit_entries_ptr), 32);
        assert_eq!(std::mem::offset_of!(JitRuntimeCtx, mv_active), 76);
        assert_eq!(std::mem::offset_of!(JitRuntimeCtx, cur_closure_idx), 80);
        assert_eq!(std::mem::offset_of!(JitRuntimeCtx, vec_fps_len), 108);
        assert_eq!(std::mem::offset_of!(JitRuntimeCtx, vec_fps_ptr), 112);
        assert_eq!(std::mem::offset_of!(JitRuntimeCtx, jit_arities_ptr), 120);
        assert_eq!(std::mem::offset_of!(JitRuntimeCtx, jit_arities_len), 128);
        assert_eq!(std::mem::offset_of!(JitRuntimeCtx, closure_bcs_len), 132);
        assert_eq!(std::mem::offset_of!(JitRuntimeCtx, closure_bcs_ptr), 136);
        assert_eq!(std::mem::offset_of!(JitRuntimeCtx, lexical_cells_ptr), 144);
        assert_eq!(std::mem::offset_of!(JitRuntimeCtx, lexical_cells_len), 152);
        assert_eq!(
            std::mem::offset_of!(JitRuntimeCtx, closure_upvals_meta_len),
            156
        );
        assert_eq!(
            std::mem::offset_of!(JitRuntimeCtx, closure_upvals_meta_ptr),
            160
        );
        assert_eq!(
            std::mem::offset_of!(JitRuntimeCtx, closure_upvals_data_ptr),
            168
        );
        assert_eq!(
            std::mem::offset_of!(JitRuntimeCtx, closure_upvals_data_len),
            176
        );
    }

    #[test]
    fn host_op_may_reallocate_jit_ctx_matches_classification() {
        use super::host_op;
        assert!(!host_op::may_reallocate_jit_ctx(host_op::GET_GLOBAL));
        assert!(!host_op::may_reallocate_jit_ctx(host_op::GET_GLOBAL_FN));
        assert!(!host_op::may_reallocate_jit_ctx(host_op::GETHASH));
        assert!(host_op::may_reallocate_jit_ctx(host_op::SET_GETHASH));
        assert!(!host_op::may_reallocate_jit_ctx(host_op::GET_CELL));
        assert!(!host_op::may_reallocate_jit_ctx(host_op::AREF));
        assert!(!host_op::may_reallocate_jit_ctx(host_op::CONCAT_STR));
        assert!(host_op::may_reallocate_jit_ctx(host_op::CALL_GLOBAL));
        assert!(host_op::may_reallocate_jit_ctx(host_op::CALL_INDIRECT));
        assert!(host_op::may_reallocate_jit_ctx(host_op::FALLBACK_CONS));
        assert!(host_op::may_reallocate_jit_ctx(host_op::VECTOR_PUSH_EXTEND));
    }
}
