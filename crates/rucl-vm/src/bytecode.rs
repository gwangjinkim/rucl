//! Tier-1 Bytecode Compiler & Fast Stack/Register VM (`crates/rucl-vm/src/bytecode.rs`).
//!
//! Compiles macro-expanded Common Lisp forms (`quote`, `if`, `progn`, `let`, `let*`,
//! `setq`, `tagbody`, `go`, `block`, `return-from`, `defun`, arithmetic, and function calls)
//! into a flat `Vec<Op>` instruction stream with constant pool & fast fixnum intrinsics.

use crate::debug_info::{DebugInfo, LocalVarDebug, SourceSpan};
use crate::{Closure, ControlSignal, LambdaList, LexicalEnv, ParamPattern, Vm};
use rucl_core::{BigInt, Heap, SymbolId, Tag, Value};
use rucl_jit::{
    JitCmp, JitCode, JitHost, JitHostCallResult, JitOp, JitProgram, JitRuntimeCtx,
    FastBuiltinIds, compile_jit_with_opts, host_op,
    sync_jit_inst_descs, sync_jit_vec_descs,
};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

/// Compact Bytecode Instruction Set for RUCL Tier-1 VM.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Op {
    /// Push constant `consts[idx]` onto the VM stack.
    Const(u32),
    /// Push `NIL` / `T`.
    Nil,
    True,
    /// Duplicate top of stack.
    Dup,
    /// Discard top of stack.
    Pop,
    /// Load local variable at `frame_base + slot`.
    GetLocal(u16),
    /// Store top of stack into `frame_base + slot` (keeps value on stack).
    SetLocal(u16),
    /// Box local slot `frame_base + slot` into `Vm::lexical_cells` and replace slot with fixnum cell index.
    BoxLocal(u16),
    /// Load value from boxed local cell at `frame_base + slot`.
    GetCellLocal(u16),
    /// Store top of stack into boxed local cell at `frame_base + slot` (keeps value on stack).
    SetCellLocal(u16),
    /// Load captured upvalue `upval_cells[up_idx]` from active closure.
    GetUpval(u16),
    /// Store top of stack into captured upvalue `upval_cells[up_idx]` (keeps value on stack).
    SetUpval(u16),
    /// Load dynamic/global variable `SymbolId`.
    GetGlobal(SymbolId),
    /// Store top of stack into dynamic/global variable `SymbolId` (keeps value on stack).
    SetGlobal(SymbolId),
    /// Load function cell of global `SymbolId` (`#'sym`).
    GetGlobalFn(SymbolId),
    /// Allocate a closure from `chunk.closure_protos[proto_idx]` capturing upvalues.
    MakeClosure(u32),
    /// Unconditional jump to instruction `target_pc`.
    Jump(u32),
    /// Pop top of stack; if `NIL`, jump to `target_pc`.
    JumpIfNil(u32),
    /// Pop top of stack; if non-`NIL`, jump to `target_pc`.
    JumpIfTruthy(u32),
    /// Jump to `target_pc` if `stack[frame_base + slot] != Value::UNBOUND`.
    JumpIfBound {
        slot: u16,
        target: u32,
    },
    /// Specialized intrinsics (execute without argument vector alloc!).
    Add2,
    Sub2,
    Mul2,
    Div2,
    NumEq2,
    Lt2,
    Gt2,
    Le2,
    Ge2,
    Eq2,
    Eql2,
    Not,
    Cons,
    Car,
    Cdr,
    Cadr,
    Caddr,
    Consp,
    Listp,
    Schar,
    CharCode,
    CodeChar,
    CharEq2,
    StrEq2,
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
    Integerp,
    Zerop,
    Minusp,
    Plusp,
    /// Clear stale `vm.multiple_values`.
    ClearMV,
    /// Pop primary return value and push `n_vars` bindings from `vm.multiple_values` onto stack.
    BindMultipleValues(u16),
    /// Call global function `SymbolId` with `argc` arguments on the stack.
    CallGlobal {
        sym: SymbolId,
        argc: u8,
    },
    /// Call function object pushed below `argc` arguments on the stack (`[fn, a0..a{n-1}]`).
    CallIndirect(u8),
    /// Call current bytecode chunk recursively (keeping current closure upvalues).
    CallSelf(u8),
    /// Signal `TYPE-ERROR` on popped unmatched `ECASE` value.
    RaiseTypeError,
    /// Return top of stack from current bytecode chunk.
    Return,
    /// Pop top of stack, truncate stack to `frame_base + keep_locals`, and push top value back.
    TrimLocals(u16),
    /// Truncate stack unconditionally to `frame_base + keep_locals` (for `go` jumps).
    Truncate(u16),
    /// Tail-recursive self-call: overwrite caller arguments `[0..argc)` and jump to `pc = 0`.
    TailCallSelf(u8),
    /// Fused `SetLocal(slot); Pop`.
    PopSetLocal(u16),
    /// Fused `GetLocal(lhs); GetLocal(rhs); Add2`.
    AddLocalLocal {
        lhs: u16,
        rhs: u16,
    },
    /// Fused `GetLocal(lhs); GetLocal(rhs); Sub2`.
    SubLocalLocal {
        lhs: u16,
        rhs: u16,
    },
    /// Fused `GetLocal(slot); Const(const_idx); Add2`.
    AddLocalConst {
        slot: u16,
        const_idx: u32,
    },
    /// Fused `GetLocal(slot); Const(const_idx); Sub2`.
    SubLocalConst {
        slot: u16,
        const_idx: u32,
    },
    /// Fused `GetLocal(dst); GetLocal(rhs); Add2; SetLocal(dst); Pop`.
    AddAssignLocal {
        dst: u16,
        rhs: u16,
    },
    /// Fused `GetLocal(dst); Const(const_idx); Add2; SetLocal(dst); Pop`.
    AddConstAssignLocal {
        dst: u16,
        const_idx: u32,
    },
    /// Fused `GetLocal(dst); Const(const_idx); Sub2; SetLocal(dst); Pop`.
    SubConstAssignLocal {
        dst: u16,
        const_idx: u32,
    },
    /// Fused `GetLocal(lhs); GetLocal(rhs); Le2; JumpIfNil(target)`.
    JumpIfNotLeLocal {
        lhs: u16,
        rhs: u16,
        target: u32,
    },
    /// Fused `GetLocal(lhs); GetLocal(rhs); Lt2; JumpIfNil(target)`.
    JumpIfNotLtLocal {
        lhs: u16,
        rhs: u16,
        target: u32,
    },
    /// Fused `GetLocal(lhs); GetLocal(rhs); Ge2; JumpIfNil(target)`.
    JumpIfNotGeLocal {
        lhs: u16,
        rhs: u16,
        target: u32,
    },
    /// Fused `GetLocal(lhs); GetLocal(rhs); Gt2; JumpIfNil(target)`.
    JumpIfNotGtLocal {
        lhs: u16,
        rhs: u16,
        target: u32,
    },
    /// Fused `GetLocal(lhs); Const(const_idx); Le2; JumpIfNil(target)`.
    JumpIfNotLeLocalConst {
        lhs: u16,
        const_idx: u32,
        target: u32,
    },
    /// Fused `GetLocal(lhs); Const(const_idx); Lt2; JumpIfNil(target)`.
    JumpIfNotLtLocalConst {
        lhs: u16,
        const_idx: u32,
        target: u32,
    },
    /// Fused `GetLocal(lhs); Const(const_idx); Ge2; JumpIfNil(target)`.
    JumpIfNotGeLocalConst {
        lhs: u16,
        const_idx: u32,
        target: u32,
    },
    /// Fused `GetLocal(lhs); Const(const_idx); Gt2; JumpIfNil(target)`.
    JumpIfNotGtLocalConst {
        lhs: u16,
        const_idx: u32,
        target: u32,
    },
    /// Fast 1D array/vector/string element read: pops `[arr, idx]`, pushes element.
    Aref,
    /// Fast list NTH: pops `[n, list]`, pushes element.
    Nth,
    /// Fast 2-arg ASSOC: pops `[key, alist]`, pushes matching cons pair or NIL.
    Assoc,
    /// Fast 2-arg RASSOC-EQ predicate: pops `[key, alist]`, pushes `T` if any pair has `(eq (cdr pair) key)`, else `NIL`.
    RassocEqP,
    /// Fast 2-arg MEMBER: pops `[item, list]`, pushes matching cons tail or NIL.
    Member2,
    /// Fast 2-arg MAX: pops `[a, b]`, pushes max(a, b).
    Max2,
    /// Fast 2-arg MIN: pops `[a, b]`, pushes min(a, b).
    Min2,
    /// Fast 1-arg LAST: pops `[list]`, pushes last cons cell or atom.
    Last1,
    /// Fast sequence length: pops `[seq]`, pushes fixnum length.
    Length,
    /// Mutate `CAR` of cons: pops `[cons, val]`, pushes `val`.
    SetCar,
    /// Mutate `CDR` of cons: pops `[cons, val]`, pushes `val`.
    SetCdr,
    /// Mutate indexed sequence/array element (`0`=array/bit, `1`=char/schar, `2`=elt): pops `[seq, idx, val]`, pushes `val`.
    SetElem(u8),
    /// Mutate hash table entry: pops `[key, ht, val]`, pushes `val`.
    SetGethash,
    /// Mutate CLOS/struct slot by name: pops `[inst, val]`, pushes `val`.
    SlotSet(SymbolId),
    /// Direct struct slot read (`RUCL-SLOT-REF obj const_idx`): pops `inst`, pushes slot or `NIL`.
    InstanceSlotGet(u16),
    /// Monomorphic struct slot write: pops `[inst, val]`, pushes `val`, falling back on subclass/mismatch.
    InstanceSlotSet {
        cid: u32,
        slot_idx: u16,
        slot_sym: SymbolId,
    },
    /// Struct/CLOS instance predicate (`RUCL-INSTANCE-OF-P obj const_cid`): pops `val`, pushes `T`/`NIL`.
    InstanceOfP(u32),
    /// Call `(setf sym)` writer function on `[new_val, arg0..arg{argc-1}]` (`argc` excludes `new_val`).
    CallSetfFn {
        sym: SymbolId,
        argc: u8,
    },
    /// Collect primary value + `multiple_values` into a list: pops `primary`, pushes list.
    CollectMV,
    /// Extract `idx`-th value from `(primary, multiple_values...)` without consing, clearing `multiple_values`: pops `primary`, pushes value.
    NthValueConst(u16),
    /// Check `(typep val consts[type_const])`: pops `val`, pushes `T`/`NIL`.
    TypepConst(u32),
    /// Raise assertion failure `"The assertion <form> failed."` for `consts[form_const]`.
    AssertFail(u32),
    /// Signal condition datum from `[datum, args...]` (`argc` items popped from stack).
    SignalCondition(u8),
    /// Dynamically bind special symbol `sym`: pops `val`, saves `(sym, old_val, frame_depth)`.
    BindDynamic(SymbolId),
    /// Restore the top `n` dynamic special bindings saved in the current VM execution.
    UnbindDynamic(u16),
    /// Non-local `RETURN-FROM`: pops return value and raises `ControlSignal::ReturnFrom`.
    ReturnFromNonLocal(SymbolId),
    /// Load `(setf sym)` writer closure (`#'(setf sym)`).
    GetSetfFn(SymbolId),
    /// Save primary value + `multiple_values` list onto operand stack (`+1` net stack item).
    PushMV,
    /// Restore `multiple_values` list + primary value saved by `PushMV` (`-1` net stack item).
    PopMV,
    /// Call function pushed below `n` collected-MV list slots (`[fn, mvlist0..mvlist{n-1}]`).
    ApplyCollectedMV(u8),
    /// Mutate instance slot dynamically: pops `[inst, slot_sym, new_val]`, pushes `new_val`.
    SetSlotDynamic,
    /// Mutate `(subseq seq start [end])`: pops `[seq, start, (end), new_val]`, pushes `[updated_short_str_or_nil, new_val]`.
    SetSubseq(bool),
    /// Mutate `(fill-pointer arr)`: pops `[arr, fp]`, pushes `fp`.
    SetFillPointer,
    /// Fast `(fill-pointer arr)`: pops `arr`, pushes fill-pointer fixnum.
    FillPointer,
    /// Fast `(vector-push elt arr)`: pops `[elt, arr]`, pushes index or `NIL`.
    VectorPush2,
    /// Fast `(vector-push-extend elt arr [ext])`: pops `[elt, arr, (ext)]`, pushes index or `NIL`.
    VectorPushExtend(bool),
    /// Fast `(gethash key ht [default])`: pops `[key, ht, (default)]`, populates MV and pushes value.
    Gethash(bool),
    /// Fast `(values v0 .. v{n-1})`: pops `n` values, populates MV and pushes `v0`.
    Values(u8),
    /// Fast `(concatenate 'string s0 .. s{n-1})`: pops `n` sequence args, pushes concatenated string.
    ConcatStr(u8),
    /// Fast `(subseq seq start [end])`: pops `[seq, start, (end)]`, pushes subsequence.
    Subseq(bool),
    /// Fast `(nreverse seq)`: pops `seq`, reverses in place, pushes result.
    Nreverse,
    /// Fast `(reverse seq)`: pops `seq`, pushes reversed copy.
    Reverse,
    /// Fast `(copy-list list)`: pops `list`, pushes shallow copy.
    CopyList,
    /// Fast `(char-downcase/char-upcase c)`: pops `c`, pushes cased character.
    CharCase {
        up: bool,
    },
    CharPred(rucl_jit::CharPredKind),
    /// Fast `(position item seq)`: pops `[item, seq]`, pushes index or `NIL`.
    Position2,
    /// Mutate `(symbol-value sym)`: pops `[sym, val]`, pushes `val`.
    SetSymbolValue,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct BlockExit {
    pub sym: SymbolId,
    pub start_pc: u32,
    pub end_pc: u32,
    pub exit_pc: u32,
    pub stack_depth: u16,
    pub dyn_depth: u16,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum CmpKind {
    Le,
    Lt,
    Ge,
    Gt,
}

impl Op {
    /// Return the branch target PC if this instruction jumps.
    #[must_use]
    pub const fn branch_target(&self) -> Option<u32> {
        match *self {
            Self::Jump(t)
            | Self::JumpIfNil(t)
            | Self::JumpIfTruthy(t)
            | Self::JumpIfBound { target: t, .. }
            | Self::JumpIfNotLeLocal { target: t, .. }
            | Self::JumpIfNotLtLocal { target: t, .. }
            | Self::JumpIfNotGeLocal { target: t, .. }
            | Self::JumpIfNotGtLocal { target: t, .. }
            | Self::JumpIfNotLeLocalConst { target: t, .. }
            | Self::JumpIfNotLtLocalConst { target: t, .. }
            | Self::JumpIfNotGeLocalConst { target: t, .. }
            | Self::JumpIfNotGtLocalConst { target: t, .. } => Some(t),
            _ => None,
        }
    }

    fn remap_target(&mut self, map: &[u32]) {
        let (Self::Jump(slot)
        | Self::JumpIfNil(slot)
        | Self::JumpIfTruthy(slot)
        | Self::JumpIfBound { target: slot, .. }
        | Self::JumpIfNotLeLocal { target: slot, .. }
        | Self::JumpIfNotLtLocal { target: slot, .. }
        | Self::JumpIfNotGeLocal { target: slot, .. }
        | Self::JumpIfNotGtLocal { target: slot, .. }
        | Self::JumpIfNotLeLocalConst { target: slot, .. }
        | Self::JumpIfNotLtLocalConst { target: slot, .. }
        | Self::JumpIfNotGeLocalConst { target: slot, .. }
        | Self::JumpIfNotGtLocalConst { target: slot, .. }) = self
        else {
            return;
        };
        *slot = map[*slot as usize];
    }

    fn set_branch_target(&mut self, new_target: u32) {
        let (Self::Jump(slot)
        | Self::JumpIfNil(slot)
        | Self::JumpIfTruthy(slot)
        | Self::JumpIfBound { target: slot, .. }
        | Self::JumpIfNotLeLocal { target: slot, .. }
        | Self::JumpIfNotLtLocal { target: slot, .. }
        | Self::JumpIfNotGeLocal { target: slot, .. }
        | Self::JumpIfNotGtLocal { target: slot, .. }
        | Self::JumpIfNotLeLocalConst { target: slot, .. }
        | Self::JumpIfNotLtLocalConst { target: slot, .. }
        | Self::JumpIfNotGeLocalConst { target: slot, .. }
        | Self::JumpIfNotGtLocalConst { target: slot, .. }) = self
        else {
            return;
        };
        *slot = new_target;
    }
}

/// Recipe for capturing an outer lexical cell into a closure's `upval_cells`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum CaptureSrc {
    LocalCell(u16),
    OuterUpval(u16),
}

/// Prototype stored in a `BytecodeChunk` for runtime `Op::MakeClosure`.
#[derive(Clone, Debug)]
pub struct ClosureProto {
    pub name: Option<SymbolId>,
    pub params: Rc<LambdaList>,
    pub bc_idx: u32,
    pub captures: Vec<CaptureSrc>,
}

/// Optional entry binding descriptor when a `BytecodeChunk` accepts `&optional`/`&rest`/`&key`.
#[derive(Clone, Debug)]
pub struct BytecodeParamSpec {
    pub min_arity: u16,
    pub max_arity: Option<u16>,
    pub opt_supplied_p: Vec<bool>,
    pub has_rest: bool,
    pub has_keys: bool,
    pub allow_other_keys: bool,
    pub keys: Vec<SymbolId>,
    pub key_supplied_p: Vec<bool>,
    pub total_param_slots: u16,
}

/// A compiled bytecode chunk (either top-level script or a compiled `defun` function).
#[derive(Clone, Debug, Default)]
#[allow(clippy::struct_excessive_bools)]
pub struct BytecodeChunk {
    pub name: Option<SymbolId>,
    pub arity: u16,
    /// True if direct self-recursion via symbol name is permitted (`false` for closures/CLOS methods).
    pub allow_self_call: bool,
    /// Optional lambda-list entry specification (`None` for fast fixed-arity functions).
    pub param_spec: Option<Box<BytecodeParamSpec>>,
    /// True if prologue emits `Op::BoxLocal` (cannot use raw stack overwrite `TailCallSelf`).
    pub has_prologue_box: bool,
    /// True if prologue dynamically binds special parameters via `Op::BindDynamic`.
    pub has_dyn_prologue: bool,
    /// True if function declared `(optimize ... (safety 0) ...)`, enabling JIT tag-check elision.
    pub safety_zero: bool,
    /// Bitmask of parameter slots declared `(declare (type fixnum ...))` for JIT unboxed seeding.
    pub declared_fixnum_params: u64,
    /// Nested closure prototypes referenced by `Op::MakeClosure`.
    pub closure_protos: Vec<ClosureProto>,
    /// Lexically catchable `(block sym ...)` PC ranges for non-local `RETURN-FROM`.
    pub block_exits: Vec<BlockExit>,
    pub code: Vec<Op>,
    pub consts: Vec<Value>,
    /// Execution count used for `:auto` and `:compile` Tier-2 native promotion.
    pub exec_count: u64,
    /// Cached flag indicating backward jumps or self-tail loops for hot promotion.
    pub has_loop: bool,
    /// Set once Tier-2 JIT compilation has been attempted (success or fallback).
    pub jit_attempted: bool,
    /// Number of runtime JIT deopts observed for this chunk.
    pub jit_deopt_count: u8,
    /// Set after repeated deopts to recompile with `declared_fixnum_params = 0`.
    pub jit_conservative: bool,
    /// Optional native ARM64 JIT machine code compiled from this chunk.
    pub jit_code: Option<Arc<JitCode>>,
    /// Global callees `(sym, expected_fn_val)` depended on by `jit_code` (inlined or `CallExtern`).
    pub jit_callees: Vec<(SymbolId, Value)>,
    /// Generic function epochs `(gf_idx, gf_epoch)` depended on by `jit_code` (`CallGeneric1`).
    pub jit_gfs: Vec<(u32, u64)>,
    /// True if `jit_code` (or an inlined/external callee) may allocate `Cons` cells in nursery.
    pub jit_uses_cons: bool,
    /// True if `jit_code` (or a callee) may allocate `DoubleFloat` values in `heap.floats`.
    pub jit_uses_floats: bool,
    /// True if chunk or any child closure directly references `CALL-NEXT-METHOD` / `NEXT-METHOD-P`.
    pub uses_cnm: bool,
    /// True if every upvalue read in this chunk is provably immutable (Step A1 flat inline captures).
    pub flat_upvals: bool,
    /// Compile-time static type errors detected in `(the ...)` or `(declare (type ...))`.
    #[allow(clippy::box_collection)]
    pub static_type_errors: Option<Box<Vec<String>>>,
    /// Inferred return type string populated by flow-sensitive analysis.
    pub inferred_return_type: Option<String>,
    /// Optimization notes (`GENERIC-ARITH`, `INLINED-CALL`, `DYNAMIC-CALL`, etc.).
    pub opt_notes: Vec<crate::compiler_opt::OptimizationNote>,
    /// Source-span map, local-variable debug metadata, full arglist, and xref info.
    pub debug_info: Option<Box<DebugInfo>>,
}

impl BytecodeChunk {
    fn add_const(&mut self, val: Value) -> u32 {
        if let Some(pos) = self.consts.iter().position(|&v| v == val) {
            return pos as u32;
        }
        let idx = self.consts.len() as u32;
        self.consts.push(val);
        idx
    }

    fn emit(&mut self, op: Op) -> usize {
        let pc = self.code.len();
        self.code.push(op);
        pc
    }
}

type TagbodyTagEntry = (Value, Option<u32>, Vec<usize>, u16, u16);

#[derive(Clone)]
struct LocalInlineFn {
    sym: SymbolId,
    params: LambdaList,
    body: Vec<Value>,
    env_locals: Vec<(SymbolId, u16, bool)>,
    env_var_shadows: Vec<(SymbolId, bool)>,
    env_local_fns: Vec<(SymbolId, LocalFnBinding)>,
    def_blocks_len: usize,
    def_tags_len: usize,
    self_contained: bool,
}

#[derive(Clone)]
enum LocalFnBinding {
    Closure { slot: u16, boxed: bool },
    Inline(Box<LocalInlineFn>),
}

struct CompilerScope {
    /// Active lexical variables mapped to `(sym, frame_base_slot, is_boxed_cell)`.
    locals: Vec<(SymbolId, u16, bool)>,
    /// Active local `FLET`/`LABELS` functions (either closure slot or inline body).
    local_fns: Vec<(SymbolId, LocalFnBinding)>,
    /// Captured upvalues from enclosing bytecode scopes: `(sym, is_fn, upval_idx)`.
    upvalues: Vec<(SymbolId, bool, u16)>,
    /// Capture recipes aligned by `upval_idx` (`MakeClosure` populates `upval_cells` in order).
    capture_sources: Vec<CaptureSrc>,
    /// Enclosing compiler scope while compiling nested `LAMBDA`/`FLET`/`LABELS`.
    parent: Option<Box<CompilerScope>>,
    /// Outer lexical variables present in a closure's captured `LexicalEnv` (`!env.vars.is_empty()`).
    captured_env_vars: Vec<SymbolId>,
    /// Self name when inside a `LABELS` definition (`Op::CallSelf`).
    self_fn_sym: Option<SymbolId>,
    /// True if fixed-arity (`TailCallSelf` eligible).
    is_fixed_arity: bool,
    /// Current operand + local stack depth relative to `frame_base`.
    stack_depth: u16,
    /// Current dynamic special binding nesting depth in this function.
    dyn_depth: u16,
    /// Nesting depth of inlined local `FLET`/`LABELS` call expansions.
    inline_call_depth: u8,
    /// Active `(tagbody ...)` labels -> `(label_val, target_pc_opt, pending_jumps, stack_depth, dyn_depth)`
    tagbody_tags: Vec<TagbodyTagEntry>,
    /// Active `(block name ...)` -> `(block_sym, pending_exit_jumps, stack_depth, dyn_depth)`
    blocks: Vec<(SymbolId, Vec<usize>, u16, u16)>,
    /// Variable declaration/binding stack: `(sym, is_special)` in innermost-last order so
    /// inner lexical bindings shadow outer free `(declare (special ...))` and vice versa.
    var_shadows: Vec<(SymbolId, bool)>,
    /// Declared variable types from `(declare (type ...))` in innermost-last order.
    #[allow(clippy::box_collection)]
    var_types: Option<Box<Vec<(SymbolId, StaticType)>>>,
    /// Declared `(inline ...)` / `(notinline ...)` in innermost-last order.
    #[allow(clippy::box_collection)]
    inline_decls: Option<Box<Vec<(SymbolId, bool)>>>,
    /// When `false` (top-level expression thunk compilation), `DEFUN` bails out cleanly to Tier-0.
    allow_defun: bool,
    /// Collected RLE `(pc, SourceSpan)` entries for `DebugInfo`.
    debug_pc_spans: Vec<(u32, SourceSpan)>,
    /// Collected lexical local variable lifetimes for `DebugInfo`.
    debug_locals: Vec<LocalVarDebug>,
    /// Indices into `debug_locals` aligned with active `locals`.
    active_debug_locals: Vec<usize>,
    /// Macros expanded while compiling this scope.
    debug_macros: Vec<SymbolId>,
    /// Active source span stack during `compile_expr`.
    span_stack: Vec<SourceSpan>,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum StaticType {
    Fixnum,
    Integer,
    Float,
    Number,
    String,
    Character,
    Symbol,
    Boolean,
    Cons,
    List,
    Null,
}

impl StaticType {
    fn from_name(name: &str) -> Option<Self> {
        match name {
            "FIXNUM" => Some(Self::Fixnum),
            "INTEGER" => Some(Self::Integer),
            "FLOAT" | "SINGLE-FLOAT" | "DOUBLE-FLOAT" | "SHORT-FLOAT" | "LONG-FLOAT" => {
                Some(Self::Float)
            }
            "NUMBER" | "REAL" | "RATIONAL" => Some(Self::Number),
            "STRING" | "SIMPLE-STRING" | "BASE-STRING" => Some(Self::String),
            "CHARACTER" | "BASE-CHAR" | "STANDARD-CHAR" => Some(Self::Character),
            "SYMBOL" | "KEYWORD" => Some(Self::Symbol),
            "BOOLEAN" => Some(Self::Boolean),
            "CONS" => Some(Self::Cons),
            "LIST" => Some(Self::List),
            "NULL" => Some(Self::Null),
            _ => None,
        }
    }

    const fn name(self) -> &'static str {
        match self {
            Self::Fixnum => "FIXNUM",
            Self::Integer => "INTEGER",
            Self::Float => "FLOAT",
            Self::Number => "NUMBER",
            Self::String => "STRING",
            Self::Character => "CHARACTER",
            Self::Symbol => "SYMBOL",
            Self::Boolean => "BOOLEAN",
            Self::Cons => "CONS",
            Self::List => "LIST",
            Self::Null => "NULL",
        }
    }

    fn is_compatible_with(self, expected: Self) -> bool {
        if self == expected {
            return true;
        }
        matches!(
            (self, expected),
            (Self::Fixnum, Self::Integer | Self::Number)
                | (Self::Integer | Self::Float, Self::Number)
                | (Self::Null, Self::Symbol | Self::Boolean | Self::List)
                | (Self::Boolean, Self::Symbol)
                | (Self::Cons, Self::List)
        )
    }
}

#[derive(Copy, Clone, Debug)]
enum VarLoc {
    Local { slot: u16, boxed: bool },
    Upval(u16),
}

impl CompilerScope {
    fn new() -> Self {
        Self {
            locals: Vec::new(),
            local_fns: Vec::new(),
            upvalues: Vec::new(),
            capture_sources: Vec::new(),
            parent: None,
            captured_env_vars: Vec::new(),
            self_fn_sym: None,
            is_fixed_arity: true,
            stack_depth: 0,
            dyn_depth: 0,
            inline_call_depth: 0,
            tagbody_tags: Vec::new(),
            blocks: Vec::new(),
            var_shadows: Vec::new(),
            var_types: None,
            inline_decls: None,
            allow_defun: true,
            debug_pc_spans: Vec::new(),
            debug_locals: Vec::new(),
            active_debug_locals: Vec::new(),
            debug_macros: Vec::new(),
            span_stack: Vec::new(),
        }
    }

    fn lookup_var_type(&self, sym: SymbolId) -> Option<StaticType> {
        if let Some(vt) = self.var_types.as_ref()
            && let Some(&(_, ty)) = vt.iter().rev().find(|&&(s, _)| s == sym)
        {
            return Some(ty);
        }
        self.parent
            .as_ref()
            .and_then(|parent| parent.lookup_var_type(sym))
    }

    fn is_notinline(&self, sym: SymbolId) -> bool {
        let mut cur = Some(self);
        while let Some(s) = cur {
            if let Some(decls) = s.inline_decls.as_ref()
                && let Some(&(_, is_inline)) =
                    decls.iter().rev().find(|&&(fn_sym, _)| fn_sym == sym)
            {
                return !is_inline;
            }
            cur = s.parent.as_deref();
        }
        false
    }

    fn bind_local_at(&mut self, sym: SymbolId, slot: u16, boxed: bool, start_pc: u32) {
        self.locals.push((sym, slot, boxed));
        self.var_shadows.push((sym, false));
        let dbg_idx = self.debug_locals.len();
        self.debug_locals.push(LocalVarDebug {
            slot,
            name: sym,
            is_boxed: boxed,
            start_pc,
            end_pc: u32::MAX,
        });
        self.active_debug_locals.push(dbg_idx);
    }

    fn truncate_locals(&mut self, saved_locals_len: usize, end_pc: u32) {
        self.locals.truncate(saved_locals_len);
        while self.active_debug_locals.len() > saved_locals_len {
            if let Some(idx) = self.active_debug_locals.pop()
                && let Some(entry) = self.debug_locals.get_mut(idx)
                && entry.end_pc == u32::MAX
            {
                entry.end_pc = end_pc;
            }
        }
    }

    fn mark_special(&mut self, sym: SymbolId) {
        self.var_shadows.push((sym, true));
    }

    fn is_special(&self, vm: &Vm, sym: SymbolId) -> bool {
        if vm.heap.symbols.get(sym).is_special {
            return true;
        }
        if let Some(&(_, sp)) = self.var_shadows.iter().rev().find(|&&(s, _)| s == sym) {
            return sp;
        }
        self.parent
            .as_ref()
            .is_some_and(|parent| parent.is_special(vm, sym))
    }

    fn resolve_local(&self, sym: SymbolId) -> Option<(u16, bool)> {
        self.locals
            .iter()
            .rev()
            .find(|&&(s, _, _)| s == sym)
            .map(|&(_, slot, boxed)| (slot, boxed))
    }

    fn resolve_local_fn(&self, sym: SymbolId) -> Option<&LocalFnBinding> {
        self.local_fns
            .iter()
            .rev()
            .find(|(s, _)| *s == sym)
            .map(|(_, b)| b)
    }

    fn resolve_parent_inline_fn(&self, sym: SymbolId) -> Option<Box<LocalInlineFn>> {
        let mut cur = self.parent.as_deref();
        while let Some(p) = cur {
            if let Some(binding) = p.resolve_local_fn(sym) {
                return match binding {
                    LocalFnBinding::Inline(f) if f.self_contained => Some(f.clone()),
                    _ => None,
                };
            }
            if p.self_fn_sym == Some(sym) {
                return None;
            }
            cur = p.parent.as_deref();
        }
        None
    }

    fn has_any_lexical_var(&self, sym: SymbolId) -> bool {
        if self.resolve_local(sym).is_some()
            || self.var_shadows.iter().any(|&(s, _)| s == sym)
            || self.captured_env_vars.contains(&sym)
        {
            return true;
        }
        self.parent
            .as_deref()
            .is_some_and(|p| p.has_any_lexical_var(sym))
    }

    fn has_any_lexical_fn(&self, sym: SymbolId) -> bool {
        self.resolve_local_fn(sym).is_some()
            || self.self_fn_sym == Some(sym)
            || self.has_outer_local_fn(sym)
    }

    fn has_outer_local_fn(&self, sym: SymbolId) -> bool {
        let mut cur = self.parent.as_deref();
        while let Some(p) = cur {
            if p.resolve_local_fn(sym).is_some() || p.self_fn_sym == Some(sym) {
                return true;
            }
            cur = p.parent.as_deref();
        }
        false
    }

    fn has_outer_block(&self, sym: SymbolId) -> bool {
        let mut p = self.parent.as_deref();
        while let Some(parent) = p {
            if parent.blocks.iter().any(|b| b.0 == sym) {
                return true;
            }
            p = parent.parent.as_deref();
        }
        false
    }

    fn has_outer_tag(&self, tag: Value) -> bool {
        let mut p = self.parent.as_deref();
        while let Some(parent) = p {
            if parent.tagbody_tags.iter().any(|t| t.0 == tag) {
                return true;
            }
            p = parent.parent.as_deref();
        }
        false
    }

    fn resolve_upvalue(&self, sym: SymbolId, is_fn: bool) -> Option<u16> {
        self.upvalues
            .iter()
            .rev()
            .find(|&&(s, f, _)| s == sym && f == is_fn)
            .map(|&(_, _, idx)| idx)
    }

    /// Resolve `sym` (`is_fn` = false for variable, true for local function) in `self`
    /// or recursively capture it from `parent` scopes. Returns `Err(())` if an enclosing
    /// scope holds `sym` unboxed (so caller cleanly bails out to Tier-0).
    fn resolve_or_capture(&mut self, sym: SymbolId, is_fn: bool) -> Result<Option<VarLoc>, ()> {
        let local_opt = if is_fn {
            match self.resolve_local_fn(sym) {
                Some(LocalFnBinding::Closure { slot, boxed }) => Some((*slot, *boxed)),
                Some(LocalFnBinding::Inline(_)) => return Err(()),
                None => None,
            }
        } else {
            self.resolve_local(sym)
        };
        if let Some((slot, boxed)) = local_opt {
            return Ok(Some(VarLoc::Local { slot, boxed }));
        }
        if let Some(up_idx) = self.resolve_upvalue(sym, is_fn) {
            return Ok(Some(VarLoc::Upval(up_idx)));
        }
        let Some(ref mut parent) = self.parent else {
            return Ok(None);
        };
        let Some(parent_loc) = parent.resolve_or_capture(sym, is_fn)? else {
            return Ok(None);
        };
        let cap_src = match parent_loc {
            VarLoc::Local { slot, boxed: true } => CaptureSrc::LocalCell(slot),
            VarLoc::Local { boxed: false, .. } => return Err(()),
            VarLoc::Upval(up_idx) => CaptureSrc::OuterUpval(up_idx),
        };
        let new_idx = self.upvalues.len() as u16;
        self.upvalues.push((sym, is_fn, new_idx));
        self.capture_sources.push(cap_src);
        Ok(Some(VarLoc::Upval(new_idx)))
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum CompileOp {
    Quote,
    Progn,
    Declare,
    The,
    If,
    When,
    Unless,
    Cond,
    Case { exhaustive: bool },
    And,
    Or,
    Prog1,
    Prog2,
    Setq,
    Setf,
    Psetq,
    Incf,
    Decf,
    Push,
    Pop,
    Let,
    LetStar,
    Do { is_star: bool },
    Loop,
    Typecase { exhaustive: bool },
    Assert,
    MultipleValueBind,
    MultipleValueList,
    MultipleValueSetq,
    MultipleValueCall,
    MultipleValueProg1,
    DestructuringBind,
    Dolist,
    Dotimes,
    EvalWhen,
    LoadTimeValue,
    Psetf,
    Rotatef,
    Shiftf,
    SymbolMacrolet,
    Macrolet,
    WithSlots,
    WithOutputToString,
    WithInputFromString,
    Block,
    Return,
    ReturnFrom,
    Tagbody,
    Go,
    Flet { is_labels: bool },
    Defun,
    Function,
    Lambda,
    Funcall,
    Add,
    Sub,
    Mul,
    Div,
    Inc1,
    Dec1,
    NumEq,
    NumNe,
    Lt,
    Gt,
    Le,
    Ge,
    Eq,
    Eql,
    Member,
    Max,
    Min,
    Typep,
    Not,
    Cons,
    Rplaca,
    Rplacd,
    List,
    Car,
    Cdr,
    Cxr(&'static [bool]),
    Consp,
    Listp,
    Aref,
    Nth,
    Last,
    Assoc,
    Length,
    Schar,
    CharCode,
    CodeChar,
    CharEq,
    CharNe,
    CharCmp(CmpKind),
    StrEq,
    CharCase { up: bool },
    CharPred(rucl_jit::CharPredKind),
    Position,
    FillPointer,
    VectorPush,
    VectorPushExtend,
    Gethash,
    Values,
    ConcatStr,
    Subseq,
    Nreverse,
    Reverse,
    CopyList,
    Ash,
    Logand,
    Logior,
    Logxor,
    Logbitp,
    Mod,
    Rem,
    Truncate,
    Floor,
    Abs,
    Lognot,
    Atom,
    Symbolp,
    Integerp,
    Zerop,
    Minusp,
    Plusp,
    Evenp,
    Oddp,
    Reduce,
    ListHof(ListHofKind),
    Bailout,
    Call,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum ListHofKind {
    Mapcar,
    RemoveIf { keep: bool },
    Every,
    Some,
    FindIf { invert: bool },
    CountIf { invert: bool },
    Mapcan,
}

enum ListHofFn {
    InlineLambda { param_val: Value, body: Vec<Value> },
    ClDirectSym(SymbolId),
    Dynamic,
}

#[inline]
fn classify_compile_op(name: &str) -> CompileOp {
    match name {
        "QUOTE" => CompileOp::Quote,
        "PROGN" | "LOCALLY" => CompileOp::Progn,
        "DECLARE" | "DECLAIM" => CompileOp::Declare,
        "THE" => CompileOp::The,
        "IF" => CompileOp::If,
        "WHEN" => CompileOp::When,
        "UNLESS" => CompileOp::Unless,
        "COND" => CompileOp::Cond,
        "CASE" => CompileOp::Case { exhaustive: false },
        "ECASE" => CompileOp::Case { exhaustive: true },
        "TYPECASE" => CompileOp::Typecase { exhaustive: false },
        "ETYPECASE" => CompileOp::Typecase { exhaustive: true },
        "AND" => CompileOp::And,
        "OR" => CompileOp::Or,
        "PROG1" => CompileOp::Prog1,
        "PROG2" => CompileOp::Prog2,
        "SETQ" => CompileOp::Setq,
        "SETF" => CompileOp::Setf,
        "PSETQ" => CompileOp::Psetq,
        "INCF" => CompileOp::Incf,
        "DECF" => CompileOp::Decf,
        "PUSH" => CompileOp::Push,
        "POP" => CompileOp::Pop,
        "LET" => CompileOp::Let,
        "LET*" => CompileOp::LetStar,
        "DO" => CompileOp::Do { is_star: false },
        "DO*" => CompileOp::Do { is_star: true },
        "LOOP" => CompileOp::Loop,
        "ASSERT" => CompileOp::Assert,
        "MULTIPLE-VALUE-BIND" => CompileOp::MultipleValueBind,
        "MULTIPLE-VALUE-LIST" => CompileOp::MultipleValueList,
        "BLOCK" => CompileOp::Block,
        "RETURN-FROM" => CompileOp::ReturnFrom,
        "TAGBODY" => CompileOp::Tagbody,
        "GO" => CompileOp::Go,
        "FLET" => CompileOp::Flet { is_labels: false },
        "LABELS" => CompileOp::Flet { is_labels: true },
        "DEFUN" => CompileOp::Defun,
        "FUNCTION" => CompileOp::Function,
        "LAMBDA" => CompileOp::Lambda,
        "FUNCALL" => CompileOp::Funcall,
        "+" => CompileOp::Add,
        "-" => CompileOp::Sub,
        "*" => CompileOp::Mul,
        "/" => CompileOp::Div,
        "1+" => CompileOp::Inc1,
        "1-" => CompileOp::Dec1,
        "=" => CompileOp::NumEq,
        "/=" => CompileOp::NumNe,
        "<" => CompileOp::Lt,
        ">" => CompileOp::Gt,
        "<=" => CompileOp::Le,
        ">=" => CompileOp::Ge,
        "EQ" => CompileOp::Eq,
        "EQL" => CompileOp::Eql,
        "MEMBER" => CompileOp::Member,
        "MAX" => CompileOp::Max,
        "MIN" => CompileOp::Min,
        "TYPEP" => CompileOp::Typep,
        "NOT" | "NULL" => CompileOp::Not,
        "CONS" => CompileOp::Cons,
        "RPLACA" => CompileOp::Rplaca,
        "RPLACD" => CompileOp::Rplacd,
        "LIST" => CompileOp::List,
        "CAR" | "FIRST" => CompileOp::Car,
        "CDR" | "REST" => CompileOp::Cdr,
        "CAAR" => CompileOp::Cxr(&[true, true]),
        "CADR" | "SECOND" => CompileOp::Cxr(&[false, true]),
        "CDAR" => CompileOp::Cxr(&[true, false]),
        "CDDR" => CompileOp::Cxr(&[false, false]),
        "CADDR" | "THIRD" => CompileOp::Cxr(&[false, false, true]),
        "CDADR" => CompileOp::Cxr(&[false, true, false]),
        "CDDDR" => CompileOp::Cxr(&[false, false, false]),
        "CADDDR" | "FOURTH" => CompileOp::Cxr(&[false, false, false, true]),
        "CONSP" => CompileOp::Consp,
        "LISTP" => CompileOp::Listp,
        "AREF" | "SVREF" | "BIT" | "SBIT" => CompileOp::Aref,
        "NTH" => CompileOp::Nth,
        "LAST" => CompileOp::Last,
        "ASSOC" => CompileOp::Assoc,
        "LENGTH" => CompileOp::Length,
        "SCHAR" | "CHAR" => CompileOp::Schar,
        "CHAR-CODE" => CompileOp::CharCode,
        "CODE-CHAR" => CompileOp::CodeChar,
        "CHAR=" => CompileOp::CharEq,
        "CHAR/=" => CompileOp::CharNe,
        "CHAR<" => CompileOp::CharCmp(CmpKind::Lt),
        "CHAR<=" => CompileOp::CharCmp(CmpKind::Le),
        "CHAR>" => CompileOp::CharCmp(CmpKind::Gt),
        "CHAR>=" => CompileOp::CharCmp(CmpKind::Ge),
        "STRING=" => CompileOp::StrEq,
        "CHAR-DOWNCASE" => CompileOp::CharCase { up: false },
        "CHAR-UPCASE" => CompileOp::CharCase { up: true },
        "DIGIT-CHAR-P" => CompileOp::CharPred(rucl_jit::CharPredKind::Digit),
        "ALPHA-CHAR-P" => CompileOp::CharPred(rucl_jit::CharPredKind::Alpha),
        "ALPHANUMERICP" => CompileOp::CharPred(rucl_jit::CharPredKind::Alphanumeric),
        "POSITION" => CompileOp::Position,
        "FILL-POINTER" => CompileOp::FillPointer,
        "VECTOR-PUSH" => CompileOp::VectorPush,
        "VECTOR-PUSH-EXTEND" => CompileOp::VectorPushExtend,
        "GETHASH" => CompileOp::Gethash,
        "VALUES" => CompileOp::Values,
        "CONCATENATE" => CompileOp::ConcatStr,
        "SUBSEQ" => CompileOp::Subseq,
        "NREVERSE" => CompileOp::Nreverse,
        "REVERSE" => CompileOp::Reverse,
        "COPY-LIST" => CompileOp::CopyList,
        "ASH" => CompileOp::Ash,
        "LOGAND" => CompileOp::Logand,
        "LOGIOR" => CompileOp::Logior,
        "LOGXOR" => CompileOp::Logxor,
        "LOGBITP" => CompileOp::Logbitp,
        "MOD" => CompileOp::Mod,
        "REM" => CompileOp::Rem,
        "TRUNCATE" => CompileOp::Truncate,
        "FLOOR" => CompileOp::Floor,
        "ABS" => CompileOp::Abs,
        "LOGNOT" => CompileOp::Lognot,
        "ATOM" => CompileOp::Atom,
        "SYMBOLP" => CompileOp::Symbolp,
        "INTEGERP" => CompileOp::Integerp,
        "ZEROP" => CompileOp::Zerop,
        "MINUSP" => CompileOp::Minusp,
        "PLUSP" => CompileOp::Plusp,
        "EVENP" => CompileOp::Evenp,
        "ODDP" => CompileOp::Oddp,
        "REDUCE" => CompileOp::Reduce,
        "MAPCAR" => CompileOp::ListHof(ListHofKind::Mapcar),
        "REMOVE-IF" => CompileOp::ListHof(ListHofKind::RemoveIf { keep: false }),
        "REMOVE-IF-NOT" => CompileOp::ListHof(ListHofKind::RemoveIf { keep: true }),
        "EVERY" => CompileOp::ListHof(ListHofKind::Every),
        "SOME" => CompileOp::ListHof(ListHofKind::Some),
        "FIND-IF" => CompileOp::ListHof(ListHofKind::FindIf { invert: false }),
        "FIND-IF-NOT" => CompileOp::ListHof(ListHofKind::FindIf { invert: true }),
        "COUNT-IF" => CompileOp::ListHof(ListHofKind::CountIf { invert: false }),
        "COUNT-IF-NOT" => CompileOp::ListHof(ListHofKind::CountIf { invert: true }),
        "MAPCAN" => CompileOp::ListHof(ListHofKind::Mapcan),
        "DESTRUCTURING-BIND" => CompileOp::DestructuringBind,
        "MULTIPLE-VALUE-SETQ" => CompileOp::MultipleValueSetq,
        "MULTIPLE-VALUE-CALL" => CompileOp::MultipleValueCall,
        "MULTIPLE-VALUE-PROG1" => CompileOp::MultipleValueProg1,
        "EVAL-WHEN" => CompileOp::EvalWhen,
        "LOAD-TIME-VALUE" => CompileOp::LoadTimeValue,
        "RETURN" => CompileOp::Return,
        "DOLIST" => CompileOp::Dolist,
        "DOTIMES" => CompileOp::Dotimes,
        "PSETF" => CompileOp::Psetf,
        "ROTATEF" => CompileOp::Rotatef,
        "SHIFTF" => CompileOp::Shiftf,
        "SYMBOL-MACROLET" => CompileOp::SymbolMacrolet,
        "MACROLET" => CompileOp::Macrolet,
        "WITH-SLOTS" => CompileOp::WithSlots,
        "WITH-OUTPUT-TO-STRING" => CompileOp::WithOutputToString,
        "WITH-INPUT-FROM-STRING" => CompileOp::WithInputFromString,
        "DEFMACRO"
        | "DEFVAR"
        | "DEFPARAMETER"
        | "DEFCONSTANT"
        | "DEFSTRUCT"
        | "DEFCLASS"
        | "DEFINE-CONDITION"
        | "DEFGENERIC"
        | "DEFMETHOD"
        | "DEFTYPE"
        | "DEFINE-COMPILER-MACRO"
        | "DEFINE-SETF-EXPANDER"
        | "DEFSETF"
        | "DEFINE-MODIFY-MACRO"
        | "DEFINE-SYMBOL-MACRO"
        | "DEFINE-CONSTANT"
        | "CATCH"
        | "THROW"
        | "UNWIND-PROTECT"
        | "HANDLER-CASE"
        | "HANDLER-BIND"
        | "IGNORE-ERRORS"
        | "RESTART-CASE"
        | "RESTART-BIND"
        | "WITH-SIMPLE-RESTART"
        | "WITH-CONDITION-RESTARTS"
        | "WITH-OPEN-FILE"
        | "DEFPACKAGE"
        | "IN-PACKAGE"
        | "PROGV"
        | "DO-SYMBOLS"
        | "DO-EXTERNAL-SYMBOLS"
        | "DO-ALL-SYMBOLS" => CompileOp::Bailout,
        _ => CompileOp::Call,
    }
}

struct CaptureScan<'a> {
    heap: &'a Heap,
    shadowed_vars: Vec<SymbolId>,
    shadowed_fns: Vec<SymbolId>,
    vars: Vec<SymbolId>,
    fns: Vec<SymbolId>,
}

impl<'a> CaptureScan<'a> {
    fn new(heap: &'a Heap) -> Self {
        Self {
            heap,
            shadowed_vars: Vec::new(),
            shadowed_fns: Vec::new(),
            vars: Vec::new(),
            fns: Vec::new(),
        }
    }

    #[inline]
    fn record_var(&mut self, sym: SymbolId) {
        if !self.shadowed_vars.contains(&sym) && !self.vars.contains(&sym) {
            self.vars.push(sym);
        }
    }

    #[inline]
    fn record_fn(&mut self, sym: SymbolId) {
        if !self.shadowed_fns.contains(&sym) && !self.fns.contains(&sym) {
            self.fns.push(sym);
        }
    }

    fn push_destructure_syms(&mut self, pat: Value) {
        if let Some(sr) = pat.as_symbol_raw() {
            let s = SymbolId(sr);
            if !self.heap.symbols.name(s).starts_with('&') {
                self.shadowed_vars.push(s);
            }
        } else if let Some(cid) = pat.as_cons() {
            self.push_destructure_syms(self.heap.conses.car(cid));
            self.push_destructure_syms(self.heap.conses.cdr(cid));
        }
    }

    fn scan_lambda(&mut self, lambda_form: Value) {
        let tail = self.heap.cdr(lambda_form).unwrap_or(Value::NIL);
        let Ok(items) = self.heap.list_to_vec(tail) else {
            return;
        };
        if items.is_empty() {
            return;
        }
        let saved_vars = self.shadowed_vars.len();
        if let Ok(params) = self.heap.list_to_vec(items[0]) {
            let mut mode = 0u8;
            for &p in &params {
                if let Some(sr) = p.as_symbol_raw() {
                    let s = SymbolId(sr);
                    match self.heap.symbols.name(s) {
                        "&OPTIONAL" => {
                            mode = 1;
                            continue;
                        }
                        "&REST" | "&BODY" => {
                            mode = 2;
                            continue;
                        }
                        "&KEY" => {
                            mode = 3;
                            continue;
                        }
                        "&AUX" | "&ALLOW-OTHER-KEYS" | "&WHOLE" | "&ENVIRONMENT" => continue,
                        _ => {}
                    }
                    self.shadowed_vars.push(s);
                    if mode == 2 {
                        mode = 3;
                    }
                } else if p.is_cons() {
                    if mode == 0 {
                        self.push_destructure_syms(p);
                    } else if let Ok(spec) = self.heap.list_to_vec(p)
                        && !spec.is_empty()
                    {
                        if spec.len() >= 2 {
                            self.scan(spec[1], true);
                        }
                        if let Some(sr) = spec[0].as_symbol_raw() {
                            self.shadowed_vars.push(SymbolId(sr));
                        } else if let Ok(pair) = self.heap.list_to_vec(spec[0])
                            && pair.len() >= 2
                            && let Some(sr) = pair[1].as_symbol_raw()
                        {
                            self.shadowed_vars.push(SymbolId(sr));
                        }
                        if spec.len() >= 3
                            && let Some(sr) = spec[2].as_symbol_raw()
                        {
                            self.shadowed_vars.push(SymbolId(sr));
                        }
                    }
                }
            }
        }
        for &b in &items[1..] {
            self.scan(b, true);
        }
        self.shadowed_vars.truncate(saved_vars);
    }

    fn scan(&mut self, form: Value, in_closure: bool) {
        match form.tag() {
            Tag::Symbol => {
                if in_closure && let Some(sr) = form.as_symbol_raw() {
                    self.record_var(SymbolId(sr));
                }
            }
            Tag::Cons => {
                let Ok(items) = self.heap.list_to_vec(form) else {
                    // Dotted pair fallback
                    if let Some(cid) = form.as_cons() {
                        self.scan(self.heap.conses.car(cid), in_closure);
                        self.scan(self.heap.conses.cdr(cid), in_closure);
                    }
                    return;
                };
                if items.is_empty() {
                    return;
                }
                if let Some(head_raw) = items[0].as_symbol_raw() {
                    let head_sym = SymbolId(head_raw);
                    match self.heap.symbols.name(head_sym) {
                        "QUOTE" | "DECLARE" | "DECLAIM" | "GO" => return,
                        "FUNCTION" => {
                            if let Some(&arg) = items.get(1) {
                                if let Some(fn_raw) = arg.as_symbol_raw() {
                                    if in_closure {
                                        self.record_fn(SymbolId(fn_raw));
                                    }
                                } else {
                                    self.scan_lambda(arg);
                                }
                            }
                            return;
                        }
                        "LAMBDA" => {
                            self.scan_lambda(form);
                            return;
                        }
                        "MAPCAR"
                            if items.len() == 3
                                && self.heap.symbols.get(head_sym).package
                                    == self.heap.symbols.cl_pkg =>
                        {
                            let mut fn_expr = items[1];
                            if let Ok(parts) = self.heap.list_to_vec(fn_expr)
                                && parts.len() == 2
                                && parts[0].as_symbol_raw().is_some_and(|s| {
                                    self.heap.symbols.name(SymbolId(s)) == "FUNCTION"
                                })
                            {
                                fn_expr = parts[1];
                            }
                            if let Ok(lparts) = self.heap.list_to_vec(fn_expr)
                                && lparts.len() >= 2
                                && lparts[0].as_symbol_raw().is_some_and(|s| {
                                    self.heap.symbols.name(SymbolId(s)) == "LAMBDA"
                                })
                                && let Ok(params) = self.heap.list_to_vec(lparts[1])
                                && params.len() == 1
                                && let Some(p_raw) = params[0].as_symbol_raw()
                                && !self.heap.symbols.name(SymbolId(p_raw)).starts_with('&')
                            {
                                self.scan(items[2], in_closure);
                                let saved = self.shadowed_vars.len();
                                self.shadowed_vars.push(SymbolId(p_raw));
                                for &b in &lparts[2..] {
                                    self.scan(b, in_closure);
                                }
                                self.shadowed_vars.truncate(saved);
                                return;
                            }
                            for &arg in &items[1..] {
                                self.scan(arg, in_closure);
                            }
                            return;
                        }
                        "MULTIPLE-VALUE-SETQ" => {
                            if let Some(&vars_form) = items.get(1)
                                && let Ok(vars) = self.heap.list_to_vec(vars_form)
                            {
                                for v in vars {
                                    if let Some(sr) = v.as_symbol_raw()
                                        && in_closure
                                    {
                                        self.record_var(SymbolId(sr));
                                    }
                                }
                            }
                            for &x in items.get(2..).unwrap_or(&[]) {
                                self.scan(x, in_closure);
                            }
                            return;
                        }
                        "THE" | "BLOCK" | "RETURN-FROM" => {
                            for &x in items.get(2..).unwrap_or(&[]) {
                                self.scan(x, in_closure);
                            }
                            return;
                        }
                        "LET" | "LET*" => {
                            let is_star = self.heap.symbols.name(head_sym) == "LET*";
                            let saved_vars = self.shadowed_vars.len();
                            if let Some(&b_list) = items.get(1)
                                && let Ok(bindings) = self.heap.list_to_vec(b_list)
                            {
                                if is_star {
                                    for b in bindings {
                                        if let Ok(pair) = self.heap.list_to_vec(b) {
                                            if pair.len() >= 2 {
                                                self.scan(pair[1], in_closure);
                                            }
                                            if let Some(sr) = pair[0].as_symbol_raw() {
                                                self.shadowed_vars.push(SymbolId(sr));
                                            }
                                        } else if let Some(sr) = b.as_symbol_raw() {
                                            self.shadowed_vars.push(SymbolId(sr));
                                        }
                                    }
                                } else {
                                    let mut syms = Vec::with_capacity(bindings.len());
                                    for b in bindings {
                                        if let Ok(pair) = self.heap.list_to_vec(b) {
                                            if pair.len() >= 2 {
                                                self.scan(pair[1], in_closure);
                                            }
                                            if let Some(sr) = pair[0].as_symbol_raw() {
                                                syms.push(SymbolId(sr));
                                            }
                                        } else if let Some(sr) = b.as_symbol_raw() {
                                            syms.push(SymbolId(sr));
                                        }
                                    }
                                    self.shadowed_vars.extend(syms);
                                }
                            }
                            for &x in items.get(2..).unwrap_or(&[]) {
                                self.scan(x, in_closure);
                            }
                            self.shadowed_vars.truncate(saved_vars);
                            return;
                        }
                        "MULTIPLE-VALUE-BIND" => {
                            if let Some(&val_expr) = items.get(2) {
                                self.scan(val_expr, in_closure);
                            }
                            let saved_vars = self.shadowed_vars.len();
                            if let Some(&v_list) = items.get(1)
                                && let Ok(vars) = self.heap.list_to_vec(v_list)
                            {
                                for v in vars {
                                    if let Some(sr) = v.as_symbol_raw() {
                                        self.shadowed_vars.push(SymbolId(sr));
                                    }
                                }
                            }
                            for &x in items.get(3..).unwrap_or(&[]) {
                                self.scan(x, in_closure);
                            }
                            self.shadowed_vars.truncate(saved_vars);
                            return;
                        }
                        "DO" | "DO*" => {
                            let is_star = self.heap.symbols.name(head_sym) == "DO*";
                            let saved_vars = self.shadowed_vars.len();
                            let mut steps = Vec::new();
                            if let Some(&b_list) = items.get(1)
                                && let Ok(clauses) = self.heap.list_to_vec(b_list)
                            {
                                if is_star {
                                    for c in clauses {
                                        if let Ok(parts) = self.heap.list_to_vec(c)
                                            && !parts.is_empty()
                                        {
                                            if let Some(&init) = parts.get(1) {
                                                self.scan(init, in_closure);
                                            }
                                            if let Some(&step) = parts.get(2) {
                                                steps.push(step);
                                            }
                                            if let Some(sr) = parts[0].as_symbol_raw() {
                                                self.shadowed_vars.push(SymbolId(sr));
                                            }
                                        } else if let Some(sr) = c.as_symbol_raw() {
                                            self.shadowed_vars.push(SymbolId(sr));
                                        }
                                    }
                                } else {
                                    let mut syms = Vec::with_capacity(clauses.len());
                                    for c in clauses {
                                        if let Ok(parts) = self.heap.list_to_vec(c)
                                            && !parts.is_empty()
                                        {
                                            if let Some(&init) = parts.get(1) {
                                                self.scan(init, in_closure);
                                            }
                                            if let Some(&step) = parts.get(2) {
                                                steps.push(step);
                                            }
                                            if let Some(sr) = parts[0].as_symbol_raw() {
                                                syms.push(SymbolId(sr));
                                            }
                                        } else if let Some(sr) = c.as_symbol_raw() {
                                            syms.push(SymbolId(sr));
                                        }
                                    }
                                    self.shadowed_vars.extend(syms);
                                }
                            }
                            for s in steps {
                                self.scan(s, in_closure);
                            }
                            if let Some(&end_clause) = items.get(2)
                                && let Ok(end_parts) = self.heap.list_to_vec(end_clause)
                            {
                                for x in end_parts {
                                    self.scan(x, in_closure);
                                }
                            }
                            for &x in items.get(3..).unwrap_or(&[]) {
                                self.scan(x, in_closure);
                            }
                            self.shadowed_vars.truncate(saved_vars);
                            return;
                        }
                        "FLET" | "LABELS" => {
                            let is_labels = self.heap.symbols.name(head_sym) == "LABELS";
                            let saved_fns = self.shadowed_fns.len();
                            if let Some(&defs_list) = items.get(1)
                                && let Ok(defs) = self.heap.list_to_vec(defs_list)
                            {
                                if is_labels {
                                    for &d in &defs {
                                        if let Ok(dp) = self.heap.list_to_vec(d)
                                            && let Some(sr) =
                                                dp.first().and_then(|v| v.as_symbol_raw())
                                        {
                                            self.shadowed_fns.push(SymbolId(sr));
                                        }
                                    }
                                    for &d in &defs {
                                        self.scan_lambda(d);
                                    }
                                } else {
                                    let mut fn_syms = Vec::with_capacity(defs.len());
                                    for &d in &defs {
                                        if let Ok(dp) = self.heap.list_to_vec(d)
                                            && let Some(sr) =
                                                dp.first().and_then(|v| v.as_symbol_raw())
                                        {
                                            fn_syms.push(SymbolId(sr));
                                        }
                                        self.scan_lambda(d);
                                    }
                                    self.shadowed_fns.extend(fn_syms);
                                }
                            }
                            for &x in items.get(2..).unwrap_or(&[]) {
                                self.scan(x, in_closure);
                            }
                            self.shadowed_fns.truncate(saved_fns);
                            return;
                        }
                        _ => {
                            if in_closure {
                                self.record_fn(head_sym);
                            }
                            for &arg in &items[1..] {
                                self.scan(arg, in_closure);
                            }
                            return;
                        }
                    }
                }
                for &x in &items {
                    self.scan(x, in_closure);
                }
            }
            _ => {}
        }
    }
}

fn collect_declared_ignores(forms: &[Value], heap: &Heap) -> Vec<SymbolId> {
    let mut out = Vec::new();
    for &f in forms {
        let Some(cid) = f.as_cons() else {
            continue;
        };
        let head = heap.conses.car(cid);
        if head
            .as_symbol_raw()
            .is_none_or(|sr| heap.symbols.name(SymbolId(sr)) != "DECLARE")
        {
            break;
        }
        let Ok(items) = heap.list_to_vec(f) else {
            continue;
        };
        for &clause in &items[1..] {
            let Ok(parts) = heap.list_to_vec(clause) else {
                continue;
            };
            if let Some(cs) = parts.first().and_then(|v| v.as_symbol_raw())
                && heap.symbols.name(SymbolId(cs)) == "IGNORE"
            {
                for &v in &parts[1..] {
                    if let Some(sr) = v.as_symbol_raw() {
                        out.push(SymbolId(sr));
                    }
                }
            }
        }
    }
    out
}

/// Returns `true` for expressions guaranteed to evaluate to a pure slicing/identity function
/// (e.g., `(function subseq)`, `(function identity)`, or `(if nil _ (function subseq))`).
fn is_pure_slice_fn_expr(expr: Value, heap: &Heap) -> bool {
    let Ok(items) = heap.list_to_vec(expr) else {
        return false;
    };
    let Some(h) = items.first().and_then(|v| v.as_symbol_raw()) else {
        return false;
    };
    match heap.symbols.name(SymbolId(h)) {
        "FUNCTION" if items.len() == 2 => items[1]
            .as_symbol_raw()
            .is_some_and(|sr| matches!(heap.symbols.name(SymbolId(sr)), "SUBSEQ" | "IDENTITY")),
        "IF" if items.len() == 4 => {
            if items[1].is_nil() {
                is_pure_slice_fn_expr(items[3], heap)
            } else if items[1] == Value::T {
                is_pure_slice_fn_expr(items[2], heap)
            } else {
                false
            }
        }
        _ => false,
    }
}

/// Conservatively returns `true` if `expr` only performs pure read/slice operations
/// (no observable side effects), so binding it to an `(ignore ...)`d variable can be elided.
fn is_pure_dead_slice_expr(
    expr: Value,
    pure_fn_vars: &[SymbolId],
    local_syms: &[SymbolId],
    heap: &Heap,
) -> bool {
    if expr.is_nil()
        || expr == Value::T
        || expr.as_fixnum().is_some()
        || expr.as_char().is_some()
        || expr.is_symbol()
    {
        return true;
    }
    let Ok(items) = heap.list_to_vec(expr) else {
        return false;
    };
    let Some(h) = items.first().and_then(|v| v.as_symbol_raw()) else {
        return false;
    };
    match heap.symbols.name(SymbolId(h)) {
        "QUOTE" | "FUNCTION" => true,
        "IF" if items.len() == 3 || items.len() == 4 => items[1..]
            .iter()
            .all(|&e| is_pure_dead_slice_expr(e, pure_fn_vars, local_syms, heap)),
        "LET" if items.len() >= 3 => {
            let Ok(binds) = heap.list_to_vec(items[1]) else {
                return false;
            };
            let mut next_locals = local_syms.to_vec();
            for b in binds {
                let Ok(bp) = heap.list_to_vec(b) else {
                    return false;
                };
                if bp.len() != 2 {
                    return false;
                }
                let Some(bs) = bp[0].as_symbol_raw() else {
                    return false;
                };
                if !is_pure_dead_slice_expr(bp[1], pure_fn_vars, local_syms, heap) {
                    return false;
                }
                next_locals.push(SymbolId(bs));
            }
            items[2..]
                .iter()
                .all(|&e| is_pure_dead_slice_expr(e, pure_fn_vars, &next_locals, heap))
        }
        "AREF" | "SVREF" | "CHAR" | "SCHAR" | "LENGTH" | "SUBSEQ" | "IDENTITY" => items[1..]
            .iter()
            .all(|&e| is_pure_dead_slice_expr(e, pure_fn_vars, local_syms, heap)),
        "FUNCALL" if items.len() >= 2 => {
            let callee_pure = is_pure_slice_fn_expr(items[1], heap)
                || items[1]
                    .as_symbol_raw()
                    .is_some_and(|sr| pure_fn_vars.contains(&SymbolId(sr)));
            callee_pure
                && items[2..]
                    .iter()
                    .all(|&e| is_pure_dead_slice_expr(e, pure_fn_vars, local_syms, heap))
        }
        _ => false,
    }
}

fn ast_has_special_or_closure(forms: &[Value], heap: &Heap, max_nodes: usize) -> bool {
    let mut stack: Vec<Value> = forms.to_vec();
    let mut seen = 0_usize;
    while let Some(v) = stack.pop() {
        seen += 1;
        if seen > max_nodes {
            return true;
        }
        let Some(cid) = v.as_cons() else {
            continue;
        };
        let head = heap.conses.car(cid);
        if let Some(sr) = head.as_symbol_raw() {
            match heap.symbols.name(SymbolId(sr)) {
                "QUOTE" => continue,
                "LAMBDA" | "FLET" | "LABELS" | "DEFUN" | "DECLAIM" => return true,
                "DECLARE" => {
                    if let Ok(items) = heap.list_to_vec(v) {
                        for &clause in &items[1..] {
                            if let Ok(parts) = heap.list_to_vec(clause)
                                && let Some(cs) = parts.first().and_then(|x| x.as_symbol_raw())
                                && heap.symbols.name(SymbolId(cs)) == "SPECIAL"
                            {
                                return true;
                            }
                        }
                    }
                    continue;
                }
                _ => {}
            }
        }
        let mut cur = v;
        while let Some(c) = cur.as_cons() {
            stack.push(heap.conses.car(c));
            cur = heap.conses.cdr(c);
        }
    }
    false
}

fn can_inline_local_def(params: &LambdaList, body: &[Value], heap: &Heap) -> bool {
    if params.whole.is_some()
        || params.environment.is_some()
        || params.rest.is_some()
        || params.has_keys
        || !params.keys.is_empty()
        || params.allow_other_keys
        || !params.aux.is_empty()
        || !params
            .required
            .iter()
            .all(|p| matches!(p, ParamPattern::Symbol(_)))
        || !params
            .optional
            .iter()
            .all(|o| matches!(o.pattern, ParamPattern::Symbol(_)))
    {
        return false;
    }
    let mut all_forms = body.to_vec();
    for opt in &params.optional {
        all_forms.push(opt.default);
    }
    !ast_has_special_or_closure(&all_forms, heap, 256)
}

fn ast_has_nonlocal_exit(forms: &[Value], heap: &Heap) -> bool {
    let mut stack: Vec<Value> = forms.to_vec();
    while let Some(v) = stack.pop() {
        let Some(cid) = v.as_cons() else {
            continue;
        };
        let head = heap.conses.car(cid);
        if let Some(sr) = head.as_symbol_raw() {
            match heap.symbols.name(SymbolId(sr)) {
                "QUOTE" | "DECLARE" => continue,
                "RETURN-FROM" | "RETURN" | "GO" => return true,
                _ => {}
            }
        }
        let mut cur = v;
        while let Some(c) = cur.as_cons() {
            stack.push(heap.conses.car(c));
            cur = heap.conses.cdr(c);
        }
    }
    false
}

fn is_self_contained_local_def(
    vm: &Vm,
    scope: &CompilerScope,
    macro_env: &LexicalEnv,
    sibling_syms: &[SymbolId],
    params: &LambdaList,
    body: &[Value],
) -> bool {
    if !can_inline_local_def(params, body, &vm.heap)
        || !macro_env.funcs.is_empty()
        || !macro_env.symbol_macros.is_empty()
        || !macro_env.local_specials.is_empty()
    {
        return false;
    }
    let mut all_forms = body.to_vec();
    for opt in &params.optional {
        all_forms.push(opt.default);
    }
    if ast_has_nonlocal_exit(&all_forms, &vm.heap) {
        return false;
    }
    let mut scan = CaptureScan::new(&vm.heap);
    for pat in &params.required {
        if let ParamPattern::Symbol(p_sym) = *pat {
            if scope.is_special(vm, p_sym) {
                return false;
            }
            scan.shadowed_vars.push(p_sym);
        }
    }
    for opt in &params.optional {
        if !opt.default.is_nil() {
            scan.scan(opt.default, true);
        }
        if let ParamPattern::Symbol(p_sym) = opt.pattern {
            if scope.is_special(vm, p_sym) {
                return false;
            }
            scan.shadowed_vars.push(p_sym);
        }
        if let Some(sp_sym) = opt.supplied_p {
            if scope.is_special(vm, sp_sym) {
                return false;
            }
            scan.shadowed_vars.push(sp_sym);
        }
    }
    for &f in body {
        scan.scan(f, true);
    }
    if scan.vars.iter().any(|&v| scope.has_any_lexical_var(v)) {
        return false;
    }
    if scan
        .fns
        .iter()
        .any(|&f| sibling_syms.contains(&f) || scope.has_any_lexical_fn(f))
    {
        return false;
    }
    true
}

struct LocalDefSpec<'a> {
    sym: SymbolId,
    min_arity: usize,
    max_arity: usize,
    defaults: Vec<Value>,
    body: &'a [Value],
    eligible: bool,
    self_contained: bool,
}

fn scan_local_uses_form(
    form: Value,
    owner: Option<usize>,
    in_nested_closure: bool,
    heap: &Heap,
    defs: &[LocalDefSpec<'_>],
    escapes: &mut [bool],
    edges: &mut [Vec<bool>],
) {
    let Some(cid) = form.as_cons() else {
        return;
    };
    let head = heap.conses.car(cid);
    if let Some(sr) = head.as_symbol_raw() {
        let head_sym = SymbolId(sr);
        let name = heap.symbols.name(head_sym);
        match name {
            "QUOTE" | "DECLARE" => return,
            "FUNCTION" => {
                let tail = heap.conses.cdr(cid);
                if let Some(tcid) = tail.as_cons() {
                    let arg = heap.conses.car(tcid);
                    if let Some(asr) = arg.as_symbol_raw() {
                        let target = SymbolId(asr);
                        for (i, d) in defs.iter().enumerate() {
                            if d.sym == target {
                                escapes[i] = true;
                            }
                        }
                    } else {
                        scan_local_uses_form(arg, owner, true, heap, defs, escapes, edges);
                    }
                }
                return;
            }
            "LAMBDA" | "DEFUN" => {
                let mut cur = heap.conses.cdr(cid);
                while let Some(c) = cur.as_cons() {
                    scan_local_uses_form(
                        heap.conses.car(c),
                        owner,
                        true,
                        heap,
                        defs,
                        escapes,
                        edges,
                    );
                    cur = heap.conses.cdr(c);
                }
                return;
            }
            "FLET" | "LABELS" => {
                if let Ok(items) = heap.list_to_vec(form)
                    && items.len() >= 2
                {
                    let mut shadowed = Vec::new();
                    if let Ok(inner_defs) = heap.list_to_vec(items[1]) {
                        for &d in &inner_defs {
                            if let Ok(dparts) = heap.list_to_vec(d)
                                && let Some(s) = dparts.first().and_then(|x| x.as_symbol_raw())
                            {
                                shadowed.push(SymbolId(s));
                            }
                            scan_local_uses_form(d, owner, true, heap, defs, escapes, edges);
                        }
                    }
                    // If an inner FLET/LABELS shadows none of our targets, recurse on its body normally.
                    if !shadowed.iter().any(|s| defs.iter().any(|d| d.sym == *s)) {
                        for &b in &items[2..] {
                            scan_local_uses_form(
                                b,
                                owner,
                                in_nested_closure,
                                heap,
                                defs,
                                escapes,
                                edges,
                            );
                        }
                    }
                    return;
                }
            }
            _ => {
                // Count call arguments in case `head_sym` matches a target local function.
                let mut argc = 0_usize;
                let mut cur = heap.conses.cdr(cid);
                let mut proper = true;
                while let Some(c) = cur.as_cons() {
                    argc += 1;
                    cur = heap.conses.cdr(c);
                }
                if cur != Value::NIL {
                    proper = false;
                }
                for (i, d) in defs.iter().enumerate() {
                    if d.sym == head_sym {
                        if (in_nested_closure && !d.self_contained)
                            || !proper
                            || argc < d.min_arity
                            || argc > d.max_arity
                        {
                            escapes[i] = true;
                        }
                        if let Some(caller) = owner {
                            edges[caller][i] = true;
                        }
                    }
                }
                let mut arg_cur = heap.conses.cdr(cid);
                while let Some(c) = arg_cur.as_cons() {
                    scan_local_uses_form(
                        heap.conses.car(c),
                        owner,
                        in_nested_closure,
                        heap,
                        defs,
                        escapes,
                        edges,
                    );
                    arg_cur = heap.conses.cdr(c);
                }
                if arg_cur != Value::NIL {
                    scan_local_uses_form(
                        arg_cur,
                        owner,
                        in_nested_closure,
                        heap,
                        defs,
                        escapes,
                        edges,
                    );
                }
                return;
            }
        }
    }
    let mut cur = form;
    while let Some(c) = cur.as_cons() {
        scan_local_uses_form(
            heap.conses.car(c),
            owner,
            in_nested_closure,
            heap,
            defs,
            escapes,
            edges,
        );
        cur = heap.conses.cdr(c);
    }
    if cur != Value::NIL {
        scan_local_uses_form(cur, owner, in_nested_closure, heap, defs, escapes, edges);
    }
}

/// Partition `FLET`/`LABELS` defs into `(must_close, leaf_first_inline_order)`.
fn plan_local_fn_inlining(
    defs: &[LocalDefSpec<'_>],
    main_body: &[Value],
    is_labels: bool,
    heap: &Heap,
) -> (Vec<bool>, Vec<usize>) {
    let n = defs.len();
    let mut must_close = vec![false; n];
    let mut escapes = vec![false; n];
    let mut edges = vec![vec![false; n]; n];

    for (i, d) in defs.iter().enumerate() {
        let owner = if is_labels { Some(i) } else { None };
        for &df in &d.defaults {
            scan_local_uses_form(df, owner, false, heap, defs, &mut escapes, &mut edges);
        }
        for &bf in d.body {
            scan_local_uses_form(bf, owner, false, heap, defs, &mut escapes, &mut edges);
        }
    }
    for &mf in main_body {
        scan_local_uses_form(mf, None, false, heap, defs, &mut escapes, &mut edges);
    }

    for i in 0..n {
        if !defs[i].eligible || escapes[i] {
            must_close[i] = true;
        }
    }

    if is_labels {
        // Any recursive cycle or callee called by a `must_close` sibling cannot be inlined.
        loop {
            let mut changed = false;
            for i in 0..n {
                if must_close[i] {
                    for j in 0..n {
                        if edges[i][j] && !must_close[j] && !defs[j].self_contained {
                            must_close[j] = true;
                            changed = true;
                        }
                    }
                    continue;
                }
                // Check if `i` can reach itself via >= 1 step through `!must_close` nodes.
                let mut reach = vec![false; n];
                let mut work = Vec::new();
                for j in 0..n {
                    if edges[i][j] && !must_close[j] {
                        reach[j] = true;
                        work.push(j);
                    }
                }
                while let Some(u) = work.pop() {
                    if u == i {
                        must_close[i] = true;
                        changed = true;
                        break;
                    }
                    for v in 0..n {
                        if edges[u][v] && !must_close[v] && !reach[v] {
                            reach[v] = true;
                            work.push(v);
                        }
                    }
                }
            }
            if !changed {
                break;
            }
        }
    }

    // Topological leaf-first order of `!must_close` definitions.
    let mut visited = vec![false; n];
    let mut inline_order = Vec::with_capacity(n);
    fn dfs_topo(
        u: usize,
        must_close: &[bool],
        edges: &[Vec<bool>],
        visited: &mut [bool],
        out: &mut Vec<usize>,
    ) {
        if visited[u] || must_close[u] {
            return;
        }
        visited[u] = true;
        for v in 0..must_close.len() {
            if edges[u][v] && !must_close[v] {
                dfs_topo(v, must_close, edges, visited, out);
            }
        }
        out.push(u);
    }
    for i in 0..n {
        dfs_topo(i, &must_close, &edges, &mut visited, &mut inline_order);
    }
    (must_close, inline_order)
}

/// Unbox local slots that are never captured as `LocalCell(slot)` in any emitted `closure_protos`.
fn chunk_mutated_upval_mask(chunks: &[BytecodeChunk], bc_idx: usize) -> (u64, bool) {
    let chunk = &chunks[bc_idx];
    let mut mask = 0_u64;
    let mut any_ge64 = false;
    for &op in &chunk.code {
        if let Op::SetUpval(u) = op {
            if u < 64 {
                mask |= 1_u64 << u;
            } else {
                any_ge64 = true;
            }
        }
    }
    for proto in &chunk.closure_protos {
        let (cmask, cany) = chunk_mutated_upval_mask(chunks, proto.bc_idx as usize);
        if cmask == 0 && !cany {
            continue;
        }
        for (cu, &cap) in proto.captures.iter().enumerate() {
            let child_mut = cany || (cu < 64 && (cmask & (1_u64 << cu)) != 0);
            if child_mut && let CaptureSrc::OuterUpval(pu) = cap {
                if pu < 64 {
                    mask |= 1_u64 << pu;
                } else {
                    any_ge64 = true;
                }
            }
        }
    }
    (mask, any_ge64)
}

pub(crate) fn compute_flat_upvals_tree(chunks: &mut [BytecodeChunk], bc_idx: usize) {
    let mut mut_locals = std::collections::HashSet::<u16>::new();
    for &op in &chunks[bc_idx].code {
        if let Op::SetCellLocal(s) = op {
            mut_locals.insert(s);
        }
    }
    let protos = chunks[bc_idx].closure_protos.clone();
    // Propagate child mutations into parent's mutated locals first.
    for proto in &protos {
        let (cmask, cany) = chunk_mutated_upval_mask(chunks, proto.bc_idx as usize);
        if cmask == 0 && !cany {
            continue;
        }
        for (cu, &cap) in proto.captures.iter().enumerate() {
            let child_mut = cany || (cu < 64 && (cmask & (1_u64 << cu)) != 0);
            if child_mut && let CaptureSrc::LocalCell(s) = cap {
                mut_locals.insert(s);
            }
        }
    }
    let parent_is_flat = chunks[bc_idx].flat_upvals;
    for proto in &protos {
        let child_bc = proto.bc_idx as usize;
        let (cmask, cany) = chunk_mutated_upval_mask(chunks, child_bc);
        let child_mutates_any = cmask != 0 || cany;
        let captures_all_immutable = !child_mutates_any
            && !proto.captures.is_empty()
            && proto.captures.iter().all(|cap| match *cap {
                CaptureSrc::LocalCell(s) => !mut_locals.contains(&s),
                CaptureSrc::OuterUpval(_) => parent_is_flat,
            });
        // Only mark true if not yet JIT-compiled; never flip a chunk that might have mutable callers.
        if captures_all_immutable && chunks[child_bc].jit_code.is_none() {
            chunks[child_bc].flat_upvals = true;
        }
        compute_flat_upvals_tree(chunks, child_bc);
    }
}

fn unbox_unreferenced_local_cells(chunk: &mut BytecodeChunk) {
    let has_any_box = chunk.code.iter().any(|op| matches!(op, Op::BoxLocal(_)));
    if !has_any_box {
        return;
    }
    let mut captured_slots = Vec::new();
    for proto in &chunk.closure_protos {
        for &cap in &proto.captures {
            if let CaptureSrc::LocalCell(s) = cap
                && !captured_slots.contains(&s)
            {
                captured_slots.push(s);
            }
        }
    }

    let len = chunk.code.len();
    let mut out = Vec::with_capacity(len);
    let mut old_to_new = vec![0_u32; len + 1];
    let mut changed = false;

    for (i, &op) in chunk.code.iter().enumerate() {
        old_to_new[i] = out.len() as u32;
        match op {
            Op::BoxLocal(s) if !captured_slots.contains(&s) => {
                changed = true;
            }
            Op::GetCellLocal(s) if !captured_slots.contains(&s) => {
                out.push(Op::GetLocal(s));
                changed = true;
            }
            Op::SetCellLocal(s) if !captured_slots.contains(&s) => {
                out.push(Op::SetLocal(s));
                changed = true;
            }
            other => out.push(other),
        }
    }
    if !changed {
        return;
    }
    old_to_new[len] = out.len() as u32;
    for op in &mut out {
        op.remap_target(&old_to_new);
    }
    remap_block_exits(&mut chunk.block_exits, &old_to_new);
    if let Some(ref mut info) = chunk.debug_info {
        info.remap_pcs(&old_to_new);
        for lv in &mut info.local_vars {
            if !captured_slots.contains(&lv.slot) {
                lv.is_boxed = false;
            }
        }
    }
    chunk.code = out;
    chunk.has_prologue_box = chunk.code.iter().any(|op| matches!(op, Op::BoxLocal(_)));
}

fn collect_free_captures(forms: &[Value], heap: &Heap) -> (Vec<SymbolId>, Vec<SymbolId>) {
    let mut scan = CaptureScan::new(heap);
    for &f in forms {
        scan.scan(f, false);
    }
    (scan.vars, scan.fns)
}

#[inline]
fn is_obviously_single_value(form: Value, heap: &Heap) -> bool {
    match form.tag() {
        Tag::Cons => form.as_cons().is_some_and(|cid| {
            heap.conses.car(cid).as_symbol_raw().is_some_and(|sr| {
                matches!(
                    heap.symbols.name(SymbolId(sr)),
                    "QUOTE"
                        | "FUNCTION"
                        | "LAMBDA"
                        | "SETQ"
                        | "SETF"
                        | "INCF"
                        | "DECF"
                        | "PUSH"
                        | "POP"
                        | "+"
                        | "-"
                        | "*"
                        | "1+"
                        | "1-"
                        | "="
                        | "<"
                        | ">"
                        | "<="
                        | ">="
                        | "EQ"
                        | "NOT"
                        | "NULL"
                        | "CONS"
                        | "CAR"
                        | "CDR"
                        | "FIRST"
                        | "REST"
                        | "SECOND"
                        | "THIRD"
                        | "FOURTH"
                        | "CAAR"
                        | "CADR"
                        | "CDAR"
                        | "CDDR"
                        | "CADDR"
                        | "CDADR"
                        | "CDDDR"
                        | "CADDDR"
                        | "CONSP"
                        | "LISTP"
                        | "AREF"
                        | "SVREF"
                        | "LENGTH"
                        | "LOGAND"
                        | "LOGIOR"
                        | "LOGXOR"
                        | "ASH"
                        | "LOGBITP"
                        | "ASSOC"
                        | "EQL"
                )
            })
        }),
        Tag::Unbound => false,
        _ => true,
    }
}

#[inline]
fn needs_eql(v: Value) -> bool {
    v.tag() == Tag::HeapNumber
}

struct CompiledLambda {
    bc_idx: u32,
    captures: Vec<CaptureSrc>,
    params: LambdaList,
}

impl Vm {
    /// Check if `form` is a `(DECLARE ...)` or `(DECLAIM ...)`, applying global `DECLAIM SPECIAL`
    /// declarations and eliding local declarations (which binding/sequence compilers apply separately).
    #[inline(never)]
    fn check_static_the_type(
        &self,
        type_form: Value,
        chunk: &mut BytecodeChunk,
        start_pc: usize,
    ) {
        if let Some(ty_raw) = type_form.as_symbol_raw()
            && let Some(expected) = StaticType::from_name(self.heap.symbols.name(SymbolId(ty_raw)))
            && let Some(inferred) = self.infer_slice_static_type(chunk, start_pc)
            && !inferred.is_compatible_with(expected)
        {
            chunk
                .static_type_errors
                .get_or_insert_with(Box::default)
                .push(format!(
                    "Static type error in (THE {} ...): inferred {} is incompatible with {}",
                    expected.name(),
                    inferred.name(),
                    expected.name()
                ));
        }
    }

    #[inline(never)]
    fn check_static_assign_type(
        &self,
        target_sym: SymbolId,
        scope: &CompilerScope,
        chunk: &mut BytecodeChunk,
        start_pc: usize,
    ) {
        if let Some(expected) = scope.lookup_var_type(target_sym)
            && let Some(inferred) = self.infer_slice_static_type(chunk, start_pc)
            && !inferred.is_compatible_with(expected)
        {
            let var_name = self.heap.symbols.name(target_sym);
            chunk
                .static_type_errors
                .get_or_insert_with(Box::default)
                .push(format!(
                    "Static type error assigning {var_name}: inferred {} is incompatible with declared {}",
                    inferred.name(),
                    expected.name()
                ));
        }
    }

    #[inline(never)]
    fn collect_declared_types(&self, forms: &[Value]) -> Vec<(SymbolId, StaticType)> {
        let mut out = Vec::new();
        for &form in forms {
            let Some(cid) = form.as_cons() else {
                break;
            };
            let Some(head_raw) = self.heap.conses.car(cid).as_symbol_raw() else {
                break;
            };
            if self.heap.symbols.name(SymbolId(head_raw)) != "DECLARE" {
                break;
            }
            let Ok(items) = self.heap.list_to_vec(form) else {
                continue;
            };
            for &clause in &items[1..] {
                let Ok(parts) = self.heap.list_to_vec(clause) else {
                    continue;
                };
                let Some(first_raw) = parts.first().and_then(|v| v.as_symbol_raw()) else {
                    continue;
                };
                let first_name = self.heap.symbols.name(SymbolId(first_raw));
                if first_name == "TYPE" && parts.len() >= 3 {
                    if let Some(ty_raw) = parts[1].as_symbol_raw()
                        && let Some(ty) = StaticType::from_name(self.heap.symbols.name(SymbolId(ty_raw)))
                    {
                        for &sym_val in &parts[2..] {
                            if let Some(sr) = sym_val.as_symbol_raw() {
                                out.push((SymbolId(sr), ty));
                            }
                        }
                    }
                } else if let Some(ty) = StaticType::from_name(first_name) {
                    for &sym_val in &parts[1..] {
                        if let Some(sr) = sym_val.as_symbol_raw() {
                            out.push((SymbolId(sr), ty));
                        }
                    }
                }
            }
        }
        out
    }

    fn infer_value_static_type(&self, val: Value) -> Option<StaticType> {
        if val.is_nil() {
            Some(StaticType::Null)
        } else if val.is_fixnum() {
            Some(StaticType::Fixnum)
        } else if val.as_char().is_some() {
            Some(StaticType::Character)
        } else if val.as_f32().is_some() || self.heap.get_f64(val).is_some() {
            Some(StaticType::Float)
        } else if self.heap.get_str(val).is_some() {
            Some(StaticType::String)
        } else if val.is_symbol() {
            if val == Value::T {
                Some(StaticType::Boolean)
            } else {
                Some(StaticType::Symbol)
            }
        } else if val.is_cons() {
            Some(StaticType::Cons)
        } else if self.heap.get_bigint(val).is_some() {
            Some(StaticType::Integer)
        } else {
            None
        }
    }

    fn infer_slice_static_type(&self, chunk: &BytecodeChunk, start_pc: usize) -> Option<StaticType> {
        let slice = chunk.code.get(start_pc..)?;
        match slice {
            [Op::Nil] => Some(StaticType::Null),
            [Op::True] => Some(StaticType::Boolean),
            [Op::Const(idx)] => chunk
                .consts
                .get(*idx as usize)
                .and_then(|&v| self.infer_value_static_type(v)),
            _ => match slice.last()? {
                Op::Cons => Some(StaticType::Cons),
                Op::Not
                | Op::Lt2
                | Op::Le2
                | Op::Gt2
                | Op::Ge2
                | Op::NumEq2
                | Op::Eq2
                | Op::Eql2
                | Op::Consp
                | Op::Listp
                | Op::Symbolp
                | Op::Integerp
                | Op::Zerop
                | Op::Minusp
                | Op::Plusp => Some(StaticType::Boolean),
                _ => None,
            },
        }
    }

    fn check_elidable_declare(&mut self, form: Value) -> Result<bool, ControlSignal> {
        let Some(cid) = form.as_cons() else {
            return Ok(false);
        };
        let Some(head_raw) = self.heap.conses.car(cid).as_symbol_raw() else {
            return Ok(false);
        };
        let name = self.heap.symbols.name(SymbolId(head_raw));
        if name != "DECLARE" && name != "DECLAIM" {
            return Ok(false);
        }
        if name == "DECLAIM"
            && let Ok(items) = self.heap.list_to_vec(form)
        {
            for &clause in &items[1..] {
                self.process_declaration_clause(clause);
            }
        }
        Ok(true)
    }

    /// Parse leading `(declare (optimize ...))` returning `(safety, speed)` overrides.
    fn body_optimize_qualities(&self, body: &[Value]) -> (Option<u8>, Option<u8>) {
        let mut safety = None;
        let mut speed = None;
        for &form in body {
            let Some(cid) = form.as_cons() else {
                break;
            };
            let Some(head_raw) = self.heap.conses.car(cid).as_symbol_raw() else {
                break;
            };
            if self.heap.symbols.name(SymbolId(head_raw)) != "DECLARE" {
                break;
            }
            let Ok(items) = self.heap.list_to_vec(form) else {
                continue;
            };
            for &clause in &items[1..] {
                let Ok(parts) = self.heap.list_to_vec(clause) else {
                    continue;
                };
                if parts
                    .first()
                    .and_then(|v| v.as_symbol_raw())
                    .is_some_and(|sr| self.heap.symbols.name(SymbolId(sr)) == "OPTIMIZE")
                {
                    for &spec in &parts[1..] {
                        if let Some(qs) = spec.as_symbol_raw() {
                            match self.heap.symbols.name(SymbolId(qs)) {
                                "SAFETY" => safety = Some(3),
                                "SPEED" => speed = Some(3),
                                _ => {}
                            }
                        } else if let Ok(pair) = self.heap.list_to_vec(spec)
                            && pair.len() >= 2
                            && let Some(sr) = pair[0].as_symbol_raw()
                            && let Some(n) = pair[1].as_fixnum()
                        {
                            let q = n.clamp(0, 3) as u8;
                            match self.heap.symbols.name(SymbolId(sr)) {
                                "SAFETY" => safety = Some(q),
                                "SPEED" => speed = Some(q),
                                _ => {}
                            }
                        }
                    }
                }
            }
        }
        (safety, speed)
    }

    fn collect_declared_inferred_types(
        &self,
        forms: &[Value],
    ) -> Vec<(SymbolId, crate::compiler_opt::InferredType)> {
        let mut out = Vec::new();
        for &form in forms {
            let Some(cid) = form.as_cons() else {
                break;
            };
            let Some(head_raw) = self.heap.conses.car(cid).as_symbol_raw() else {
                break;
            };
            if self.heap.symbols.name(SymbolId(head_raw)) != "DECLARE" {
                break;
            }
            let Ok(items) = self.heap.list_to_vec(form) else {
                continue;
            };
            for &clause in &items[1..] {
                let Ok(parts) = self.heap.list_to_vec(clause) else {
                    continue;
                };
                let Some(first_raw) = parts.first().and_then(|v| v.as_symbol_raw()) else {
                    continue;
                };
                let first_name = self.heap.symbols.name(SymbolId(first_raw));
                if first_name == "TYPE" && parts.len() >= 3 {
                    let ty = crate::compiler_opt::InferredType::from_lisp_type_spec(self, parts[1]);
                    if ty != crate::compiler_opt::InferredType::Any {
                        for &sym_val in &parts[2..] {
                            if let Some(sr) = sym_val.as_symbol_raw() {
                                out.push((SymbolId(sr), ty.clone()));
                            }
                        }
                    }
                } else if StaticType::from_name(first_name).is_some() {
                    let ty = crate::compiler_opt::InferredType::from_lisp_type_spec(self, parts[0]);
                    for &sym_val in &parts[1..] {
                        if let Some(sr) = sym_val.as_symbol_raw() {
                            out.push((SymbolId(sr), ty.clone()));
                        }
                    }
                }
            }
        }
        out
    }

    /// Compile and execute a Common Lisp source string using the Tier-1 Bytecode Compiler & VM!
    pub fn compile_and_run_bytecode(&mut self, src: &str) -> Result<Value, ControlSignal> {
        let mut reader = self.make_reader(src);
        let mut last = Value::NIL;
        while let Some(form) = self.read_next_with_vm(&mut reader)? {
            let chunk = self.compile_toplevel_form(form)?;
            last = self.exec_bytecode(&chunk, &[])?;
        }
        Ok(last)
    }

    pub fn compile_toplevel_form(&mut self, form: Value) -> Result<BytecodeChunk, ControlSignal> {
        let mut chunk = BytecodeChunk::default();
        let mut scope = CompilerScope::new();
        let mut env = LexicalEnv::new();
        self.compile_expr(form, &mut chunk, &mut scope, &mut env)?;
        chunk.emit(Op::Return);
        optimize_chunk(&mut chunk);
        Ok(chunk)
    }

    /// Compile an already-macroexpanded top-level expression thunk without executing `DEFUN` side effects.
    pub fn compile_toplevel_form_pure(
        &mut self,
        form: Value,
    ) -> Result<BytecodeChunk, ControlSignal> {
        let mut chunk = BytecodeChunk::default();
        let mut scope = CompilerScope::new();
        scope.allow_defun = false;
        let mut env = LexicalEnv::new();
        self.compile_expr(form, &mut chunk, &mut scope, &mut env)?;
        chunk.emit(Op::Return);
        optimize_chunk(&mut chunk);
        Ok(chunk)
    }

    fn emit_load_var(
        &self,
        target_sym: SymbolId,
        chunk: &mut BytecodeChunk,
        scope: &mut CompilerScope,
    ) -> Result<(), ControlSignal> {
        if !scope.is_special(self, target_sym) {
            match scope.resolve_or_capture(target_sym, false) {
                Ok(Some(VarLoc::Local { slot, boxed })) => {
                    chunk.emit(if boxed {
                        Op::GetCellLocal(slot)
                    } else {
                        Op::GetLocal(slot)
                    });
                    scope.stack_depth += 1;
                    return Ok(());
                }
                Ok(Some(VarLoc::Upval(up_idx))) => {
                    chunk.emit(Op::GetUpval(up_idx));
                    scope.stack_depth += 1;
                    return Ok(());
                }
                Ok(None) => {}
                Err(()) => {
                    return Err(self.make_error(
                        "COMPILE-BAILOUT",
                        "Unboxed outer lexical capture stays in Tier-0 AST",
                        Value::from_symbol_raw(target_sym.0),
                    ));
                }
            }
            if scope.captured_env_vars.contains(&target_sym) {
                return Err(self.make_error(
                    "COMPILE-BAILOUT",
                    "Captured lexical variable stays in Tier-0 AST",
                    Value::from_symbol_raw(target_sym.0),
                ));
            }
        }
        chunk.emit(Op::GetGlobal(target_sym));
        scope.stack_depth += 1;
        Ok(())
    }

    fn emit_store_var(
        &self,
        target_sym: SymbolId,
        chunk: &mut BytecodeChunk,
        scope: &mut CompilerScope,
    ) -> Result<(), ControlSignal> {
        if !scope.is_special(self, target_sym) {
            match scope.resolve_or_capture(target_sym, false) {
                Ok(Some(VarLoc::Local { slot, boxed })) => {
                    chunk.emit(if boxed {
                        Op::SetCellLocal(slot)
                    } else {
                        Op::SetLocal(slot)
                    });
                    return Ok(());
                }
                Ok(Some(VarLoc::Upval(up_idx))) => {
                    chunk.emit(Op::SetUpval(up_idx));
                    return Ok(());
                }
                Ok(None) => {}
                Err(()) => {
                    return Err(self.make_error(
                        "COMPILE-BAILOUT",
                        "Unboxed outer lexical capture stays in Tier-0 AST",
                        Value::from_symbol_raw(target_sym.0),
                    ));
                }
            }
            if scope.captured_env_vars.contains(&target_sym) {
                return Err(self.make_error(
                    "COMPILE-BAILOUT",
                    "Captured lexical variable stays in Tier-0 AST",
                    Value::from_symbol_raw(target_sym.0),
                ));
            }
        }
        chunk.emit(Op::SetGlobal(target_sym));
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn compile_lambda_chunk(
        &mut self,
        name: Option<SymbolId>,
        params: &LambdaList,
        body: &[Value],
        macro_env: &mut LexicalEnv,
        outer_scope: Option<&mut CompilerScope>,
        captured_env_vars: &[SymbolId],
        seeded_upvals: &[SymbolId],
        allow_self_call: bool,
    ) -> Result<CompiledLambda, ControlSignal> {
        if params.whole.is_some()
            || params.environment.is_some()
            || !params
                .required
                .iter()
                .all(|p| matches!(p, ParamPattern::Symbol(_)))
            || !params
                .optional
                .iter()
                .all(|o| matches!(o.pattern, ParamPattern::Symbol(_)))
            || params
                .rest
                .as_ref()
                .is_some_and(|r| !matches!(r, ParamPattern::Symbol(_)))
            || !params
                .keys
                .iter()
                .all(|k| matches!(k.pattern, ParamPattern::Symbol(_)))
        {
            return Err(self.make_error(
                "COMPILE-BAILOUT",
                "Destructuring parameter stays in Tier-0 AST",
                Value::NIL,
            ));
        }
        for &f in body {
            let _ = self.check_elidable_declare(f)?;
        }

        let mut scan = CaptureScan::new(&self.heap);
        for opt in &params.optional {
            scan.scan(opt.default, false);
        }
        for kp in &params.keys {
            scan.scan(kp.default, false);
        }
        for &(_, init_expr) in &params.aux {
            scan.scan(init_expr, false);
        }
        for &f in body {
            scan.scan(f, false);
        }
        let cap_vars = scan.vars;

        let is_simple = params.optional.is_empty()
            && params.rest.is_none()
            && !params.has_keys
            && params.keys.is_empty()
            && !params.allow_other_keys;
        let req_count = params.required.len() as u16;
        let opt_slots: u16 = params
            .optional
            .iter()
            .map(|opt| if opt.supplied_p.is_some() { 2 } else { 1 })
            .sum();
        let rest_slots = u16::from(params.rest.is_some());
        let key_slots: u16 = params
            .keys
            .iter()
            .map(|kp| if kp.supplied_p.is_some() { 2 } else { 1 })
            .sum();
        let total_param_slots = req_count + opt_slots + rest_slots + key_slots;

        let param_spec = if is_simple {
            None
        } else {
            let max_arity = if params.rest.is_none()
                && !params.has_keys
                && params.keys.is_empty()
                && !params.allow_other_keys
            {
                Some(req_count + params.optional.len() as u16)
            } else {
                None
            };
            Some(Box::new(BytecodeParamSpec {
                min_arity: req_count,
                max_arity,
                opt_supplied_p: params
                    .optional
                    .iter()
                    .map(|opt| opt.supplied_p.is_some())
                    .collect(),
                has_rest: params.rest.is_some(),
                has_keys: params.has_keys || !params.keys.is_empty() || params.allow_other_keys,
                allow_other_keys: params.allow_other_keys,
                keys: params.keys.iter().map(|kp| kp.keyword).collect(),
                key_supplied_p: params
                    .keys
                    .iter()
                    .map(|kp| kp.supplied_p.is_some())
                    .collect(),
                total_param_slots,
            }))
        };

        let mut fn_chunk = BytecodeChunk {
            name,
            arity: req_count,
            param_spec,
            ..Default::default()
        };
        let mut fn_scope = CompilerScope::new();
        for (idx, &sym) in seeded_upvals.iter().enumerate() {
            fn_scope.upvalues.push((sym, false, idx as u16));
        }
        let is_top_level_scope = outer_scope.is_none();
        if let Some(outer_ref) = outer_scope {
            let moved_outer = std::mem::replace(outer_ref, CompilerScope::new());
            fn_scope.parent = Some(Box::new(moved_outer));
            let res = self.compile_lambda_inner(
                name,
                params,
                body,
                macro_env,
                captured_env_vars,
                allow_self_call,
                total_param_slots,
                &cap_vars,
                &mut fn_chunk,
                &mut fn_scope,
            );
            *outer_ref = *fn_scope.parent.take().unwrap();
            res?;
        } else {
            self.compile_lambda_inner(
                name,
                params,
                body,
                macro_env,
                captured_env_vars,
                allow_self_call,
                total_param_slots,
                &cap_vars,
                &mut fn_chunk,
                &mut fn_scope,
            )?;
        }

        let bc_idx = self.bytecode_chunks.len() as u32;
        if let Some(fn_sym) = name
            && let Some(ref mut info) = fn_chunk.debug_info
        {
            if info.source_span.is_none() {
                info.source_span = self.xref.def_spans.get(&(0, fn_sym)).copied();
            }
            if is_top_level_scope {
                self.xref.record_function_debug(fn_sym, info);
            }
        }
        if is_top_level_scope
            && let Some(fn_sym) = name
            && !fn_chunk.opt_notes.is_empty()
        {
            self.fn_opt_notes.insert(fn_sym, fn_chunk.opt_notes.clone());
        }
        if is_top_level_scope {
            self.last_opt_notes.clone_from(&fn_chunk.opt_notes);
        }
        self.bytecode_chunks.push(fn_chunk);
        if is_top_level_scope {
            compute_flat_upvals_tree(&mut self.bytecode_chunks, bc_idx as usize);
        }
        Ok(CompiledLambda {
            bc_idx,
            captures: fn_scope.capture_sources,
            params: params.clone(),
        })
    }

    fn emit_supplied_default_init(
        &mut self,
        val_slot: u16,
        sp_slot: Option<u16>,
        default_form: Value,
        fn_chunk: &mut BytecodeChunk,
        fn_scope: &mut CompilerScope,
        macro_env: &mut LexicalEnv,
    ) -> Result<(), ControlSignal> {
        let j_bound = fn_chunk.emit(Op::JumpIfBound {
            slot: val_slot,
            target: 0,
        });
        if let Some(ss) = sp_slot {
            fn_chunk.emit(Op::Nil);
            fn_chunk.emit(Op::PopSetLocal(ss));
        }
        self.compile_expr(default_form, fn_chunk, fn_scope, macro_env)?;
        fn_chunk.emit(Op::PopSetLocal(val_slot));
        fn_scope.stack_depth -= 1;
        if let Some(ss) = sp_slot {
            let j_done = fn_chunk.emit(Op::Jump(0));
            let bound_pc = fn_chunk.code.len() as u32;
            fn_chunk.code[j_bound] = Op::JumpIfBound {
                slot: val_slot,
                target: bound_pc,
            };
            fn_chunk.emit(Op::True);
            fn_chunk.emit(Op::PopSetLocal(ss));
            let done_pc = fn_chunk.code.len() as u32;
            fn_chunk.code[j_done] = Op::Jump(done_pc);
        } else {
            let bound_pc = fn_chunk.code.len() as u32;
            fn_chunk.code[j_bound] = Op::JumpIfBound {
                slot: val_slot,
                target: bound_pc,
            };
        }
        Ok(())
    }

    fn emit_bind_param(
        &self,
        sym: SymbolId,
        slot: u16,
        body_specials: &[SymbolId],
        cap_vars: &[SymbolId],
        fn_chunk: &mut BytecodeChunk,
        fn_scope: &mut CompilerScope,
    ) {
        if self.heap.symbols.get(sym).is_special || body_specials.contains(&sym) {
            fn_chunk.emit(Op::GetLocal(slot));
            fn_chunk.emit(Op::BindDynamic(sym));
            fn_chunk.has_dyn_prologue = true;
            fn_scope.dyn_depth += 1;
            fn_scope.mark_special(sym);
        } else {
            let boxed = cap_vars.contains(&sym);
            if boxed {
                fn_chunk.emit(Op::BoxLocal(slot));
                fn_chunk.has_prologue_box = true;
            }
            fn_scope.bind_local_at(sym, slot, boxed, 0);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn compile_lambda_inner(
        &mut self,
        name: Option<SymbolId>,
        params: &LambdaList,
        body: &[Value],
        macro_env: &mut LexicalEnv,
        captured_env_vars: &[SymbolId],
        allow_self_call: bool,
        total_param_slots: u16,
        cap_vars: &[SymbolId],
        fn_chunk: &mut BytecodeChunk,
        fn_scope: &mut CompilerScope,
    ) -> Result<(), ControlSignal> {
        let body_specials = self.collect_declared_specials(body);
        let body_inline_decls = self.collect_declared_inline_decls(body);
        if !body_inline_decls.is_empty() {
            fn_scope
                .inline_decls
                .get_or_insert_with(Box::default)
                .extend(body_inline_decls);
        }
        let (local_safety, local_speed) = self.body_optimize_qualities(body);
        fn_chunk.safety_zero = local_safety.map_or(self.global_optimize.safety == 0, |s| s == 0);
        let eff_speed = local_speed.unwrap_or(self.global_optimize.speed);

        let mut param_types: Vec<crate::compiler_opt::InferredType> =
            vec![crate::compiler_opt::InferredType::Any; usize::from(total_param_slots)];
        if let Some(fn_sym) = name
            && let Some(ftype) = self.declared_ftypes.get(&fn_sym)
        {
            for (slot_i, pty) in ftype.params.iter().enumerate() {
                if slot_i < param_types.len() {
                    param_types[slot_i] = pty.clone();
                }
            }
        }
        let local_inferred_decls = self.collect_declared_inferred_types(body);
        for (slot_i, pat) in params.required.iter().enumerate() {
            if let ParamPattern::Symbol(sym) = pat
                && slot_i < param_types.len()
                && let Some((_, ty)) = local_inferred_decls.iter().find(|(s, _)| s == sym)
            {
                param_types[slot_i] = ty.clone();
            }
        }

        let mut decl_fix_mask = 0_u64;
        for (slot_i, ty) in param_types.iter().enumerate() {
            let is_spec_param = params
                .required
                .get(slot_i)
                .is_some_and(|p| match p {
                    ParamPattern::Symbol(s) => {
                        self.heap.symbols.get(*s).is_special || body_specials.contains(s)
                    }
                    ParamPattern::Destructure(_) => false,
                });
            if ty.is_fixnum_proven() && slot_i < 64 && !is_spec_param {
                decl_fix_mask |= 1_u64 << slot_i;
            }
        }
        let body_types = self.collect_declared_types(body);
        for (sym, ty) in body_types {
            if ty == StaticType::Fixnum
                && let Some((slot, _)) = params
                    .required
                    .iter()
                    .enumerate()
                    .find(|(_, p)| matches!(p, ParamPattern::Symbol(s) if *s == sym))
                && slot < 64
                && !self.heap.symbols.get(sym).is_special
                && !body_specials.contains(&sym)
            {
                decl_fix_mask |= 1_u64 << slot;
            }
        }
        fn_chunk.declared_fixnum_params = decl_fix_mask;
        for &sym in captured_env_vars {
            if !fn_scope.is_special(self, sym)
                && fn_scope.resolve_upvalue(sym, false).is_none()
                && !fn_scope.captured_env_vars.contains(&sym)
            {
                fn_scope.captured_env_vars.push(sym);
            }
        }
        fn_scope.stack_depth = total_param_slots;
        fn_scope.is_fixed_arity = fn_chunk.param_spec.is_none();
        fn_scope.self_fn_sym = if allow_self_call { name } else { None };
        fn_chunk.allow_self_call = allow_self_call;

        let mut slot_cursor: u16 = 0;
        for pat in &params.required {
            if let ParamPattern::Symbol(s) = pat {
                self.emit_bind_param(
                    *s,
                    slot_cursor,
                    &body_specials,
                    cap_vars,
                    fn_chunk,
                    fn_scope,
                );
                slot_cursor += 1;
            }
        }
        let opt_val_base = slot_cursor;
        slot_cursor += params.optional.len() as u16;
        let mut opt_sp_slots: Vec<Option<u16>> = Vec::with_capacity(params.optional.len());
        for opt in &params.optional {
            opt_sp_slots.push(opt.supplied_p.map(|_| {
                let s = slot_cursor;
                slot_cursor += 1;
                s
            }));
        }
        for (i, opt) in params.optional.iter().enumerate() {
            let ParamPattern::Symbol(opt_sym) = opt.pattern else {
                unreachable!()
            };
            let val_slot = opt_val_base + i as u16;
            let sp_slot = opt_sp_slots[i];
            self.emit_supplied_default_init(
                val_slot,
                sp_slot,
                opt.default,
                fn_chunk,
                fn_scope,
                macro_env,
            )?;
            self.emit_bind_param(
                opt_sym,
                val_slot,
                &body_specials,
                cap_vars,
                fn_chunk,
                fn_scope,
            );
            if let (Some(sp_sym), Some(ss)) = (opt.supplied_p, sp_slot) {
                self.emit_bind_param(sp_sym, ss, &body_specials, cap_vars, fn_chunk, fn_scope);
            }
        }
        if let Some(ParamPattern::Symbol(rest_sym)) = params.rest {
            self.emit_bind_param(
                rest_sym,
                slot_cursor,
                &body_specials,
                cap_vars,
                fn_chunk,
                fn_scope,
            );
            slot_cursor += 1;
        }
        for kp in &params.keys {
            let ParamPattern::Symbol(var_sym) = kp.pattern else {
                unreachable!()
            };
            let key_slot = slot_cursor;
            slot_cursor += 1;
            let sp_slot = kp.supplied_p.map(|_| {
                let s = slot_cursor;
                slot_cursor += 1;
                s
            });
            self.emit_supplied_default_init(
                key_slot, sp_slot, kp.default, fn_chunk, fn_scope, macro_env,
            )?;
            self.emit_bind_param(
                var_sym,
                key_slot,
                &body_specials,
                cap_vars,
                fn_chunk,
                fn_scope,
            );
            if let (Some(sp_sym), Some(ss)) = (kp.supplied_p, sp_slot) {
                self.emit_bind_param(sp_sym, ss, &body_specials, cap_vars, fn_chunk, fn_scope);
            }
        }
        for &(aux_sym, aux_init) in &params.aux {
            self.compile_expr(aux_init, fn_chunk, fn_scope, macro_env)?;
            if self.heap.symbols.get(aux_sym).is_special || body_specials.contains(&aux_sym) {
                fn_chunk.emit(Op::BindDynamic(aux_sym));
                fn_chunk.has_dyn_prologue = true;
                fn_scope.dyn_depth += 1;
                fn_scope.stack_depth -= 1;
                fn_scope.mark_special(aux_sym);
            } else {
                let slot = fn_scope.stack_depth - 1;
                let boxed = cap_vars.contains(&aux_sym);
                if boxed {
                    fn_chunk.emit(Op::BoxLocal(slot));
                    fn_chunk.has_prologue_box = true;
                }
                fn_scope.bind_local_at(aux_sym, slot, boxed, fn_chunk.code.len() as u32);
            }
        }
        for &sp in &body_specials {
            fn_scope.mark_special(sp);
        }

        let fn_block_start = fn_chunk.code.len() as u32;
        if let Some(fn_sym) = name {
            fn_scope
                .blocks
                .push((fn_sym, Vec::new(), fn_scope.stack_depth, fn_scope.dyn_depth));
        }
        self.compile_sequence(body, fn_chunk, fn_scope, macro_env)?;
        if let Some(fn_sym) = name {
            let (_, exit_jumps, block_depth, block_dyn) = fn_scope.blocks.pop().unwrap();
            let end_pc = fn_chunk.code.len() as u32;
            for j in exit_jumps {
                fn_chunk.code[j] = Op::Jump(end_pc);
            }
            fn_chunk.block_exits.push(BlockExit {
                sym: fn_sym,
                start_pc: fn_block_start,
                end_pc,
                exit_pc: end_pc,
                stack_depth: block_depth,
                dyn_depth: block_dyn,
            });
        }
        if !params.aux.is_empty() && fn_scope.stack_depth > total_param_slots + 1 {
            fn_chunk.emit(Op::TrimLocals(total_param_slots));
        }
        if fn_scope.dyn_depth > 0 {
            fn_chunk.emit(Op::UnbindDynamic(fn_scope.dyn_depth));
        }
        fn_chunk.emit(Op::Return);
        let pre_opt_end_pc = fn_chunk.code.len() as u32;
        for lv in &mut fn_scope.debug_locals {
            if lv.end_pc == u32::MAX {
                lv.end_pc = pre_opt_end_pc;
            }
        }
        fn_chunk.debug_info = Some(Box::new(DebugInfo {
            source_span: fn_scope.span_stack.first().copied(),
            pc_spans: std::mem::take(&mut fn_scope.debug_pc_spans),
            local_vars: std::mem::take(&mut fn_scope.debug_locals),
            arglist: Some(params.clone()),
            calls: Vec::new(),
            special_reads: Vec::new(),
            special_writes: Vec::new(),
            macro_uses: std::mem::take(&mut fn_scope.debug_macros),
        }));
        unbox_unreferenced_local_cells(fn_chunk);
        optimize_chunk_with(fn_chunk, allow_self_call);
        let mut seeded_param_types =
            vec![crate::compiler_opt::InferredType::Any; usize::from(fn_chunk.arity)];
        if let Some(fn_sym) = name
            && let Some(ftype) = self.declared_ftypes.get(&fn_sym)
        {
            for (slot_i, pty) in ftype.params.iter().enumerate() {
                if slot_i < seeded_param_types.len() {
                    seeded_param_types[slot_i] = pty.clone();
                }
            }
        }
        let decls_for_ana = self.collect_declared_inferred_types(body);
        for (i, pat) in params.required.iter().enumerate() {
            if let ParamPattern::Symbol(psym) = pat
                && i < seeded_param_types.len()
            {
                if let Some((_, ty)) = decls_for_ana.iter().find(|(s, _)| s == psym) {
                    seeded_param_types[i] = ty.clone();
                }
            }
        }
        let emit_notes = eff_speed >= 3 || self.explain_opt;
        let flow_notes = crate::compiler_opt::analyze_chunk_types_and_notes(
            self,
            fn_chunk,
            &seeded_param_types,
            &self.declared_ftypes,
            &self.inline_hints,
            eff_speed,
            emit_notes,
        );
        fn_chunk.opt_notes.extend(flow_notes);
        let mut calls = Vec::new();
        let mut special_reads = Vec::new();
        let mut special_writes = Vec::new();
        let mut macro_uses = fn_chunk
            .debug_info
            .as_ref()
            .map_or_else(Vec::new, |d| d.macro_uses.clone());
        fn collect_chunk_xref(
            c: &BytecodeChunk,
            calls: &mut Vec<SymbolId>,
            special_reads: &mut Vec<SymbolId>,
            special_writes: &mut Vec<SymbolId>,
            macro_uses: &mut Vec<SymbolId>,
        ) {
            for &op in &c.code {
                match op {
                    Op::CallGlobal { sym, .. } | Op::GetGlobalFn(sym) => calls.push(sym),
                    Op::GetGlobal(sym) => special_reads.push(sym),
                    Op::SetGlobal(sym) => special_writes.push(sym),
                    _ => {}
                }
            }
            if let Some(ref d) = c.debug_info {
                calls.extend_from_slice(&d.calls);
                special_reads.extend_from_slice(&d.special_reads);
                special_writes.extend_from_slice(&d.special_writes);
                macro_uses.extend_from_slice(&d.macro_uses);
            }
        }
        collect_chunk_xref(
            fn_chunk,
            &mut calls,
            &mut special_reads,
            &mut special_writes,
            &mut macro_uses,
        );
        for proto in &fn_chunk.closure_protos {
            if let Some(sub) = self.bytecode_chunks.get(proto.bc_idx as usize) {
                collect_chunk_xref(
                    sub,
                    &mut calls,
                    &mut special_reads,
                    &mut special_writes,
                    &mut macro_uses,
                );
            }
        }
        if let Some(ref mut info) = fn_chunk.debug_info {
            info.calls = calls;
            info.special_reads = special_reads;
            info.special_writes = special_writes;
            info.macro_uses = macro_uses;
        }
        let cnm_sym = self
            .heap
            .symbols
            .intern_cl("CALL-NEXT-METHOD")
            .as_symbol_raw()
            .map(SymbolId);
        let nmp_sym = self
            .heap
            .symbols
            .intern_cl("NEXT-METHOD-P")
            .as_symbol_raw()
            .map(SymbolId);
        fn_chunk.uses_cnm = fn_chunk.code.iter().any(|op| match *op {
            Op::CallGlobal { sym, .. } | Op::GetGlobalFn(sym) => {
                Some(sym) == cnm_sym || Some(sym) == nmp_sym
            }
            _ => false,
        }) || fn_chunk
            .closure_protos
            .iter()
            .any(|p| self.bytecode_chunks[p.bc_idx as usize].uses_cnm);
        Ok(())
    }

    fn is_pure_const_fold_fn(name: &str) -> bool {
        matches!(
            name,
            "+" | "-"
                | "*"
                | "/"
                | "1+"
                | "1-"
                | "EXPT"
                | "MOD"
                | "REM"
                | "ASH"
                | "LOGAND"
                | "LOGIOR"
                | "LOGXOR"
                | "LOGNOT"
                | "ABS"
                | "MIN"
                | "MAX"
                | "SQRT"
                | "ISQRT"
                | "SIN"
                | "COS"
                | "TAN"
                | "EXP"
                | "LOG"
                | "FLOAT"
                | "CHAR-CODE"
                | "CODE-CHAR"
                | "CHAR-UPCASE"
                | "CHAR-DOWNCASE"
                | "CHAR="
                | "CHAR/="
                | "CHAR<"
                | "CHAR<="
                | "CHAR>"
                | "CHAR>="
                | "SCHAR"
                | "CHAR"
                | "LENGTH"
                | "="
                | "/="
                | "<"
                | ">"
                | "<="
                | ">="
                | "EVENP"
                | "ODDP"
                | "ZEROP"
                | "MINUSP"
                | "PLUSP"
                | "NUMBERP"
                | "INTEGERP"
                | "STRING="
        )
    }

    fn quoted_const_arg(&self, expr: Value) -> Option<Value> {
        if expr.is_nil()
            || expr == Value::T
            || expr
                .as_symbol_raw()
                .is_some_and(|s| self.heap.symbols.is_keyword(SymbolId(s)))
        {
            return Some(expr);
        }
        let cid = expr.as_cons()?;
        let head = self.heap.conses.car(cid).as_symbol_raw()?;
        if self.heap.symbols.name(SymbolId(head)) != "QUOTE" {
            return None;
        }
        let arg_cid = self.heap.conses.cdr(cid).as_cons()?;
        self.heap
            .conses
            .cdr(arg_cid)
            .is_nil()
            .then_some(self.heap.conses.car(arg_cid))
    }

    fn is_string_type_spec(&self, val: Value) -> bool {
        let Some(sid) = val.as_symbol_raw() else {
            return false;
        };
        let sym = SymbolId(sid);
        let name = self.heap.symbols.name(sym);
        matches!(name, "STRING" | "SIMPLE-STRING" | "BASE-STRING")
            && self.heap.symbols.find_in(self.heap.symbols.cl_pkg, name) == Some(sym)
    }

    fn quoted_member_tails(&self, list_expr: Value) -> Option<Vec<(Value, Value)>> {
        let list_val = self.quoted_const_arg(list_expr)?;
        if list_val.is_nil() {
            return Some(Vec::new());
        }
        let mut out = Vec::new();
        let mut cur = list_val;
        while let Some(cid) = cur.as_cons() {
            if out.len() >= 8 {
                return None;
            }
            out.push((self.heap.conses.car(cid), cur));
            cur = self.heap.conses.cdr(cid);
        }
        cur.is_nil().then_some(out)
    }

    fn try_eval_pure_const(
        &mut self,
        raw_form: Value,
        scope: &CompilerScope,
        macro_env: &mut LexicalEnv,
        depth: u8,
    ) -> Option<Value> {
        if depth > 16 {
            return None;
        }
        let mut form = self.macroexpand(raw_form, macro_env).ok()?;
        for _ in 0..32 {
            let Some(cid) = form.as_cons() else {
                break;
            };
            let head = self.heap.conses.car(cid);
            let Some(h_raw) = head.as_symbol_raw() else {
                break;
            };
            let h_sym = SymbolId(h_raw);
            if scope.resolve_local_fn(h_sym).is_some()
                || scope.self_fn_sym == Some(h_sym)
                || scope.has_outer_local_fn(h_sym)
                || scope.is_notinline(h_sym)
                || self.inline_hints.get(&h_sym) == Some(&false)
            {
                break;
            }
            let Some(&cm_fn) = self.compiler_macros.get(&(false, h_sym)) else {
                break;
            };
            let next = self
                .apply_function(cm_fn, &[form, Value::NIL], macro_env)
                .ok()?;
            if next == form {
                break;
            }
            form = self.macroexpand(next, macro_env).ok()?;
        }
        match form.tag() {
            Tag::Fixnum | Tag::Char | Tag::SingleFloat | Tag::ShortStr | Tag::HeapNumber => {
                Some(form)
            }
            Tag::Vector => {
                // Only simple string constants (kind == 1) are safely constant-foldable.
                form.as_vector().filter(|&(k, _)| k == 1).map(|_| form)
            }
            Tag::Symbol => {
                let sym = SymbolId(form.as_symbol_raw()?);
                if sym.0 == 0 {
                    Some(Value::NIL)
                } else if sym.0 == 1 {
                    Some(Value::T)
                } else if self.heap.symbols.get(sym).is_constant {
                    let v = self.heap.symbols.val(sym);
                    if v != Value::UNBOUND { Some(v) } else { None }
                } else {
                    None
                }
            }
            Tag::Cons => {
                let items = self.heap.list_to_vec(form).ok()?;
                let h_raw = items.first().and_then(|v| v.as_symbol_raw())?;
                let sym = SymbolId(h_raw);
                let name = self.heap.symbols.name(sym).to_string();
                if name == "QUOTE" && items.len() == 2 {
                    return Some(items[1]);
                }
                if !Self::is_pure_const_fold_fn(&name) {
                    return None;
                }
                if scope.resolve_local_fn(sym).is_some()
                    || scope.self_fn_sym == Some(sym)
                    || scope.has_outer_local_fn(sym)
                {
                    return None;
                }
                let Some((1, b_idx)) = self.heap.symbols.get(sym).function.as_function() else {
                    return None;
                };
                let mut args = Vec::with_capacity(items.len() - 1);
                for &arg in &items[1..] {
                    args.push(self.try_eval_pure_const(arg, scope, macro_env, depth + 1)?);
                }
                let saved_mv = std::mem::take(&mut self.multiple_values);
                let res = self.invoke_builtin(b_idx, &args);
                let mv_dirty = !self.multiple_values.is_empty();
                self.multiple_values = saved_mv;
                if mv_dirty {
                    return None;
                }
                res.ok()
            }
            _ => None,
        }
    }

    fn emit_compiled_lambda(
        compiled: CompiledLambda,
        name: Option<SymbolId>,
        chunk: &mut BytecodeChunk,
        scope: &mut CompilerScope,
    ) {
        if compiled.captures.is_empty() {
            let c = chunk.add_const(Value::from_function(2, compiled.bc_idx));
            chunk.emit(Op::Const(c));
        } else {
            let proto_idx = chunk.closure_protos.len() as u32;
            chunk.closure_protos.push(ClosureProto {
                name,
                params: Rc::new(compiled.params),
                bc_idx: compiled.bc_idx,
                captures: compiled.captures,
            });
            chunk.emit(Op::MakeClosure(proto_idx));
        }
        scope.stack_depth += 1;
    }
}

enum PlacePlan {
    Var(SymbolId),
    Car {
        sub_expr: Value,
        is_car: bool,
    },
    Elem {
        seq_expr: Value,
        idx_expr: Value,
        kind: u8,
        reader_sym: SymbolId,
    },
    MultiAref {
        arr_expr: Value,
        sub_exprs: Vec<Value>,
        reader_sym: SymbolId,
    },
    Gethash {
        key_expr: Value,
        ht_expr: Value,
        def_expr: Option<Value>,
    },
    SlotAcc {
        inst_expr: Value,
        acc_sym: SymbolId,
        slot_sym: SymbolId,
    },
    SlotValue {
        inst_expr: Value,
        slot_expr: Value,
        sv_sym: SymbolId,
    },
    Subseq {
        seq_expr: Value,
        start_expr: Value,
        end_expr: Option<Value>,
        reader_sym: SymbolId,
    },
    FillPointer {
        arr_expr: Value,
    },
    SymbolValue {
        sym_expr: Value,
        reader_sym: SymbolId,
    },
    ListChain {
        root_expr: Value,
        ops: Vec<bool>,
        reader_sym: SymbolId,
    },
    SetfFn {
        fn_sym: SymbolId,
        args: Vec<Value>,
    },
    SetfExpander(Value),
}

#[derive(Clone, Copy)]
enum RmwOp {
    Set(Value),
    Add(Option<Value>),
    Sub(Option<Value>),
    Push(Value),
    Pop,
}

impl Vm {
    fn plan_place(
        &mut self,
        place: Value,
        scope: &mut CompilerScope,
        macro_env: &mut LexicalEnv,
        form: Value,
    ) -> Result<PlacePlan, ControlSignal> {
        let mut cur = place;
        for _ in 0..32 {
            if let Some(sr) = cur.as_symbol_raw() {
                let sym = SymbolId(sr);
                if scope
                    .resolve_or_capture(sym, false)
                    .ok()
                    .flatten()
                    .is_none()
                    && let Some(sm) = macro_env.lookup_symbol_macro(sym)
                {
                    cur = sm;
                    continue;
                }
                return Ok(PlacePlan::Var(sym));
            }
            let Ok(p_items) = self.heap.list_to_vec(cur) else {
                break;
            };
            let Some(op_raw) = p_items.first().and_then(|v| v.as_symbol_raw()) else {
                break;
            };
            let op_sym = SymbolId(op_raw);
            let op_name = self.heap.symbols.name(op_sym).to_string();
            if op_name == "THE" && p_items.len() == 3 {
                cur = p_items[2];
                continue;
            }
            if self.setf_expanders.contains_key(&op_sym)
                || op_name == "GETF"
                || op_name == "LDB"
                || op_name == "MASK-FIELD"
                || op_name == "APPLY"
            {
                return Ok(PlacePlan::SetfExpander(cur));
            }
            if macro_env.lookup_local_macro(op_sym).is_some()
                || self.heap.symbols.get(op_sym).is_macro
            {
                let (expanded, did) = self.macroexpand_1_step(cur, macro_env)?;
                if did {
                    cur = expanded;
                    continue;
                }
            }
            match op_name.as_str() {
                "CAR" | "FIRST" if p_items.len() == 2 => {
                    return Ok(PlacePlan::Car {
                        sub_expr: p_items[1],
                        is_car: true,
                    });
                }
                "CDR" | "REST" if p_items.len() == 2 => {
                    return Ok(PlacePlan::Car {
                        sub_expr: p_items[1],
                        is_car: false,
                    });
                }
                "AREF" | "ROW-MAJOR-AREF" | "SVREF" | "BIT" | "SBIT" if p_items.len() == 3 => {
                    return Ok(PlacePlan::Elem {
                        seq_expr: p_items[1],
                        idx_expr: p_items[2],
                        kind: 0,
                        reader_sym: op_sym,
                    });
                }
                "AREF" | "BIT" | "SBIT" if p_items.len() > 3 => {
                    return Ok(PlacePlan::MultiAref {
                        arr_expr: p_items[1],
                        sub_exprs: p_items[2..].to_vec(),
                        reader_sym: op_sym,
                    });
                }
                "CHAR" | "SCHAR" if p_items.len() == 3 => {
                    return Ok(PlacePlan::Elem {
                        seq_expr: p_items[1],
                        idx_expr: p_items[2],
                        kind: 1,
                        reader_sym: op_sym,
                    });
                }
                "ELT" if p_items.len() == 3 => {
                    return Ok(PlacePlan::Elem {
                        seq_expr: p_items[1],
                        idx_expr: p_items[2],
                        kind: 2,
                        reader_sym: op_sym,
                    });
                }
                "NTH" if p_items.len() == 3 => {
                    return Ok(PlacePlan::Elem {
                        seq_expr: p_items[2],
                        idx_expr: p_items[1],
                        kind: 2,
                        reader_sym: op_sym,
                    });
                }
                "GETHASH" if p_items.len() == 3 || p_items.len() == 4 => {
                    return Ok(PlacePlan::Gethash {
                        key_expr: p_items[1],
                        ht_expr: p_items[2],
                        def_expr: p_items.get(3).copied(),
                    });
                }
                "SLOT-VALUE" if p_items.len() == 3 => {
                    return Ok(PlacePlan::SlotValue {
                        inst_expr: p_items[1],
                        slot_expr: p_items[2],
                        sv_sym: op_sym,
                    });
                }
                "SUBSEQ" if p_items.len() == 3 || p_items.len() == 4 => {
                    return Ok(PlacePlan::Subseq {
                        seq_expr: p_items[1],
                        start_expr: p_items[2],
                        end_expr: p_items.get(3).copied(),
                        reader_sym: op_sym,
                    });
                }
                "FILL-POINTER" if p_items.len() == 2 => {
                    return Ok(PlacePlan::FillPointer {
                        arr_expr: p_items[1],
                    });
                }
                "SYMBOL-VALUE" if p_items.len() == 2 => {
                    return Ok(PlacePlan::SymbolValue {
                        sym_expr: p_items[1],
                        reader_sym: op_sym,
                    });
                }
                _ => {}
            }
            if let Some(ops) = Self::parse_list_place(&op_name)
                && p_items.len() == 2
            {
                return Ok(PlacePlan::ListChain {
                    root_expr: p_items[1],
                    ops,
                    reader_sym: op_sym,
                });
            }
            if self.setf_functions.contains_key(&op_sym) {
                return Ok(PlacePlan::SetfFn {
                    fn_sym: op_sym,
                    args: p_items[1..].to_vec(),
                });
            }
            if let Some(&slot_sym) = self.accessor_slots.get(&op_sym)
                && p_items.len() == 2
            {
                return Ok(PlacePlan::SlotAcc {
                    inst_expr: p_items[1],
                    acc_sym: op_sym,
                    slot_sym,
                });
            }
            if op_name == "THE" && p_items.len() == 3 {
                cur = p_items[2];
                continue;
            }
            if self.heap.symbols.get(op_sym).is_macro {
                let (expanded, did) = self.macroexpand_1_step(cur, macro_env)?;
                if did {
                    cur = expanded;
                    continue;
                }
            }
            return Err(self.make_error(
                "COMPILE-BAILOUT",
                "Unsupported compound SETF place stays in Tier-0 AST",
                form,
            ));
        }
        Err(self.make_error(
            "COMPILE-BAILOUT",
            "Complex SETF place stays in Tier-0 AST",
            form,
        ))
    }

    fn emit_read_planned_place(
        &self,
        plan: &PlacePlan,
        sub_slots: &[u16],
        chunk: &mut BytecodeChunk,
        scope: &mut CompilerScope,
    ) {
        match plan {
            PlacePlan::Var(_) | PlacePlan::SetfExpander(_) => unreachable!(),
            PlacePlan::Car { is_car, .. } => {
                chunk.emit(Op::GetLocal(sub_slots[0]));
                chunk.emit(if *is_car { Op::Car } else { Op::Cdr });
            }
            PlacePlan::Elem {
                kind, reader_sym, ..
            } => {
                chunk.emit(Op::GetLocal(sub_slots[0]));
                chunk.emit(Op::GetLocal(sub_slots[1]));
                if *kind == 0 {
                    chunk.emit(Op::Aref);
                } else if *kind == 1 {
                    chunk.emit(Op::Schar);
                } else {
                    chunk.emit(Op::CallGlobal {
                        sym: *reader_sym,
                        argc: 2,
                    });
                }
            }
            PlacePlan::Gethash { def_expr, .. } => {
                for &slot in sub_slots {
                    chunk.emit(Op::GetLocal(slot));
                }
                chunk.emit(Op::Gethash(def_expr.is_some()));
            }
            PlacePlan::SlotAcc { acc_sym, .. } => {
                chunk.emit(Op::GetLocal(sub_slots[0]));
                if let Some(&(_cid, slot_idx, _)) = self.struct_accessors.get(acc_sym) {
                    chunk.emit(Op::InstanceSlotGet(slot_idx));
                } else {
                    chunk.emit(Op::CallGlobal {
                        sym: *acc_sym,
                        argc: 1,
                    });
                }
            }
            PlacePlan::SlotValue { sv_sym, .. } => {
                chunk.emit(Op::GetLocal(sub_slots[0]));
                chunk.emit(Op::GetLocal(sub_slots[1]));
                chunk.emit(Op::CallGlobal {
                    sym: *sv_sym,
                    argc: 2,
                });
            }
            PlacePlan::MultiAref { reader_sym, .. } | PlacePlan::Subseq { reader_sym, .. } => {
                for &slot in sub_slots {
                    chunk.emit(Op::GetLocal(slot));
                }
                chunk.emit(Op::CallGlobal {
                    sym: *reader_sym,
                    argc: sub_slots.len() as u8,
                });
            }
            PlacePlan::FillPointer { .. } => {
                chunk.emit(Op::GetLocal(sub_slots[0]));
                chunk.emit(Op::FillPointer);
            }
            PlacePlan::SymbolValue { reader_sym, .. } | PlacePlan::ListChain { reader_sym, .. } => {
                chunk.emit(Op::GetLocal(sub_slots[0]));
                chunk.emit(Op::CallGlobal {
                    sym: *reader_sym,
                    argc: 1,
                });
            }
            PlacePlan::SetfFn { fn_sym, .. } => {
                for &slot in sub_slots {
                    chunk.emit(Op::GetLocal(slot));
                }
                chunk.emit(Op::CallGlobal {
                    sym: *fn_sym,
                    argc: sub_slots.len() as u8,
                });
            }
        }
        scope.stack_depth += 1;
    }

    fn emit_write_planned_place(
        &self,
        plan: &PlacePlan,
        sub_slots: &[u16],
        val_slot: u16,
        chunk: &mut BytecodeChunk,
        scope: &mut CompilerScope,
    ) {
        match plan {
            PlacePlan::Var(sym) => {
                chunk.emit(Op::GetLocal(val_slot));
                scope.stack_depth += 1;
                let _ = self.emit_store_var(*sym, chunk, scope);
                return;
            }
            PlacePlan::SetfExpander(_) => unreachable!(),
            PlacePlan::Car { is_car, .. } => {
                chunk.emit(Op::GetLocal(sub_slots[0]));
                chunk.emit(Op::GetLocal(val_slot));
                chunk.emit(if *is_car { Op::SetCar } else { Op::SetCdr });
            }
            PlacePlan::Elem { kind, .. } => {
                chunk.emit(Op::GetLocal(sub_slots[0]));
                chunk.emit(Op::GetLocal(sub_slots[1]));
                chunk.emit(Op::GetLocal(val_slot));
                chunk.emit(Op::SetElem(*kind));
            }
            PlacePlan::MultiAref { .. } => {
                chunk.emit(Op::GetLocal(sub_slots[0]));
                for &slot in sub_slots {
                    chunk.emit(Op::GetLocal(slot));
                }
                let rmi_sym = self
                    .heap
                    .symbols
                    .find_package("COMMON-LISP")
                    .and_then(|pkg| self.heap.symbols.find_in(pkg, "ARRAY-ROW-MAJOR-INDEX"))
                    .expect("ARRAY-ROW-MAJOR-INDEX");
                chunk.emit(Op::CallGlobal {
                    sym: rmi_sym,
                    argc: sub_slots.len() as u8,
                });
                chunk.emit(Op::GetLocal(val_slot));
                chunk.emit(Op::SetElem(0));
            }
            PlacePlan::Gethash { .. } => {
                chunk.emit(Op::GetLocal(sub_slots[0]));
                chunk.emit(Op::GetLocal(sub_slots[1]));
                chunk.emit(Op::GetLocal(val_slot));
                chunk.emit(Op::SetGethash);
            }
            PlacePlan::SlotAcc {
                acc_sym, slot_sym, ..
            } => {
                chunk.emit(Op::GetLocal(sub_slots[0]));
                chunk.emit(Op::GetLocal(val_slot));
                if let Some(&(cid, slot_idx, false)) = self.struct_accessors.get(acc_sym) {
                    chunk.emit(Op::InstanceSlotSet {
                        cid: cid.0,
                        slot_idx,
                        slot_sym: *slot_sym,
                    });
                } else {
                    chunk.emit(Op::SlotSet(*slot_sym));
                }
            }
            PlacePlan::SlotValue { .. } => {
                chunk.emit(Op::GetLocal(sub_slots[0]));
                chunk.emit(Op::GetLocal(sub_slots[1]));
                chunk.emit(Op::GetLocal(val_slot));
                chunk.emit(Op::SetSlotDynamic);
            }
            PlacePlan::Subseq {
                seq_expr, end_expr, ..
            } => {
                chunk.emit(Op::GetLocal(sub_slots[0]));
                chunk.emit(Op::GetLocal(sub_slots[1]));
                if end_expr.is_some() {
                    chunk.emit(Op::GetLocal(sub_slots[2]));
                }
                chunk.emit(Op::GetLocal(val_slot));
                chunk.emit(Op::SetSubseq(end_expr.is_some()));
                // Stack now has `[new_val, updated_short_str_or_nil]`.
                chunk.emit(Op::Dup);
                let j_skip = chunk.emit(Op::JumpIfNil(0));
                if let Some(sr) = seq_expr.as_symbol_raw() {
                    let sym = SymbolId(sr);
                    scope.stack_depth += 2;
                    let _ = self.emit_store_var(sym, chunk, scope);
                    scope.stack_depth -= 2;
                }
                let skip_pc = chunk.code.len() as u32;
                chunk.code[j_skip] = Op::JumpIfNil(skip_pc);
                chunk.emit(Op::Pop);
            }
            PlacePlan::FillPointer { .. } => {
                chunk.emit(Op::GetLocal(sub_slots[0]));
                chunk.emit(Op::GetLocal(val_slot));
                chunk.emit(Op::SetFillPointer);
            }
            PlacePlan::SymbolValue { .. } => {
                chunk.emit(Op::GetLocal(sub_slots[0]));
                chunk.emit(Op::GetLocal(val_slot));
                chunk.emit(Op::SetSymbolValue);
            }
            PlacePlan::ListChain { ops, .. } => {
                chunk.emit(Op::GetLocal(sub_slots[0]));
                for &is_car in ops[1..].iter().rev() {
                    chunk.emit(if is_car { Op::Car } else { Op::Cdr });
                }
                chunk.emit(Op::GetLocal(val_slot));
                chunk.emit(if ops[0] { Op::SetCar } else { Op::SetCdr });
            }
            PlacePlan::SetfFn { fn_sym, args } => {
                chunk.emit(Op::GetLocal(val_slot));
                for &slot in sub_slots {
                    chunk.emit(Op::GetLocal(slot));
                }
                chunk.emit(Op::CallSetfFn {
                    sym: *fn_sym,
                    argc: args.len() as u8,
                });
            }
        }
        scope.stack_depth += 1;
    }

    fn eval_place_subforms(
        &mut self,
        plan: &PlacePlan,
        chunk: &mut BytecodeChunk,
        scope: &mut CompilerScope,
        macro_env: &mut LexicalEnv,
    ) -> Result<Vec<u16>, ControlSignal> {
        let mut sub_slots = Vec::new();
        match plan {
            PlacePlan::Var(_) | PlacePlan::SetfExpander(_) => {}
            PlacePlan::Car { sub_expr, .. } => {
                sub_slots.push(scope.stack_depth);
                self.compile_expr(*sub_expr, chunk, scope, macro_env)?;
            }
            PlacePlan::Elem {
                seq_expr, idx_expr, ..
            } => {
                sub_slots.push(scope.stack_depth);
                self.compile_expr(*seq_expr, chunk, scope, macro_env)?;
                sub_slots.push(scope.stack_depth);
                self.compile_expr(*idx_expr, chunk, scope, macro_env)?;
            }
            PlacePlan::MultiAref {
                arr_expr,
                sub_exprs,
                ..
            } => {
                sub_slots.push(scope.stack_depth);
                self.compile_expr(*arr_expr, chunk, scope, macro_env)?;
                for &se in sub_exprs {
                    sub_slots.push(scope.stack_depth);
                    self.compile_expr(se, chunk, scope, macro_env)?;
                }
            }
            PlacePlan::Gethash {
                key_expr,
                ht_expr,
                def_expr,
                ..
            } => {
                sub_slots.push(scope.stack_depth);
                self.compile_expr(*key_expr, chunk, scope, macro_env)?;
                sub_slots.push(scope.stack_depth);
                self.compile_expr(*ht_expr, chunk, scope, macro_env)?;
                if let Some(de) = def_expr {
                    sub_slots.push(scope.stack_depth);
                    self.compile_expr(*de, chunk, scope, macro_env)?;
                }
            }
            PlacePlan::SlotAcc { inst_expr, .. } => {
                sub_slots.push(scope.stack_depth);
                self.compile_expr(*inst_expr, chunk, scope, macro_env)?;
            }
            PlacePlan::SlotValue {
                inst_expr,
                slot_expr,
                ..
            } => {
                sub_slots.push(scope.stack_depth);
                self.compile_expr(*inst_expr, chunk, scope, macro_env)?;
                sub_slots.push(scope.stack_depth);
                self.compile_expr(*slot_expr, chunk, scope, macro_env)?;
            }
            PlacePlan::Subseq {
                seq_expr,
                start_expr,
                end_expr,
                ..
            } => {
                sub_slots.push(scope.stack_depth);
                self.compile_expr(*seq_expr, chunk, scope, macro_env)?;
                sub_slots.push(scope.stack_depth);
                self.compile_expr(*start_expr, chunk, scope, macro_env)?;
                if let Some(ee) = end_expr {
                    sub_slots.push(scope.stack_depth);
                    self.compile_expr(*ee, chunk, scope, macro_env)?;
                }
            }
            PlacePlan::FillPointer { arr_expr, .. } => {
                sub_slots.push(scope.stack_depth);
                self.compile_expr(*arr_expr, chunk, scope, macro_env)?;
            }
            PlacePlan::SymbolValue { sym_expr, .. } => {
                sub_slots.push(scope.stack_depth);
                self.compile_expr(*sym_expr, chunk, scope, macro_env)?;
            }
            PlacePlan::ListChain { root_expr, .. } => {
                sub_slots.push(scope.stack_depth);
                self.compile_expr(*root_expr, chunk, scope, macro_env)?;
            }
            PlacePlan::SetfFn { args, .. } => {
                for &arg in args {
                    sub_slots.push(scope.stack_depth);
                    self.compile_expr(arg, chunk, scope, macro_env)?;
                }
            }
        }
        Ok(sub_slots)
    }

    fn compile_rmw_or_set(
        &mut self,
        place: Value,
        op: RmwOp,
        chunk: &mut BytecodeChunk,
        scope: &mut CompilerScope,
        macro_env: &mut LexicalEnv,
        form: Value,
    ) -> Result<(), ControlSignal> {
        let plan = self.plan_place(place, scope, macro_env, form)?;
        if let PlacePlan::Var(target_sym) = plan {
            match op {
                RmwOp::Set(val_expr) => {
                    let start_pc = chunk.code.len();
                    self.compile_expr(val_expr, chunk, scope, macro_env)?;
                    self.check_static_assign_type(target_sym, scope, chunk, start_pc);
                    self.emit_store_var(target_sym, chunk, scope)?;
                }
                RmwOp::Add(delta_opt) => {
                    self.emit_delta_or_one(delta_opt, chunk, scope, macro_env)?;
                    self.emit_load_var(target_sym, chunk, scope)?;
                    chunk.emit(Op::Add2);
                    scope.stack_depth -= 1;
                    self.emit_store_var(target_sym, chunk, scope)?;
                }
                RmwOp::Sub(delta_opt) => {
                    let delta_slot = scope.stack_depth;
                    self.emit_delta_or_one(delta_opt, chunk, scope, macro_env)?;
                    self.emit_load_var(target_sym, chunk, scope)?;
                    chunk.emit(Op::GetLocal(delta_slot));
                    scope.stack_depth += 1;
                    chunk.emit(Op::Sub2);
                    scope.stack_depth -= 1;
                    chunk.emit(Op::PopSetLocal(delta_slot));
                    scope.stack_depth -= 1;
                    self.emit_store_var(target_sym, chunk, scope)?;
                }
                RmwOp::Push(item_expr) => {
                    self.compile_expr(item_expr, chunk, scope, macro_env)?;
                    self.emit_load_var(target_sym, chunk, scope)?;
                    chunk.emit(Op::Cons);
                    scope.stack_depth -= 1;
                    self.emit_store_var(target_sym, chunk, scope)?;
                }
                RmwOp::Pop => {
                    self.emit_load_var(target_sym, chunk, scope)?;
                    chunk.emit(Op::Dup);
                    chunk.emit(Op::Cdr);
                    self.emit_store_var(target_sym, chunk, scope)?;
                    chunk.emit(Op::Pop);
                    chunk.emit(Op::Car);
                }
            }
            return Ok(());
        }
        if let PlacePlan::SetfExpander(exp_place) = plan {
            let (dummies, vals, store_vars, writer, reader) =
                self.get_setf_expansion_parts(exp_place, macro_env)?;
            if store_vars.len() != 1 {
                return Err(self.make_error(
                    "COMPILE-BAILOUT",
                    "Multi-store SETF expander stays in Tier-0 AST",
                    form,
                ));
            }
            let mut bindings = Vec::with_capacity(dummies.len() + 1);
            for (&d, &v) in dummies.iter().zip(&vals) {
                bindings.push(self.heap.list(&[d, v]));
            }
            let new_expr = match op {
                RmwOp::Set(val_expr) => val_expr,
                RmwOp::Add(d) => {
                    let plus = self.heap.symbols.intern_cl("+");
                    let delta = d.unwrap_or(Value::from_fixnum(1));
                    self.heap.list(&[plus, reader, delta])
                }
                RmwOp::Sub(d) => {
                    let minus = self.heap.symbols.intern_cl("-");
                    let delta = d.unwrap_or(Value::from_fixnum(1));
                    self.heap.list(&[minus, reader, delta])
                }
                RmwOp::Push(item_expr) => {
                    let cons = self.heap.symbols.intern_cl("CONS");
                    self.heap.list(&[cons, item_expr, reader])
                }
                RmwOp::Pop => {
                    let g_old = self.gensym_val("OLD");
                    let cdr = self.heap.symbols.intern_cl("CDR");
                    let car = self.heap.symbols.intern_cl("CAR");
                    let prog1 = self.heap.symbols.intern_cl("PROG1");
                    let let_star = self.heap.symbols.intern_cl("LET*");
                    bindings.push(self.heap.list(&[g_old, reader]));
                    let cdr_old = self.heap.list(&[cdr, g_old]);
                    bindings.push(self.heap.list(&[store_vars[0], cdr_old]));
                    let bind_list = self.heap.list(&bindings);
                    let ret_car = self.heap.list(&[car, g_old]);
                    let prog1_form = self.heap.list(&[prog1, ret_car, writer]);
                    let expanded = self.heap.list(&[let_star, bind_list, prog1_form]);
                    return self.compile_expr(expanded, chunk, scope, macro_env);
                }
            };
            bindings.push(self.heap.list(&[store_vars[0], new_expr]));
            let bind_list = self.heap.list(&bindings);
            let let_star = self.heap.symbols.intern_cl("LET*");
            let expanded = self.heap.list(&[let_star, bind_list, writer]);
            return self.compile_expr(expanded, chunk, scope, macro_env);
        }

        let base_depth = scope.stack_depth;
        let sub_slots = self.eval_place_subforms(&plan, chunk, scope, macro_env)?;

        match op {
            RmwOp::Set(val_expr) => {
                self.compile_expr(val_expr, chunk, scope, macro_env)?;
                match &plan {
                    PlacePlan::Elem { kind, .. } if sub_slots.len() == 2 => {
                        chunk.emit(Op::SetElem(*kind));
                        scope.stack_depth = base_depth + 1;
                    }
                    PlacePlan::Gethash { .. } if sub_slots.len() == 2 => {
                        chunk.emit(Op::SetGethash);
                        scope.stack_depth = base_depth + 1;
                    }
                    PlacePlan::Car { is_car, .. } if sub_slots.len() == 1 => {
                        chunk.emit(if *is_car { Op::SetCar } else { Op::SetCdr });
                        scope.stack_depth = base_depth + 1;
                    }
                    PlacePlan::SlotValue { .. } if sub_slots.len() == 2 => {
                        chunk.emit(Op::SetSlotDynamic);
                        scope.stack_depth = base_depth + 1;
                    }
                    _ => {
                        let val_slot = scope.stack_depth - 1;
                        self.emit_write_planned_place(&plan, &sub_slots, val_slot, chunk, scope);
                        chunk.emit(Op::TrimLocals(base_depth));
                        scope.stack_depth = base_depth + 1;
                    }
                }
            }
            RmwOp::Add(delta_opt) => {
                self.emit_read_planned_place(&plan, &sub_slots, chunk, scope);
                self.emit_delta_or_one(delta_opt, chunk, scope, macro_env)?;
                chunk.emit(Op::Add2);
                scope.stack_depth -= 1;
                let val_slot = scope.stack_depth - 1;
                self.emit_write_planned_place(&plan, &sub_slots, val_slot, chunk, scope);
                chunk.emit(Op::TrimLocals(base_depth));
                scope.stack_depth = base_depth + 1;
            }
            RmwOp::Sub(delta_opt) => {
                self.emit_read_planned_place(&plan, &sub_slots, chunk, scope);
                self.emit_delta_or_one(delta_opt, chunk, scope, macro_env)?;
                chunk.emit(Op::Sub2);
                scope.stack_depth -= 1;
                let val_slot = scope.stack_depth - 1;
                self.emit_write_planned_place(&plan, &sub_slots, val_slot, chunk, scope);
                chunk.emit(Op::TrimLocals(base_depth));
                scope.stack_depth = base_depth + 1;
            }
            RmwOp::Push(item_expr) => {
                self.compile_expr(item_expr, chunk, scope, macro_env)?;
                self.emit_read_planned_place(&plan, &sub_slots, chunk, scope);
                chunk.emit(Op::Cons);
                scope.stack_depth -= 1;
                let val_slot = scope.stack_depth - 1;
                self.emit_write_planned_place(&plan, &sub_slots, val_slot, chunk, scope);
                chunk.emit(Op::TrimLocals(base_depth));
                scope.stack_depth = base_depth + 1;
            }
            RmwOp::Pop => {
                let old_slot = scope.stack_depth;
                self.emit_read_planned_place(&plan, &sub_slots, chunk, scope);
                chunk.emit(Op::Dup);
                chunk.emit(Op::Cdr);
                scope.stack_depth += 1;
                let tail_slot = scope.stack_depth - 1;
                self.emit_write_planned_place(&plan, &sub_slots, tail_slot, chunk, scope);
                chunk.emit(Op::Pop);
                scope.stack_depth -= 1;
                chunk.emit(Op::GetLocal(old_slot));
                chunk.emit(Op::Car);
                scope.stack_depth += 1;
                chunk.emit(Op::TrimLocals(base_depth));
                scope.stack_depth = base_depth + 1;
            }
        }
        Ok(())
    }

    fn emit_delta_or_one(
        &mut self,
        delta_opt: Option<Value>,
        chunk: &mut BytecodeChunk,
        scope: &mut CompilerScope,
        macro_env: &mut LexicalEnv,
    ) -> Result<(), ControlSignal> {
        if let Some(delta_expr) = delta_opt {
            self.compile_expr(delta_expr, chunk, scope, macro_env)
        } else {
            let one = chunk.add_const(Value::from_fixnum(1));
            chunk.emit(Op::Const(one));
            scope.stack_depth += 1;
            Ok(())
        }
    }

    fn emit_unwind_dynamic(dyn_before: u16, dyn_target: u16, chunk: &mut BytecodeChunk) {
        if dyn_before > dyn_target {
            chunk.emit(Op::UnbindDynamic(dyn_before - dyn_target));
        }
    }

    fn compile_lambda_form(
        &mut self,
        lambda_form: Value,
        chunk: &mut BytecodeChunk,
        scope: &mut CompilerScope,
        macro_env: &mut LexicalEnv,
    ) -> Result<(), ControlSignal> {
        let tail = self.heap.cdr(lambda_form).unwrap_or(Value::NIL);
        let items = self
            .heap
            .list_to_vec(tail)
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, lambda_form))?;
        if items.is_empty() {
            return Err(self.make_error("COMPILE-BAILOUT", "Malformed lambda", lambda_form));
        }
        let params = self.parse_lambda_list(items[0], false)?;
        let cap_env = scope.captured_env_vars.clone();
        let compiled = self.compile_lambda_chunk(
            None,
            &params,
            &items[1..],
            macro_env,
            Some(scope),
            &cap_env,
            &[],
            false,
        )?;
        Self::emit_compiled_lambda(compiled, None, chunk, scope);
        Ok(())
    }

    #[inline(never)]
    fn compile_unary_op(
        &mut self,
        arg: Value,
        op: Op,
        chunk: &mut BytecodeChunk,
        scope: &mut CompilerScope,
        macro_env: &mut LexicalEnv,
    ) -> Result<(), ControlSignal> {
        self.compile_expr(arg, chunk, scope, macro_env)?;
        chunk.emit(op);
        Ok(())
    }

    #[inline(never)]
    fn compile_binary_op(
        &mut self,
        arg0: Value,
        arg1: Value,
        op: Op,
        chunk: &mut BytecodeChunk,
        scope: &mut CompilerScope,
        macro_env: &mut LexicalEnv,
    ) -> Result<(), ControlSignal> {
        self.compile_expr(arg0, chunk, scope, macro_env)?;
        self.compile_expr(arg1, chunk, scope, macro_env)?;
        chunk.emit(op);
        scope.stack_depth -= 1;
        Ok(())
    }

    #[inline(never)]
    fn compile_concat_str(
        &mut self,
        args: &[Value],
        chunk: &mut BytecodeChunk,
        scope: &mut CompilerScope,
        macro_env: &mut LexicalEnv,
    ) -> Result<(), ControlSignal> {
        if args.is_empty() {
            chunk.emit(Op::ConcatStr(0));
            scope.stack_depth += 1;
            return Ok(());
        }
        let mut folded: Vec<Value> = Vec::with_capacity(args.len());
        let mut lit_run = String::new();
        let mut in_run = false;
        for &arg in args {
            if let Some(s) = self.heap.get_str(arg) {
                lit_run.push_str(&s);
                in_run = true;
            } else {
                if in_run {
                    folded.push(self.heap.alloc_str(&lit_run));
                    lit_run.clear();
                    in_run = false;
                }
                folded.push(arg);
            }
        }
        if in_run {
            folded.push(self.heap.alloc_str(&lit_run));
        }
        if folded.len() == 1 && self.heap.is_str(folded[0]) {
            let c = chunk.add_const(folded[0]);
            chunk.emit(Op::Const(c));
            chunk.emit(Op::ConcatStr(1));
            scope.stack_depth += 1;
        } else {
            let n = folded.len();
            for arg in folded {
                self.compile_expr(arg, chunk, scope, macro_env)?;
            }
            chunk.emit(Op::ConcatStr(n as u8));
            scope.stack_depth -= n as u16 - 1;
        }
        Ok(())
    }

    #[inline(never)]
    fn try_compile_collection_op(
        &mut self,
        compile_op: CompileOp,
        items: &[Value],
        chunk: &mut BytecodeChunk,
        scope: &mut CompilerScope,
        macro_env: &mut LexicalEnv,
    ) -> Result<bool, ControlSignal> {
        match compile_op {
            CompileOp::Position if items.len() == 3 => {
                self.compile_expr(items[1], chunk, scope, macro_env)?;
                self.compile_expr(items[2], chunk, scope, macro_env)?;
                chunk.emit(Op::Position2);
                scope.stack_depth -= 1;
                Ok(true)
            }
            CompileOp::VectorPush if items.len() == 3 => {
                self.compile_expr(items[1], chunk, scope, macro_env)?;
                self.compile_expr(items[2], chunk, scope, macro_env)?;
                chunk.emit(Op::VectorPush2);
                scope.stack_depth -= 1;
                Ok(true)
            }
            CompileOp::VectorPushExtend if matches!(items.len(), 3 | 4) => {
                for &arg in &items[1..] {
                    self.compile_expr(arg, chunk, scope, macro_env)?;
                }
                let has_ext = items.len() == 4;
                chunk.emit(Op::VectorPushExtend(has_ext));
                scope.stack_depth -= if has_ext { 2 } else { 1 };
                Ok(true)
            }
            CompileOp::Gethash if matches!(items.len(), 3 | 4) => {
                for &arg in &items[1..] {
                    self.compile_expr(arg, chunk, scope, macro_env)?;
                }
                let has_default = items.len() == 4;
                chunk.emit(Op::Gethash(has_default));
                scope.stack_depth -= if has_default { 2 } else { 1 };
                Ok(true)
            }
            CompileOp::Values if (2..=17).contains(&items.len()) => {
                let argc = (items.len() - 1) as u8;
                for &arg in &items[1..] {
                    self.compile_expr(arg, chunk, scope, macro_env)?;
                }
                chunk.emit(Op::Values(argc));
                scope.stack_depth -= u16::from(argc) - 1;
                Ok(true)
            }
            CompileOp::ConcatStr
                if items.len() >= 2
                    && items.len() <= 18
                    && self
                        .quoted_const_arg(items[1])
                        .is_some_and(|spec| self.is_string_type_spec(spec)) =>
            {
                self.compile_concat_str(&items[2..], chunk, scope, macro_env)?;
                Ok(true)
            }
            CompileOp::Subseq if matches!(items.len(), 3 | 4) => {
                self.compile_subseq(&items[1..], chunk, scope, macro_env)?;
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    #[inline(never)]
    fn compile_subseq(
        &mut self,
        args: &[Value],
        chunk: &mut BytecodeChunk,
        scope: &mut CompilerScope,
        macro_env: &mut LexicalEnv,
    ) -> Result<(), ControlSignal> {
        let has_end = args.len() == 3;
        self.compile_expr(args[0], chunk, scope, macro_env)?;
        self.compile_expr(args[1], chunk, scope, macro_env)?;
        if has_end {
            self.compile_expr(args[2], chunk, scope, macro_env)?;
        }
        chunk.emit(Op::Subseq(has_end));
        scope.stack_depth -= if has_end { 2 } else { 1 };
        Ok(())
    }

    fn compile_expr(
        &mut self,
        raw_form: Value,
        chunk: &mut BytecodeChunk,
        scope: &mut CompilerScope,
        macro_env: &mut LexicalEnv,
    ) -> Result<(), ControlSignal> {
        let span_opt = self
            .source_table
            .span_of(raw_form)
            .or_else(|| scope.span_stack.last().copied());
        if let Some(sp) = span_opt {
            scope.span_stack.push(sp);
            DebugInfo::record_pc_span(&mut scope.debug_pc_spans, chunk.code.len() as u32, sp);
        }
        if let Some(cid) = raw_form.as_cons()
            && let Some(h_raw) = self.heap.conses.car(cid).as_symbol_raw()
        {
            let h_sym = SymbolId(h_raw);
            let entry = self.heap.symbols.get(h_sym);
            if (entry.is_macro && entry.function != Value::UNBOUND)
                || (entry.package == self.heap.symbols.cl_pkg
                    && self.heap.symbols.name(h_sym) == "LOOP"
                    && scope.resolve_local_fn(h_sym).is_none())
            {
                scope.debug_macros.push(h_sym);
            }
        }
        let res = self.compile_expr_inner(raw_form, chunk, scope, macro_env);
        if span_opt.is_some() {
            scope.span_stack.pop();
            if let Some(&parent_sp) = scope.span_stack.last() {
                DebugInfo::record_pc_span(
                    &mut scope.debug_pc_spans,
                    chunk.code.len() as u32,
                    parent_sp,
                );
            }
        }
        res
    }

    /// Match `(or (char= x #\c1) (char= x #\c2) ...)` where `x` is the same
    /// symbol in every clause and every char codepoint fits in a positive
    /// 61-bit fixnum bitmask (`0..60`). Returns `(x_sym_val, mask)`.
    fn match_or_char_eq_bitmask(
        &self,
        args: &[Value],
        scope: &CompilerScope,
    ) -> Option<(Value, i64)> {
        if args.len() < 2 {
            return None;
        }
        let mut target_sym: Option<Value> = None;
        let mut mask: i64 = 0;
        for &arg in args {
            let cid = arg.as_cons()?;
            let head = self.heap.conses.car(cid);
            let head_raw = head.as_symbol_raw()?;
            let head_sym = SymbolId(head_raw);
            if self.heap.symbols.name(head_sym) != "CHAR="
                || scope.resolve_local_fn(head_sym).is_some()
                || scope.self_fn_sym == Some(head_sym)
                || scope.has_outer_local_fn(head_sym)
            {
                return None;
            }
            let r1 = self.heap.conses.cdr(cid).as_cons()?;
            let a = self.heap.conses.car(r1);
            let r2 = self.heap.conses.cdr(r1).as_cons()?;
            let b = self.heap.conses.car(r2);
            if !self.heap.conses.cdr(r2).is_nil() {
                return None;
            }
            let (sym_val, ch) = if let Some(c) = b.as_char() {
                (a, c)
            } else {
                let c = a.as_char()?;
                (b, c)
            };
            sym_val.as_symbol_raw()?;
            let code = ch as u32;
            if code >= 60 {
                return None;
            }
            match target_sym {
                None => target_sym = Some(sym_val),
                Some(prev) if prev == sym_val => {}
                Some(_) => return None,
            }
            mask |= 1i64 << code;
        }
        Some((target_sym?, mask))
    }

    fn compile_expr_inner(
        &mut self,
        raw_form: Value,
        chunk: &mut BytecodeChunk,
        scope: &mut CompilerScope,
        macro_env: &mut LexicalEnv,
    ) -> Result<(), ControlSignal> {
        // Respect lexical variable shadowing over outer `symbol-macrolet` bindings.
        let mut form = if let Some(sr) = raw_form.as_symbol_raw()
            && scope
                .resolve_or_capture(SymbolId(sr), false)
                .ok()
                .flatten()
                .is_some()
        {
            raw_form
        } else {
            self.macroexpand(raw_form, macro_env)?
        };
        for _ in 0..64 {
            let Some(cid) = form.as_cons() else {
                break;
            };
            let head = self.heap.conses.car(cid);
            let Some(h_raw) = head.as_symbol_raw() else {
                break;
            };
            let h_sym = SymbolId(h_raw);
            if scope.resolve_local_fn(h_sym).is_some()
                || scope.is_notinline(h_sym)
                || self.inline_hints.get(&h_sym) == Some(&false)
            {
                break;
            }
            let Some(&cm_fn) = self.compiler_macros.get(&(false, h_sym)) else {
                break;
            };
            let next = self.apply_function(cm_fn, &[form, Value::NIL], macro_env)?;
            if next == form {
                break;
            }
            form = self.macroexpand(next, macro_env)?;
        }
        if form != raw_form
            && let Some(exp_sp) = self.source_table.span_of(form)
        {
            scope.span_stack.push(exp_sp);
            DebugInfo::record_pc_span(&mut scope.debug_pc_spans, chunk.code.len() as u32, exp_sp);
            let res = self.compile_expr_expanded(form, chunk, scope, macro_env);
            scope.span_stack.pop();
            return res;
        }
        self.compile_expr_expanded(form, chunk, scope, macro_env)
    }

    fn compile_expr_expanded(
        &mut self,
        form: Value,
        chunk: &mut BytecodeChunk,
        scope: &mut CompilerScope,
        macro_env: &mut LexicalEnv,
    ) -> Result<(), ControlSignal> {

        match form.tag() {
            Tag::Fixnum
            | Tag::Char
            | Tag::SingleFloat
            | Tag::ShortStr
            | Tag::Vector
            | Tag::Function
            | Tag::Instance
            | Tag::HeapNumber => {
                let c = chunk.add_const(form);
                chunk.emit(Op::Const(c));
                scope.stack_depth += 1;
                Ok(())
            }
            Tag::Symbol => {
                let sym = SymbolId(form.as_symbol_raw().unwrap());
                if let Some(sm) = macro_env.lookup_symbol_macro(sym) {
                    return self.compile_expr(sm, chunk, scope, macro_env);
                }
                if sym.0 == 0 {
                    chunk.emit(Op::Nil);
                    scope.stack_depth += 1;
                } else if sym.0 == 1 {
                    chunk.emit(Op::True);
                    scope.stack_depth += 1;
                } else if self.heap.symbols.get(sym).is_constant {
                    let v = self.heap.symbols.val(sym);
                    let c = chunk.add_const(v);
                    chunk.emit(Op::Const(c));
                    scope.stack_depth += 1;
                } else {
                    self.emit_load_var(sym, chunk, scope)?;
                }
                Ok(())
            }
            Tag::Cons => {
                let items = self
                    .heap
                    .list_to_vec(form)
                    .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
                if items.is_empty() {
                    chunk.emit(Op::Nil);
                    scope.stack_depth += 1;
                    return Ok(());
                }
                let Some(head_raw) = items[0].as_symbol_raw() else {
                    if let Some(cid) = items[0].as_cons()
                        && let Some(ls) = self.heap.conses.car(cid).as_symbol_raw()
                        && self.heap.symbols.name(SymbolId(ls)) == "LAMBDA"
                    {
                        let base_depth = scope.stack_depth;
                        self.compile_lambda_form(items[0], chunk, scope, macro_env)?;
                        for &arg in &items[1..] {
                            self.compile_expr(arg, chunk, scope, macro_env)?;
                        }
                        chunk.emit(Op::CallIndirect((items.len() - 1) as u8));
                        scope.stack_depth = base_depth + 1;
                        return Ok(());
                    }
                    return Err(self.make_error(
                        "COMPILE-BAILOUT",
                        "Non-symbol call head stays in Tier-0 AST",
                        form,
                    ));
                };
                let sym = SymbolId(head_raw);
                let mut compile_op = classify_compile_op(self.heap.symbols.name(sym));
                let local_fn_shadowed = scope.resolve_local_fn(sym).is_some()
                    || scope.self_fn_sym == Some(sym)
                    || scope.has_outer_local_fn(sym);
                if !local_fn_shadowed
                    && self.heap.symbols.name(sym) == "NTH"
                    && items.len() == 3
                    && let Some(idx) = items[1].as_fixnum()
                    && (0..=i64::from(u16::MAX)).contains(&idx)
                    && let Ok(mvl_items) = self.heap.list_to_vec(items[2])
                    && mvl_items.len() == 2
                    && let Some(mvl_raw) = mvl_items[0].as_symbol_raw()
                    && self.heap.symbols.name(SymbolId(mvl_raw)) == "MULTIPLE-VALUE-LIST"
                    && scope.resolve_local_fn(SymbolId(mvl_raw)).is_none()
                    && scope.self_fn_sym != Some(SymbolId(mvl_raw))
                    && !scope.has_outer_local_fn(SymbolId(mvl_raw))
                {
                    let mv_form = mvl_items[1];
                    let base_depth = scope.stack_depth;
                    let single_val = is_obviously_single_value(mv_form, &self.heap);
                    if !single_val {
                        chunk.emit(Op::ClearMV);
                    }
                    self.compile_expr(mv_form, chunk, scope, macro_env)?;
                    if idx == 0 {
                        chunk.emit(Op::ClearMV);
                    } else {
                        if single_val {
                            chunk.emit(Op::ClearMV);
                        }
                        chunk.emit(Op::NthValueConst(idx as u16));
                    }
                    scope.stack_depth = base_depth + 1;
                    return Ok(());
                }
                if !local_fn_shadowed && items.len() == 3 {
                    match self.heap.symbols.name(sym) {
                        "RUCL-SLOT-REF" => {
                            if let Some(slot_idx) = items[2]
                                .as_fixnum()
                                .filter(|&n| (0..=i64::from(u16::MAX)).contains(&n))
                            {
                                let base_depth = scope.stack_depth;
                                self.compile_expr(items[1], chunk, scope, macro_env)?;
                                chunk.emit(Op::InstanceSlotGet(slot_idx as u16));
                                scope.stack_depth = base_depth + 1;
                                return Ok(());
                            }
                        }
                        "RUCL-INSTANCE-OF-P" => {
                            if let Some(cid) = items[2]
                                .as_fixnum()
                                .filter(|&n| (0..=0x00FF_FFFF).contains(&n))
                            {
                                let base_depth = scope.stack_depth;
                                self.compile_expr(items[1], chunk, scope, macro_env)?;
                                chunk.emit(Op::InstanceOfP(cid as u32));
                                scope.stack_depth = base_depth + 1;
                                return Ok(());
                            }
                        }
                        _ => {}
                    }
                }
                if local_fn_shadowed
                    && matches!(
                        compile_op,
                        CompileOp::Add
                            | CompileOp::Sub
                            | CompileOp::Mul
                            | CompileOp::Div
                            | CompileOp::Inc1
                            | CompileOp::Dec1
                            | CompileOp::NumEq
                            | CompileOp::NumNe
                            | CompileOp::Lt
                            | CompileOp::Gt
                            | CompileOp::Le
                            | CompileOp::Ge
                            | CompileOp::Eq
                            | CompileOp::Eql
                            | CompileOp::Member
                            | CompileOp::Typep
                            | CompileOp::Not
                            | CompileOp::Cons
                            | CompileOp::List
                            | CompileOp::Car
                            | CompileOp::Cdr
                            | CompileOp::Consp
                            | CompileOp::Listp
                            | CompileOp::Aref
                            | CompileOp::Nth
                            | CompileOp::Last
                            | CompileOp::Assoc
                            | CompileOp::Length
                            | CompileOp::Schar
                            | CompileOp::CharCode
                            | CompileOp::CodeChar
                            | CompileOp::CharEq
                            | CompileOp::CharNe
                            | CompileOp::CharCmp(_)
                            | CompileOp::StrEq
                            | CompileOp::CharCase { .. }
                            | CompileOp::CharPred(_)
                            | CompileOp::Position
                            | CompileOp::FillPointer
                            | CompileOp::VectorPush
                            | CompileOp::VectorPushExtend
                            | CompileOp::Gethash
                            | CompileOp::Values
                            | CompileOp::ConcatStr
                            | CompileOp::Subseq
                            | CompileOp::Nreverse
                            | CompileOp::Reverse
                            | CompileOp::CopyList
                            | CompileOp::Ash
                            | CompileOp::Logand
                            | CompileOp::Logior
                            | CompileOp::Logxor
                            | CompileOp::Logbitp
                            | CompileOp::Mod
                            | CompileOp::Rem
                            | CompileOp::Truncate
                            | CompileOp::Floor
                            | CompileOp::Abs
                            | CompileOp::Lognot
                            | CompileOp::Atom
                            | CompileOp::Symbolp
                            | CompileOp::Integerp
                            | CompileOp::Zerop
                            | CompileOp::Minusp
                            | CompileOp::Plusp
                            | CompileOp::Evenp
                            | CompileOp::Oddp
                            | CompileOp::Reduce
                            | CompileOp::ListHof(_)
                    )
                {
                    compile_op = CompileOp::Call;
                }
                if matches!(compile_op, CompileOp::List)
                    && (items.len() > 5
                        || self.heap.symbols.get(sym).package != self.heap.symbols.cl_pkg)
                {
                    compile_op = CompileOp::Call;
                }
                if matches!(compile_op, CompileOp::ListHof(_))
                    && (items.len() != 3
                        || self.heap.symbols.get(sym).package != self.heap.symbols.cl_pkg)
                {
                    compile_op = CompileOp::Call;
                }
                if matches!(compile_op, CompileOp::Reduce)
                    && (self.heap.symbols.get(sym).package != self.heap.symbols.cl_pkg
                        || !(items.len() == 3
                            || (items.len() == 5
                                && items[3].as_symbol_raw().is_some_and(|s| {
                                    self.heap.symbols.name(SymbolId(s)) == "INITIAL-VALUE"
                                }))))
                {
                    compile_op = CompileOp::Call;
                }
                if !local_fn_shadowed
                    && Self::is_pure_const_fold_fn(self.heap.symbols.name(sym))
                    && let Some(const_val) = self.try_eval_pure_const(form, scope, macro_env, 0)
                {
                    let c = chunk.add_const(const_val);
                    chunk.emit(Op::Const(c));
                    scope.stack_depth += 1;
                    return Ok(());
                }

                if !local_fn_shadowed && items.len() == 2 && matches!(compile_op, CompileOp::Call) {
                    if let Some(&(_cid, slot_idx, _)) = self.struct_accessors.get(&sym) {
                        self.compile_expr(items[1], chunk, scope, macro_env)?;
                        chunk.emit(Op::InstanceSlotGet(slot_idx));
                        return Ok(());
                    }
                    if let Some(&cid) = self.struct_predicates.get(&sym) {
                        self.compile_expr(items[1], chunk, scope, macro_env)?;
                        chunk.emit(Op::InstanceOfP(cid));
                        return Ok(());
                    }
                }

                match compile_op {
                    CompileOp::Quote => {
                        let c = chunk.add_const(items.get(1).copied().unwrap_or(Value::NIL));
                        chunk.emit(Op::Const(c));
                        scope.stack_depth += 1;
                    }
                    CompileOp::ListHof(hof_kind) => {
                        self.compile_list_hof(
                            hof_kind, sym, items[1], items[2], chunk, scope, macro_env,
                        )?;
                    }
                    CompileOp::Progn => {
                        self.compile_sequence(&items[1..], chunk, scope, macro_env)?;
                    }
                    CompileOp::Declare => {
                        let _ = self.check_elidable_declare(form)?;
                        chunk.emit(Op::Nil);
                        scope.stack_depth += 1;
                    }
                    CompileOp::The => {
                        if items.len() < 3 {
                            chunk.emit(Op::Nil);
                            scope.stack_depth += 1;
                        } else {
                            let start_pc = chunk.code.len();
                            self.compile_expr(items[2], chunk, scope, macro_env)?;
                            self.check_static_the_type(items[1], chunk, start_pc);
                        }
                    }
                    CompileOp::Case { exhaustive } => {
                        self.compile_case(&items, exhaustive, chunk, scope, macro_env, form)?;
                    }
                    CompileOp::If => {
                        let base_depth = scope.stack_depth;
                        self.compile_expr(items[1], chunk, scope, macro_env)?;
                        let jmp_else = chunk.emit(Op::JumpIfNil(0));
                        scope.stack_depth = base_depth;
                        self.compile_expr(items[2], chunk, scope, macro_env)?;
                        let jmp_end = chunk.emit(Op::Jump(0));
                        let else_pc = chunk.code.len() as u32;
                        chunk.code[jmp_else] = Op::JumpIfNil(else_pc);
                        scope.stack_depth = base_depth;
                        if let Some(&else_form) = items.get(3) {
                            self.compile_expr(else_form, chunk, scope, macro_env)?;
                        } else {
                            chunk.emit(Op::Nil);
                            scope.stack_depth += 1;
                        }
                        let end_pc = chunk.code.len() as u32;
                        chunk.code[jmp_end] = Op::Jump(end_pc);
                    }
                    CompileOp::When => {
                        if items.len() < 2 {
                            chunk.emit(Op::Nil);
                            scope.stack_depth += 1;
                        } else {
                            let base_depth = scope.stack_depth;
                            self.compile_expr(items[1], chunk, scope, macro_env)?;
                            let jmp_else = chunk.emit(Op::JumpIfNil(0));
                            scope.stack_depth = base_depth;
                            self.compile_sequence(&items[2..], chunk, scope, macro_env)?;
                            let jmp_end = chunk.emit(Op::Jump(0));
                            let else_pc = chunk.code.len() as u32;
                            chunk.code[jmp_else] = Op::JumpIfNil(else_pc);
                            chunk.emit(Op::Nil);
                            let end_pc = chunk.code.len() as u32;
                            chunk.code[jmp_end] = Op::Jump(end_pc);
                            scope.stack_depth = base_depth + 1;
                        }
                    }
                    CompileOp::Unless => {
                        if items.len() < 2 {
                            chunk.emit(Op::Nil);
                            scope.stack_depth += 1;
                        } else {
                            let base_depth = scope.stack_depth;
                            self.compile_expr(items[1], chunk, scope, macro_env)?;
                            let jmp_skip = chunk.emit(Op::JumpIfTruthy(0));
                            scope.stack_depth = base_depth;
                            self.compile_sequence(&items[2..], chunk, scope, macro_env)?;
                            let jmp_end = chunk.emit(Op::Jump(0));
                            let skip_pc = chunk.code.len() as u32;
                            chunk.code[jmp_skip] = Op::JumpIfTruthy(skip_pc);
                            chunk.emit(Op::Nil);
                            let end_pc = chunk.code.len() as u32;
                            chunk.code[jmp_end] = Op::Jump(end_pc);
                            scope.stack_depth = base_depth + 1;
                        }
                    }
                    CompileOp::Cond => {
                        let base_depth = scope.stack_depth;
                        let mut end_jumps = Vec::new();
                        let mut clear_jumps = Vec::new();
                        for &clause in &items[1..] {
                            let parts = self
                                .heap
                                .list_to_vec(clause)
                                .map_err(|m| self.make_error("PROGRAM-ERROR", &m, clause))?;
                            if parts.is_empty() {
                                continue;
                            }
                            scope.stack_depth = base_depth;
                            self.compile_expr(parts[0], chunk, scope, macro_env)?;
                            if parts.len() == 1 {
                                chunk.emit(Op::Dup);
                                clear_jumps.push(chunk.emit(Op::JumpIfTruthy(0)));
                                chunk.emit(Op::Pop);
                            } else {
                                let jmp_next = chunk.emit(Op::JumpIfNil(0));
                                scope.stack_depth = base_depth;
                                self.compile_sequence(&parts[1..], chunk, scope, macro_env)?;
                                end_jumps.push(chunk.emit(Op::Jump(0)));
                                let next_pc = chunk.code.len() as u32;
                                chunk.code[jmp_next] = Op::JumpIfNil(next_pc);
                            }
                        }
                        chunk.emit(Op::Nil);
                        let clear_pc = chunk.code.len() as u32;
                        for j in clear_jumps {
                            chunk.code[j] = Op::JumpIfTruthy(clear_pc);
                        }
                        chunk.emit(Op::ClearMV);
                        let end_pc = chunk.code.len() as u32;
                        for j in end_jumps {
                            chunk.code[j] = Op::Jump(end_pc);
                        }
                        scope.stack_depth = base_depth + 1;
                    }
                    CompileOp::And => {
                        let args = &items[1..];
                        if args.is_empty() {
                            chunk.emit(Op::True);
                            chunk.emit(Op::ClearMV);
                            scope.stack_depth += 1;
                        } else {
                            let base_depth = scope.stack_depth;
                            let mut fail_jumps = Vec::new();
                            for (i, &arg) in args.iter().enumerate() {
                                scope.stack_depth = base_depth;
                                self.compile_expr(arg, chunk, scope, macro_env)?;
                                if i + 1 < args.len() {
                                    fail_jumps.push(chunk.emit(Op::JumpIfNil(0)));
                                }
                            }
                            let jmp_done = chunk.emit(Op::Jump(0));
                            let fail_pc = chunk.code.len() as u32;
                            for j in fail_jumps {
                                chunk.code[j] = Op::JumpIfNil(fail_pc);
                            }
                            chunk.emit(Op::Nil);
                            chunk.emit(Op::ClearMV);
                            let done_pc = chunk.code.len() as u32;
                            chunk.code[jmp_done] = Op::Jump(done_pc);
                            scope.stack_depth = base_depth + 1;
                        }
                    }
                    CompileOp::Or => {
                        let args = &items[1..];
                        if args.is_empty() {
                            chunk.emit(Op::Nil);
                            chunk.emit(Op::ClearMV);
                            scope.stack_depth += 1;
                        } else if let Some((var_val, mask)) =
                            self.match_or_char_eq_bitmask(args, scope)
                        {
                            let base_depth = scope.stack_depth;
                            self.compile_expr(var_val, chunk, scope, macro_env)?;
                            chunk.emit(Op::CharCode);
                            let mask_idx = chunk.add_const(Value::from_fixnum(mask));
                            chunk.emit(Op::Const(mask_idx));
                            chunk.emit(Op::Logbitp);
                            scope.stack_depth = base_depth + 1;
                        } else {
                            let base_depth = scope.stack_depth;
                            let mut win_jumps = Vec::new();
                            for (i, &arg) in args.iter().enumerate() {
                                scope.stack_depth = base_depth;
                                self.compile_expr(arg, chunk, scope, macro_env)?;
                                if i + 1 < args.len() {
                                    chunk.emit(Op::Dup);
                                    win_jumps.push(chunk.emit(Op::JumpIfTruthy(0)));
                                    chunk.emit(Op::Pop);
                                }
                            }
                            let jmp_done = chunk.emit(Op::Jump(0));
                            let win_pc = chunk.code.len() as u32;
                            for j in win_jumps {
                                chunk.code[j] = Op::JumpIfTruthy(win_pc);
                            }
                            chunk.emit(Op::ClearMV);
                            let done_pc = chunk.code.len() as u32;
                            chunk.code[jmp_done] = Op::Jump(done_pc);
                            scope.stack_depth = base_depth + 1;
                        }
                    }
                    CompileOp::Prog1 | CompileOp::Prog2 => {
                        let is_prog2 = matches!(compile_op, CompileOp::Prog2);
                        let min_len = if is_prog2 { 3 } else { 2 };
                        if items.len() < min_len {
                            return Err(self.make_error(
                                "PROGRAM-ERROR",
                                if is_prog2 {
                                    "PROG2 requires at least 2 forms"
                                } else {
                                    "PROG1 requires at least 1 form"
                                },
                                form,
                            ));
                        }
                        let base_depth = scope.stack_depth;
                        let keep_idx = if is_prog2 {
                            self.compile_expr(items[1], chunk, scope, macro_env)?;
                            chunk.emit(Op::Pop);
                            scope.stack_depth -= 1;
                            2
                        } else {
                            1
                        };
                        self.compile_expr(items[keep_idx], chunk, scope, macro_env)?;
                        for &rest in &items[keep_idx + 1..] {
                            self.compile_expr(rest, chunk, scope, macro_env)?;
                            chunk.emit(Op::Pop);
                            scope.stack_depth -= 1;
                        }
                        chunk.emit(Op::ClearMV);
                        scope.stack_depth = base_depth + 1;
                    }
                    CompileOp::Typecase { exhaustive } => {
                        if items.len() < 2 {
                            return Err(self.make_error(
                                "PROGRAM-ERROR",
                                "TYPECASE requires keyform",
                                form,
                            ));
                        }
                        let saved_depth = scope.stack_depth;
                        self.compile_expr(items[1], chunk, scope, macro_env)?;
                        let key_slot = saved_depth;
                        let mut end_jumps = Vec::new();
                        let mut matched_unconditional = false;
                        let mut expected_types = Vec::new();
                        for &clause in &items[2..] {
                            let parts = self
                                .heap
                                .list_to_vec(clause)
                                .map_err(|m| self.make_error("PROGRAM-ERROR", &m, clause))?;
                            if parts.is_empty() {
                                continue;
                            }
                            let ty_spec = parts[0];
                            expected_types.push(ty_spec);
                            let is_otherwise = ty_spec.as_symbol_raw().is_some_and(|s| {
                                matches!(self.heap.symbols.name(SymbolId(s)), "OTHERWISE" | "T")
                            });
                            if is_otherwise {
                                chunk.emit(Op::Pop);
                                scope.stack_depth = saved_depth;
                                self.compile_sequence(&parts[1..], chunk, scope, macro_env)?;
                                end_jumps.push(chunk.emit(Op::Jump(0)));
                                matched_unconditional = true;
                                break;
                            }
                            chunk.emit(Op::GetLocal(key_slot));
                            let tc = chunk.add_const(ty_spec);
                            chunk.emit(Op::TypepConst(tc));
                            let j_next = chunk.emit(Op::JumpIfNil(0));
                            chunk.emit(Op::Pop);
                            scope.stack_depth = saved_depth;
                            self.compile_sequence(&parts[1..], chunk, scope, macro_env)?;
                            end_jumps.push(chunk.emit(Op::Jump(0)));
                            let next_pc = chunk.code.len() as u32;
                            chunk.code[j_next] = Op::JumpIfNil(next_pc);
                            scope.stack_depth = saved_depth + 1;
                        }
                        if !matched_unconditional {
                            if exhaustive {
                                let or_sym = self.heap.symbols.intern_cl("OR");
                                let mut or_vec = vec![or_sym];
                                or_vec.extend_from_slice(&expected_types);
                                let exp_ty = self.heap.list(&or_vec);
                                let ec = chunk.add_const(exp_ty);
                                chunk.emit(Op::Const(ec));
                                let err_sym = self.heap.symbols.intern_in(
                                    self.heap.symbols.find_package("RUCL").unwrap(),
                                    "%TYPECASE-ERROR",
                                );
                                chunk.emit(Op::CallGlobal {
                                    sym: err_sym,
                                    argc: 2,
                                });
                            } else {
                                chunk.emit(Op::Pop);
                                chunk.emit(Op::Nil);
                            }
                        }
                        let end_pc = chunk.code.len() as u32;
                        for j in end_jumps {
                            chunk.code[j] = Op::Jump(end_pc);
                        }
                        scope.stack_depth = saved_depth + 1;
                    }
                    CompileOp::Setq | CompileOp::Setf => {
                        if items.len() == 1 {
                            chunk.emit(Op::Nil);
                            scope.stack_depth += 1;
                        } else {
                            if !(items.len() - 1).is_multiple_of(2) {
                                return Err(self.make_error(
                                    "COMPILE-BAILOUT",
                                    "Odd SETQ/SETF pairs stay in Tier-0 AST",
                                    form,
                                ));
                            }
                            for (idx, pair) in items[1..].as_chunks::<2>().0.iter().enumerate() {
                                if idx > 0 {
                                    chunk.emit(Op::Pop);
                                    scope.stack_depth -= 1;
                                }
                                self.compile_rmw_or_set(
                                    pair[0],
                                    RmwOp::Set(pair[1]),
                                    chunk,
                                    scope,
                                    macro_env,
                                    form,
                                )?;
                            }
                            let last_place = items[items.len() - 2];
                            let is_values_place = self
                                .heap
                                .list_to_vec(last_place)
                                .ok()
                                .and_then(|p| p.first().and_then(|v| v.as_symbol_raw()))
                                .is_some_and(|sr| self.heap.symbols.name(SymbolId(sr)) == "VALUES");
                            if !is_values_place {
                                chunk.emit(Op::ClearMV);
                            }
                        }
                    }
                    CompileOp::Psetq => {
                        if items.len() == 1 {
                            chunk.emit(Op::Nil);
                            scope.stack_depth += 1;
                        } else {
                            if !(items.len() - 1).is_multiple_of(2) {
                                return Err(self.make_error(
                                    "PROGRAM-ERROR",
                                    "PSETQ requires variable/value pairs",
                                    form,
                                ));
                            }
                            let mut vars = Vec::with_capacity((items.len() - 1) / 2);
                            for pair in items[1..].as_chunks::<2>().0 {
                                let Some(sr) = pair[0].as_symbol_raw() else {
                                    return Err(self.make_error(
                                        "PROGRAM-ERROR",
                                        "PSETQ target must be a symbol",
                                        pair[0],
                                    ));
                                };
                                vars.push(SymbolId(sr));
                                self.compile_expr(pair[1], chunk, scope, macro_env)?;
                            }
                            for sym_target in vars.into_iter().rev() {
                                self.emit_store_var(sym_target, chunk, scope)?;
                                chunk.emit(Op::Pop);
                                scope.stack_depth -= 1;
                            }
                            chunk.emit(Op::Nil);
                            scope.stack_depth += 1;
                        }
                    }
                    CompileOp::Incf | CompileOp::Decf => {
                        if !(items.len() == 2 || items.len() == 3) {
                            return Err(self.make_error(
                                "COMPILE-BAILOUT",
                                "INCF/DECF arity stays in Tier-0 AST",
                                form,
                            ));
                        }
                        let delta = items.get(2).copied();
                        let rmw = if compile_op == CompileOp::Incf {
                            RmwOp::Add(delta)
                        } else {
                            RmwOp::Sub(delta)
                        };
                        self.compile_rmw_or_set(items[1], rmw, chunk, scope, macro_env, form)?;
                    }
                    CompileOp::Push => {
                        if items.len() != 3 {
                            return Err(self.make_error(
                                "COMPILE-BAILOUT",
                                "PUSH arity stays in Tier-0 AST",
                                form,
                            ));
                        }
                        self.compile_rmw_or_set(
                            items[2],
                            RmwOp::Push(items[1]),
                            chunk,
                            scope,
                            macro_env,
                            form,
                        )?;
                    }
                    CompileOp::Pop => {
                        if items.len() != 2 {
                            return Err(self.make_error(
                                "COMPILE-BAILOUT",
                                "POP arity stays in Tier-0 AST",
                                form,
                            ));
                        }
                        self.compile_rmw_or_set(
                            items[1],
                            RmwOp::Pop,
                            chunk,
                            scope,
                            macro_env,
                            form,
                        )?;
                    }
                    CompileOp::Let | CompileOp::LetStar => {
                        let is_star = compile_op == CompileOp::LetStar;
                        let bindings = self
                            .heap
                            .list_to_vec(items[1])
                            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
                        let mut parsed = Vec::with_capacity(bindings.len());
                        for b in bindings {
                            let (var_sym, init_expr) = self.parse_let_binding(b, form)?;
                            parsed.push((var_sym, init_expr));
                        }
                        let body_specials = self.collect_declared_specials(&items[2..]);
                        let ignored_vars = collect_declared_ignores(&items[2..], &self.heap);
                        for &f in &items[2..] {
                            let _ = self.check_elidable_declare(f)?;
                        }
                        let (cap_vars, _) = collect_free_captures(&items[2..], &self.heap);
                        let saved_locals_len = scope.locals.len();
                        let saved_shadows_len = scope.var_shadows.len();
                        let saved_depth = scope.stack_depth;
                        let saved_dyn = scope.dyn_depth;
                        let saved_sm = (!macro_env.symbol_macros.is_empty())
                            .then(|| macro_env.symbol_macros.clone());

                        if is_star {
                            let mut pure_fn_vars: Vec<SymbolId> = Vec::new();
                            for (i, &(var_sym, init_expr)) in parsed.iter().enumerate() {
                                let is_sp = self.heap.symbols.get(var_sym).is_special
                                    || body_specials.contains(&var_sym);
                                let used_in_later_init = !is_sp
                                    && ignored_vars.contains(&var_sym)
                                    && {
                                        let mut scan = CaptureScan::new(&self.heap);
                                        for &(_, later_init) in &parsed[i + 1..] {
                                            scan.scan(later_init, false);
                                        }
                                        scan.vars.contains(&var_sym)
                                    };
                                let effective_init = if !is_sp
                                    && ignored_vars.contains(&var_sym)
                                    && !used_in_later_init
                                    && is_pure_dead_slice_expr(
                                        init_expr,
                                        &pure_fn_vars,
                                        &[],
                                        &self.heap,
                                    ) {
                                    Value::NIL
                                } else {
                                    init_expr
                                };
                                if !is_sp && is_pure_slice_fn_expr(effective_init, &self.heap) {
                                    pure_fn_vars.push(var_sym);
                                }
                                self.compile_expr(effective_init, chunk, scope, macro_env)?;
                                macro_env.remove_symbol_macro(var_sym);
                                if is_sp {
                                    chunk.emit(Op::BindDynamic(var_sym));
                                    scope.stack_depth -= 1;
                                    scope.dyn_depth += 1;
                                    scope.mark_special(var_sym);
                                } else {
                                    let boxed = cap_vars.contains(&var_sym) || {
                                        let mut scan = CaptureScan::new(&self.heap);
                                        for &(_, later_init) in &parsed[i + 1..] {
                                            scan.scan(later_init, false);
                                        }
                                        scan.vars.contains(&var_sym)
                                    };
                                    let slot = scope.stack_depth - 1;
                                    if boxed {
                                        chunk.emit(Op::BoxLocal(slot));
                                    }
                                    scope.bind_local_at(var_sym, slot, boxed, chunk.code.len() as u32);
                                }
                            }
                            for &sp in &body_specials {
                                scope.mark_special(sp);
                            }
                        } else {
                            enum LetSlot {
                                Lex(SymbolId, u16, bool),
                                Dyn(SymbolId, u16),
                            }
                            let mut vars = Vec::with_capacity(parsed.len());
                            for (var_sym, init_expr) in parsed {
                                let is_sp = self.heap.symbols.get(var_sym).is_special
                                    || body_specials.contains(&var_sym);
                                let effective_init = if !is_sp
                                    && ignored_vars.contains(&var_sym)
                                    && is_pure_dead_slice_expr(init_expr, &[], &[], &self.heap)
                                {
                                    Value::NIL
                                } else {
                                    init_expr
                                };
                                self.compile_expr(effective_init, chunk, scope, macro_env)?;
                                let slot = scope.stack_depth - 1;
                                if is_sp {
                                    vars.push(LetSlot::Dyn(var_sym, slot));
                                } else {
                                    let boxed = cap_vars.contains(&var_sym);
                                    vars.push(LetSlot::Lex(var_sym, slot, boxed));
                                }
                            }
                            for &sp in &body_specials {
                                scope.mark_special(sp);
                            }
                            for v in vars {
                                match v {
                                    LetSlot::Lex(sym, slot, boxed) => {
                                        if boxed {
                                            chunk.emit(Op::BoxLocal(slot));
                                        }
                                        scope.bind_local_at(sym, slot, boxed, chunk.code.len() as u32);
                                        macro_env.remove_symbol_macro(sym);
                                    }
                                    LetSlot::Dyn(sym, tmp_slot) => {
                                        chunk.emit(Op::GetLocal(tmp_slot));
                                        chunk.emit(Op::BindDynamic(sym));
                                        scope.dyn_depth += 1;
                                        scope.mark_special(sym);
                                        macro_env.remove_symbol_macro(sym);
                                    }
                                }
                            }
                        }

                        self.compile_sequence(&items[2..], chunk, scope, macro_env)?;
                        if let Some(sm) = saved_sm {
                            macro_env.symbol_macros = sm;
                        }
                        Self::emit_unwind_dynamic(scope.dyn_depth, saved_dyn, chunk);
                        scope.dyn_depth = saved_dyn;
                        scope.var_shadows.truncate(saved_shadows_len);
                        scope.truncate_locals(saved_locals_len, chunk.code.len() as u32);
                        if scope.stack_depth > saved_depth + 1 {
                            chunk.emit(Op::TrimLocals(saved_depth));
                        }
                        scope.stack_depth = saved_depth + 1;
                    }
                    CompileOp::Do { is_star } => {
                        if items.len() < 3 {
                            return Err(self.make_error(
                                "PROGRAM-ERROR",
                                "DO requires bindings and end-test clause",
                                form,
                            ));
                        }
                        let clauses = self
                            .heap
                            .list_to_vec(items[1])
                            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, items[1]))?;
                        let mut var_specs = Vec::with_capacity(clauses.len());
                        for c in clauses {
                            let (var_sym, init_expr, step_opt) = if let Some(sr) = c.as_symbol_raw()
                            {
                                (SymbolId(sr), Value::NIL, None)
                            } else {
                                let parts = self
                                    .heap
                                    .list_to_vec(c)
                                    .map_err(|m| self.make_error("PROGRAM-ERROR", &m, c))?;
                                let Some(sr) = parts.first().and_then(|v| v.as_symbol_raw()) else {
                                    return Err(self.make_error(
                                        "PROGRAM-ERROR",
                                        "DO variable name must be a symbol",
                                        c,
                                    ));
                                };
                                (
                                    SymbolId(sr),
                                    parts.get(1).copied().unwrap_or(Value::NIL),
                                    parts.get(2).copied(),
                                )
                            };
                            var_specs.push((var_sym, init_expr, step_opt));
                        }
                        let end_parts = self
                            .heap
                            .list_to_vec(items[2])
                            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, items[2]))?;
                        if end_parts.is_empty() {
                            return Err(self.make_error(
                                "PROGRAM-ERROR",
                                "DO end clause requires test expression",
                                items[2],
                            ));
                        }
                        let body = &items[3..];
                        let body_specials = self.collect_declared_specials(body);
                        for &f in body {
                            if !f.is_symbol() && !f.is_fixnum() {
                                let _ = self.check_elidable_declare(f)?;
                            }
                        }
                        let mut cap_scan = CaptureScan::new(&self.heap);
                        for &(_, _, step_opt) in &var_specs {
                            if let Some(step) = step_opt {
                                cap_scan.scan(step, false);
                            }
                        }
                        for &ef in &end_parts {
                            cap_scan.scan(ef, false);
                        }
                        for &bf in body {
                            if !bf.is_symbol() && !bf.is_fixnum() {
                                cap_scan.scan(bf, false);
                            }
                        }
                        let cap_vars = cap_scan.vars;

                        let saved_locals_len = scope.locals.len();
                        let saved_shadows_len = scope.var_shadows.len();
                        let saved_depth = scope.stack_depth;
                        let saved_dyn = scope.dyn_depth;
                        // Implicit (BLOCK NIL ...) wrapping DO/DO*.
                        scope
                            .blocks
                            .push((SymbolId(0), Vec::new(), saved_depth, saved_dyn));

                        enum DoTarget {
                            Lex(u16, bool, Option<Value>),
                            Dyn(SymbolId, Option<Value>),
                        }
                        let mut bound_slots: Vec<DoTarget> = Vec::with_capacity(var_specs.len());
                        if is_star {
                            for (i, &(var_sym, init_expr, step_opt)) in var_specs.iter().enumerate()
                            {
                                let is_sp = self.heap.symbols.get(var_sym).is_special
                                    || body_specials.contains(&var_sym);
                                self.compile_expr(init_expr, chunk, scope, macro_env)?;
                                if is_sp {
                                    chunk.emit(Op::BindDynamic(var_sym));
                                    scope.stack_depth -= 1;
                                    scope.dyn_depth += 1;
                                    scope.mark_special(var_sym);
                                    bound_slots.push(DoTarget::Dyn(var_sym, step_opt));
                                } else {
                                    let boxed = cap_vars.contains(&var_sym) || {
                                        let mut later_scan = CaptureScan::new(&self.heap);
                                        for &(_, li, _) in &var_specs[i + 1..] {
                                            later_scan.scan(li, false);
                                        }
                                        later_scan.vars.contains(&var_sym)
                                    };
                                    let slot = scope.stack_depth - 1;
                                    if boxed {
                                        chunk.emit(Op::BoxLocal(slot));
                                    }
                                    scope.bind_local_at(var_sym, slot, boxed, chunk.code.len() as u32);
                                    bound_slots.push(DoTarget::Lex(slot, boxed, step_opt));
                                }
                            }
                            for &sp in &body_specials {
                                scope.mark_special(sp);
                            }
                        } else {
                            enum DoPending {
                                Lex(SymbolId, u16, bool, Option<Value>),
                                Dyn(SymbolId, u16, Option<Value>),
                            }
                            let mut pending_vars = Vec::with_capacity(var_specs.len());
                            for (var_sym, init_expr, step_opt) in var_specs {
                                self.compile_expr(init_expr, chunk, scope, macro_env)?;
                                let slot = scope.stack_depth - 1;
                                let is_sp = self.heap.symbols.get(var_sym).is_special
                                    || body_specials.contains(&var_sym);
                                if is_sp {
                                    pending_vars.push(DoPending::Dyn(var_sym, slot, step_opt));
                                } else {
                                    let boxed = cap_vars.contains(&var_sym);
                                    pending_vars
                                        .push(DoPending::Lex(var_sym, slot, boxed, step_opt));
                                }
                            }
                            for &sp in &body_specials {
                                scope.mark_special(sp);
                            }
                            for pv in pending_vars {
                                match pv {
                                    DoPending::Lex(sym, slot, boxed, step_opt) => {
                                        if boxed {
                                            chunk.emit(Op::BoxLocal(slot));
                                        }
                                        scope.bind_local_at(sym, slot, boxed, chunk.code.len() as u32);
                                        bound_slots.push(DoTarget::Lex(slot, boxed, step_opt));
                                    }
                                    DoPending::Dyn(sym, tmp_slot, step_opt) => {
                                        chunk.emit(Op::GetLocal(tmp_slot));
                                        chunk.emit(Op::BindDynamic(sym));
                                        scope.dyn_depth += 1;
                                        scope.mark_special(sym);
                                        bound_slots.push(DoTarget::Dyn(sym, step_opt));
                                    }
                                }
                            }
                        }

                        let loop_pc = chunk.code.len() as u32;
                        let loop_depth = scope.stack_depth;
                        self.compile_expr(end_parts[0], chunk, scope, macro_env)?;
                        let j_body = chunk.emit(Op::JumpIfNil(0));
                        scope.stack_depth = loop_depth;
                        let j_exit = chunk.emit(Op::Jump(0));
                        let body_pc = chunk.code.len() as u32;
                        chunk.code[j_body] = Op::JumpIfNil(body_pc);

                        self.compile_tagbody_stmts(body, chunk, scope, macro_env)?;

                        if is_star {
                            for target in &bound_slots {
                                let step_opt = match *target {
                                    DoTarget::Lex(_, _, s) | DoTarget::Dyn(_, s) => s,
                                };
                                if let Some(step_expr) = step_opt {
                                    self.compile_expr(step_expr, chunk, scope, macro_env)?;
                                    match *target {
                                        DoTarget::Lex(slot, true, _) => {
                                            chunk.emit(Op::SetCellLocal(slot));
                                            chunk.emit(Op::Pop);
                                        }
                                        DoTarget::Lex(slot, false, _) => {
                                            chunk.emit(Op::PopSetLocal(slot));
                                        }
                                        DoTarget::Dyn(sym, _) => {
                                            chunk.emit(Op::SetGlobal(sym));
                                            chunk.emit(Op::Pop);
                                        }
                                    }
                                    scope.stack_depth = loop_depth;
                                }
                            }
                        } else {
                            let mut step_targets = Vec::new();
                            for target in &bound_slots {
                                let (slot_info, step_opt) = match *target {
                                    DoTarget::Lex(slot, boxed, s) => (Some((slot, boxed)), s),
                                    DoTarget::Dyn(_, s) => (None, s),
                                };
                                if let Some(step_expr) = step_opt {
                                    self.compile_expr(step_expr, chunk, scope, macro_env)?;
                                    match *target {
                                        DoTarget::Dyn(sym, _) => {
                                            step_targets.push((None, Some(sym)));
                                        }
                                        DoTarget::Lex(..) => step_targets.push((slot_info, None)),
                                    }
                                }
                            }
                            for (lex_opt, dyn_opt) in step_targets.into_iter().rev() {
                                if let Some((slot, boxed)) = lex_opt {
                                    if boxed {
                                        chunk.emit(Op::SetCellLocal(slot));
                                        chunk.emit(Op::Pop);
                                    } else {
                                        chunk.emit(Op::PopSetLocal(slot));
                                    }
                                } else if let Some(sym) = dyn_opt {
                                    chunk.emit(Op::SetGlobal(sym));
                                    chunk.emit(Op::Pop);
                                }
                            }
                            scope.stack_depth = loop_depth;
                        }
                        chunk.emit(Op::Jump(loop_pc));

                        let exit_pc = chunk.code.len() as u32;
                        chunk.code[j_exit] = Op::Jump(exit_pc);
                        scope.stack_depth = loop_depth;
                        self.compile_sequence(&end_parts[1..], chunk, scope, macro_env)?;
                        Self::emit_unwind_dynamic(scope.dyn_depth, saved_dyn, chunk);
                        scope.dyn_depth = saved_dyn;
                        if loop_depth > saved_depth {
                            chunk.emit(Op::TrimLocals(saved_depth));
                        }
                        let (_, exit_jumps, block_depth, block_dyn) = scope.blocks.pop().unwrap();
                        let end_pc = chunk.code.len() as u32;
                        for j in exit_jumps {
                            chunk.code[j] = Op::Jump(end_pc);
                        }
                        chunk.block_exits.push(BlockExit {
                            sym: SymbolId(0),
                            start_pc: loop_pc,
                            end_pc,
                            exit_pc: end_pc,
                            stack_depth: block_depth,
                            dyn_depth: block_dyn,
                        });
                        scope.var_shadows.truncate(saved_shadows_len);
                        scope.truncate_locals(saved_locals_len, end_pc);
                        scope.stack_depth = saved_depth + 1;
                    }
                    CompileOp::Loop => {
                        let tail = self.heap.cdr(form).unwrap_or(Value::NIL);
                        let expanded =
                            crate::loop_expander::LoopExpander::expand(self, tail, form)?;
                        self.compile_expr(expanded, chunk, scope, macro_env)?;
                    }
                    CompileOp::Assert => {
                        if items.len() < 2 {
                            return Err(self.make_error(
                                "PROGRAM-ERROR",
                                "ASSERT requires test-form",
                                form,
                            ));
                        }
                        let base_depth = scope.stack_depth;
                        let retry_pc = chunk.code.len() as u32;
                        self.compile_expr(items[1], chunk, scope, macro_env)?;
                        let j_ok = chunk.emit(Op::JumpIfTruthy(0));
                        scope.stack_depth = base_depth;
                        if items.len() <= 3 {
                            let fc = chunk.add_const(items[1]);
                            chunk.emit(Op::AssertFail(fc));
                        } else {
                            for &arg in &items[3..] {
                                self.compile_expr(arg, chunk, scope, macro_env)?;
                            }
                            chunk.emit(Op::SignalCondition((items.len() - 3) as u8));
                        }
                        chunk.emit(Op::JumpIfTruthy(retry_pc));
                        let ok_pc = chunk.code.len() as u32;
                        chunk.code[j_ok] = Op::JumpIfTruthy(ok_pc);
                        chunk.emit(Op::Nil);
                        scope.stack_depth = base_depth + 1;
                    }
                    CompileOp::MultipleValueBind => {
                        if items.len() < 3 {
                            return Err(self.make_error(
                                "PROGRAM-ERROR",
                                "MULTIPLE-VALUE-BIND requires var list and values form",
                                form,
                            ));
                        }
                        let var_vals = self
                            .heap
                            .list_to_vec(items[1])
                            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, items[1]))?;
                        let body_specials = self.collect_declared_specials(&items[3..]);
                        let mut var_syms = Vec::with_capacity(var_vals.len());
                        for &v in &var_vals {
                            let Some(sr) = v.as_symbol_raw() else {
                                return Err(self.make_error(
                                    "COMPILE-BAILOUT",
                                    "Non-symbol MVB var stays in Tier-0 AST",
                                    form,
                                ));
                            };
                            var_syms.push(SymbolId(sr));
                        }
                        let (cap_vars, _) = collect_free_captures(&items[3..], &self.heap);
                        let saved_locals_len = scope.locals.len();
                        let saved_shadows_len = scope.var_shadows.len();
                        let saved_depth = scope.stack_depth;
                        let saved_dyn = scope.dyn_depth;
                        let single_val = is_obviously_single_value(items[2], &self.heap);
                        if !single_val {
                            chunk.emit(Op::ClearMV);
                        }
                        self.compile_expr(items[2], chunk, scope, macro_env)?;
                        if single_val {
                            chunk.emit(Op::ClearMV);
                        }
                        chunk.emit(Op::BindMultipleValues(var_syms.len() as u16));
                        scope.stack_depth = saved_depth;
                        for &sp in &body_specials {
                            scope.mark_special(sp);
                        }
                        for vs in var_syms {
                            let slot = scope.stack_depth;
                            scope.stack_depth += 1;
                            if self.heap.symbols.get(vs).is_special || body_specials.contains(&vs) {
                                chunk.emit(Op::GetLocal(slot));
                                chunk.emit(Op::BindDynamic(vs));
                                scope.dyn_depth += 1;
                                scope.mark_special(vs);
                            } else {
                                let boxed = cap_vars.contains(&vs);
                                scope.bind_local_at(vs, slot, boxed, chunk.code.len() as u32);
                                if boxed {
                                    chunk.emit(Op::BoxLocal(slot));
                                }
                            }
                        }
                        self.compile_sequence(&items[3..], chunk, scope, macro_env)?;
                        Self::emit_unwind_dynamic(scope.dyn_depth, saved_dyn, chunk);
                        scope.dyn_depth = saved_dyn;
                        scope.var_shadows.truncate(saved_shadows_len);
                        scope.truncate_locals(saved_locals_len, chunk.code.len() as u32);
                        chunk.emit(Op::TrimLocals(saved_depth));
                        scope.stack_depth = saved_depth + 1;
                    }
                    CompileOp::MultipleValueList => {
                        if items.len() != 2 {
                            return Err(self.make_error(
                                "PROGRAM-ERROR",
                                "MULTIPLE-VALUE-LIST requires one form",
                                form,
                            ));
                        }
                        let base_depth = scope.stack_depth;
                        let single_val = is_obviously_single_value(items[1], &self.heap);
                        if !single_val {
                            chunk.emit(Op::ClearMV);
                        }
                        self.compile_expr(items[1], chunk, scope, macro_env)?;
                        if single_val {
                            chunk.emit(Op::ClearMV);
                        }
                        chunk.emit(Op::CollectMV);
                        scope.stack_depth = base_depth + 1;
                    }
                    CompileOp::MultipleValueSetq => {
                        if items.len() != 3 {
                            return Err(self.make_error(
                                "PROGRAM-ERROR",
                                "MULTIPLE-VALUE-SETQ requires (vars form)",
                                form,
                            ));
                        }
                        let var_vals = self
                            .heap
                            .list_to_vec(items[1])
                            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, items[1]))?;
                        let mut var_syms = Vec::with_capacity(var_vals.len());
                        for &v in &var_vals {
                            let Some(sr) = v.as_symbol_raw() else {
                                return Err(self.make_error(
                                    "COMPILE-BAILOUT",
                                    "Non-symbol MVS target stays in Tier-0 AST",
                                    form,
                                ));
                            };
                            var_syms.push(SymbolId(sr));
                        }
                        let saved_depth = scope.stack_depth;
                        let single_val = is_obviously_single_value(items[2], &self.heap);
                        if !single_val {
                            chunk.emit(Op::ClearMV);
                        }
                        self.compile_expr(items[2], chunk, scope, macro_env)?;
                        if single_val {
                            chunk.emit(Op::ClearMV);
                        }
                        if !var_syms.is_empty() {
                            chunk.emit(Op::BindMultipleValues(var_syms.len() as u16));
                            scope.stack_depth = saved_depth + var_syms.len() as u16;
                            for (i, vs) in var_syms.into_iter().enumerate() {
                                chunk.emit(Op::GetLocal(saved_depth + i as u16));
                                scope.stack_depth += 1;
                                self.emit_store_var(vs, chunk, scope)?;
                                chunk.emit(Op::Pop);
                                scope.stack_depth -= 1;
                            }
                            chunk.emit(Op::GetLocal(saved_depth));
                            scope.stack_depth += 1;
                            chunk.emit(Op::TrimLocals(saved_depth));
                            scope.stack_depth = saved_depth + 1;
                        } else {
                            chunk.emit(Op::ClearMV);
                        }
                    }
                    CompileOp::MultipleValueProg1 => {
                        if items.len() < 2 {
                            chunk.emit(Op::Nil);
                            scope.stack_depth += 1;
                        } else {
                            let base_depth = scope.stack_depth;
                            let single_val = is_obviously_single_value(items[1], &self.heap);
                            if !single_val {
                                chunk.emit(Op::ClearMV);
                            }
                            self.compile_expr(items[1], chunk, scope, macro_env)?;
                            if single_val {
                                chunk.emit(Op::ClearMV);
                            }
                            chunk.emit(Op::PushMV);
                            scope.stack_depth = base_depth + 2;
                            for &rest_form in &items[2..] {
                                self.compile_expr(rest_form, chunk, scope, macro_env)?;
                                chunk.emit(Op::Pop);
                                scope.stack_depth = base_depth + 2;
                            }
                            chunk.emit(Op::PopMV);
                            scope.stack_depth = base_depth + 1;
                        }
                    }
                    CompileOp::MultipleValueCall => {
                        if items.len() < 2 {
                            return Err(self.make_error(
                                "PROGRAM-ERROR",
                                "MULTIPLE-VALUE-CALL requires a function argument",
                                form,
                            ));
                        }
                        let base_depth = scope.stack_depth;
                        self.compile_expr(items[1], chunk, scope, macro_env)?;
                        for &arg_form in &items[2..] {
                            let single_val = is_obviously_single_value(arg_form, &self.heap);
                            if !single_val {
                                chunk.emit(Op::ClearMV);
                            }
                            self.compile_expr(arg_form, chunk, scope, macro_env)?;
                            if single_val {
                                chunk.emit(Op::ClearMV);
                            }
                            chunk.emit(Op::CollectMV);
                        }
                        chunk.emit(Op::ApplyCollectedMV((items.len() - 2) as u8));
                        scope.stack_depth = base_depth + 1;
                    }
                    CompileOp::DestructuringBind => {
                        self.compile_destructuring_bind(&items, chunk, scope, macro_env, form)?;
                    }
                    CompileOp::Dolist => {
                        self.compile_dolist(&items, chunk, scope, macro_env, form)?;
                    }
                    CompileOp::Dotimes => {
                        self.compile_dotimes(&items, chunk, scope, macro_env, form)?;
                    }
                    CompileOp::EvalWhen => {
                        let run_body = if let Some(&sit_list) = items.get(1)
                            && let Ok(sits) = self.heap.list_to_vec(sit_list)
                        {
                            sits.iter().any(|s| {
                                s.as_symbol_raw().is_some_and(|sr| {
                                    let name = self.heap.symbols.name(SymbolId(sr));
                                    name == "EXECUTE"
                                        || name == "EVAL"
                                        || (scope.allow_defun && name == "LOAD-TOPLEVEL")
                                })
                            })
                        } else {
                            false
                        };
                        if run_body {
                            self.compile_sequence(&items[2..], chunk, scope, macro_env)?;
                        } else {
                            chunk.emit(Op::Nil);
                            scope.stack_depth += 1;
                        }
                    }
                    CompileOp::LoadTimeValue => {
                        let val_expr = items.get(1).copied().unwrap_or(Value::NIL);
                        let mut ltv_env = LexicalEnv::new();
                        let val = self.eval(val_expr, &mut ltv_env)?;
                        let c = chunk.add_const(val);
                        chunk.emit(Op::Const(c));
                        scope.stack_depth += 1;
                    }
                    CompileOp::Psetf => {
                        self.compile_psetf(&items, chunk, scope, macro_env, form)?;
                    }
                    CompileOp::Rotatef => {
                        self.compile_rotatef_or_shiftf(
                            &items, true, chunk, scope, macro_env, form,
                        )?;
                    }
                    CompileOp::Shiftf => {
                        self.compile_rotatef_or_shiftf(
                            &items, false, chunk, scope, macro_env, form,
                        )?;
                    }
                    CompileOp::SymbolMacrolet => {
                        if items.len() < 2 {
                            chunk.emit(Op::Nil);
                            scope.stack_depth += 1;
                        } else {
                            let specs = self
                                .heap
                                .list_to_vec(items[1])
                                .map_err(|m| self.make_error("PROGRAM-ERROR", &m, items[1]))?;
                            let saved_sm_len = macro_env.symbol_macros.len();
                            for spec in specs {
                                let pair = self
                                    .heap
                                    .list_to_vec(spec)
                                    .map_err(|m| self.make_error("PROGRAM-ERROR", &m, spec))?;
                                if pair.len() == 2
                                    && let Some(s) = pair[0].as_symbol_raw()
                                {
                                    let sym = SymbolId(s);
                                    let sentry = self.heap.symbols.get(sym);
                                    if sentry.is_constant || sentry.is_special {
                                        macro_env.symbol_macros.truncate(saved_sm_len);
                                        return Err(self.make_error(
                                            "PROGRAM-ERROR",
                                            "SYMBOL-MACROLET cannot bind special or constant variable",
                                            pair[0],
                                        ));
                                    }
                                    macro_env.bind_symbol_macro(sym, pair[1]);
                                }
                            }
                            let res = self.compile_sequence(&items[2..], chunk, scope, macro_env);
                            macro_env.symbol_macros.truncate(saved_sm_len);
                            res?;
                        }
                    }
                    CompileOp::Macrolet => {
                        self.compile_macrolet(&items, chunk, scope, macro_env, form)?;
                    }
                    CompileOp::WithSlots => {
                        self.compile_with_slots(&items, chunk, scope, macro_env, form)?;
                    }
                    CompileOp::WithOutputToString => {
                        self.compile_with_output_to_string(&items, chunk, scope, macro_env, form)?;
                    }
                    CompileOp::WithInputFromString => {
                        self.compile_with_input_from_string(&items, chunk, scope, macro_env, form)?;
                    }
                    CompileOp::Block => {
                        self.compile_block(&items, chunk, scope, macro_env, form)?;
                    }
                    CompileOp::Return => {
                        let val_expr = items.get(1).copied();
                        self.compile_return_from_sym(
                            SymbolId(0),
                            val_expr,
                            chunk,
                            scope,
                            macro_env,
                            form,
                        )?;
                    }
                    CompileOp::ReturnFrom => {
                        let block_sym = SymbolId(items[1].as_symbol_raw().unwrap_or(0));
                        let val_expr = items.get(2).copied();
                        self.compile_return_from_sym(
                            block_sym, val_expr, chunk, scope, macro_env, form,
                        )?;
                    }
                    CompileOp::Tagbody => {
                        let cur_depth = scope.stack_depth;
                        self.compile_tagbody_stmts(&items[1..], chunk, scope, macro_env)?;
                        chunk.emit(Op::Nil);
                        scope.stack_depth = cur_depth + 1;
                    }
                    CompileOp::Go => {
                        let saved_depth = scope.stack_depth;
                        let tag_val = items[1];
                        let cur_dyn = scope.dyn_depth;
                        if let Some(pos) = scope
                            .tagbody_tags
                            .iter()
                            .rposition(|t| self.values_eql(t.0, tag_val))
                        {
                            let (_, target_pc_opt, pending, depth, target_dyn) =
                                &mut scope.tagbody_tags[pos];
                            let d = *depth;
                            let tdyn = *target_dyn;
                            Self::emit_unwind_dynamic(cur_dyn, tdyn, chunk);
                            if saved_depth != d {
                                chunk.emit(Op::Truncate(d));
                            }
                            if let Some(target_pc) = *target_pc_opt {
                                chunk.emit(Op::Jump(target_pc));
                            } else {
                                let jmp = chunk.emit(Op::Jump(0));
                                pending.push(jmp);
                            }
                            // Unreachable dummy push so static stack-depth balance holds across branches
                            chunk.emit(Op::Nil);
                            scope.stack_depth = saved_depth + 1;
                        } else if scope.has_outer_tag(tag_val) {
                            return Err(self.make_error(
                                "COMPILE-BAILOUT",
                                "Non-local GO stays in Tier-0 AST",
                                form,
                            ));
                        } else {
                            return Err(self.make_error("CONTROL-ERROR", "Unknown GO tag", form));
                        }
                    }
                    CompileOp::Flet { is_labels } => {
                        if items.len() < 2 {
                            return Err(self.make_error(
                                "PROGRAM-ERROR",
                                "FLET/LABELS requires definition list",
                                form,
                            ));
                        }
                        let defs_vals = self
                            .heap
                            .list_to_vec(items[1])
                            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, items[1]))?;
                        let mut defs = Vec::with_capacity(defs_vals.len());
                        for &d in &defs_vals {
                            let dparts = self
                                .heap
                                .list_to_vec(d)
                                .map_err(|m| self.make_error("PROGRAM-ERROR", &m, d))?;
                            if dparts.len() < 2 {
                                return Err(self.make_error(
                                    "PROGRAM-ERROR",
                                    "Malformed FLET/LABELS function definition",
                                    d,
                                ));
                            }
                            let Some(sr) = dparts[0].as_symbol_raw() else {
                                if self.parse_setf_fn_name(dparts[0]).is_some() {
                                    return Err(self.make_error(
                                        "COMPILE-BAILOUT",
                                        "SETF function in FLET/LABELS stays in Tier-0 AST",
                                        dparts[0],
                                    ));
                                }
                                return Err(self.make_error(
                                    "PROGRAM-ERROR",
                                    "FLET/LABELS name must be a symbol",
                                    dparts[0],
                                ));
                            };
                            let fn_sym = SymbolId(sr);
                            let params = self.parse_lambda_list(dparts[1], false)?;
                            let fn_body = dparts[2..].to_vec();
                            defs.push((fn_sym, params, fn_body));
                        }
                        let saved_local_fns_len = scope.local_fns.len();
                        let saved_depth = scope.stack_depth;
                        let cap_env = scope.captured_env_vars.clone();

                        let sibling_syms: Vec<SymbolId> = defs.iter().map(|(s, _, _)| *s).collect();
                        let self_contained_flags: Vec<bool> = defs
                            .iter()
                            .map(|(_, params, body)| {
                                is_self_contained_local_def(
                                    self,
                                    scope,
                                    macro_env,
                                    &sibling_syms,
                                    params,
                                    body,
                                )
                            })
                            .collect();
                        let specs: Vec<LocalDefSpec<'_>> = defs
                            .iter()
                            .enumerate()
                            .map(|(idx, (sym, params, body))| LocalDefSpec {
                                sym: *sym,
                                min_arity: params.required.len(),
                                max_arity: params.required.len() + params.optional.len(),
                                defaults: params.optional.iter().map(|o| o.default).collect(),
                                body: body.as_slice(),
                                eligible: can_inline_local_def(params, body, &self.heap),
                                self_contained: self_contained_flags[idx],
                            })
                            .collect();
                        let (must_close, inline_order) =
                            plan_local_fn_inlining(&specs, &items[2..], is_labels, &self.heap);
                        drop(specs);

                        if is_labels {
                            let mut slots: Vec<(usize, u16)> = Vec::new();
                            for (i, &(fn_sym, _, _)) in defs.iter().enumerate() {
                                if !must_close[i] {
                                    continue;
                                }
                                chunk.emit(Op::Nil);
                                let slot = scope.stack_depth;
                                scope.stack_depth += 1;
                                chunk.emit(Op::BoxLocal(slot));
                                scope
                                    .local_fns
                                    .push((fn_sym, LocalFnBinding::Closure { slot, boxed: true }));
                                slots.push((i, slot));
                            }
                            for idx in inline_order {
                                let (fn_sym, ref params, ref fn_body) = defs[idx];
                                let sc = self_contained_flags[idx];
                                let inline_entry = LocalInlineFn {
                                    sym: fn_sym,
                                    params: params.clone(),
                                    body: fn_body.clone(),
                                    env_locals: if sc { Vec::new() } else { scope.locals.clone() },
                                    env_var_shadows: if sc {
                                        Vec::new()
                                    } else {
                                        scope.var_shadows.clone()
                                    },
                                    env_local_fns: if sc {
                                        Vec::new()
                                    } else {
                                        scope.local_fns.clone()
                                    },
                                    def_blocks_len: if sc { 0 } else { scope.blocks.len() },
                                    def_tags_len: if sc { 0 } else { scope.tagbody_tags.len() },
                                    self_contained: sc,
                                };
                                scope
                                    .local_fns
                                    .push((fn_sym, LocalFnBinding::Inline(Box::new(inline_entry))));
                            }
                            for (i, slot) in slots {
                                let (fn_sym, ref params, ref fn_body) = defs[i];
                                let compiled = self.compile_lambda_chunk(
                                    Some(fn_sym),
                                    params,
                                    fn_body,
                                    macro_env,
                                    Some(scope),
                                    &cap_env,
                                    &[],
                                    true,
                                )?;
                                Self::emit_compiled_lambda(compiled, Some(fn_sym), chunk, scope);
                                chunk.emit(Op::SetCellLocal(slot));
                                chunk.emit(Op::Pop);
                                scope.stack_depth -= 1;
                            }
                        } else {
                            let (_, cap_fns) = collect_free_captures(&items[2..], &self.heap);
                            let mut pending_fns: Vec<(SymbolId, LocalFnBinding)> =
                                Vec::with_capacity(defs.len());
                            let def_locals = scope.locals.clone();
                            let def_var_shadows = scope.var_shadows.clone();
                            let def_local_fns = scope.local_fns.clone();
                            let def_blocks_len = scope.blocks.len();
                            let def_tags_len = scope.tagbody_tags.len();

                            for (i, (fn_sym, params, fn_body)) in defs.into_iter().enumerate() {
                                if !must_close[i] {
                                    let sc = self_contained_flags[i];
                                    let inline_entry = LocalInlineFn {
                                        sym: fn_sym,
                                        params,
                                        body: fn_body,
                                        env_locals: if sc {
                                            Vec::new()
                                        } else {
                                            def_locals.clone()
                                        },
                                        env_var_shadows: if sc {
                                            Vec::new()
                                        } else {
                                            def_var_shadows.clone()
                                        },
                                        env_local_fns: if sc {
                                            Vec::new()
                                        } else {
                                            def_local_fns.clone()
                                        },
                                        def_blocks_len: if sc { 0 } else { def_blocks_len },
                                        def_tags_len: if sc { 0 } else { def_tags_len },
                                        self_contained: sc,
                                    };
                                    pending_fns.push((
                                        fn_sym,
                                        LocalFnBinding::Inline(Box::new(inline_entry)),
                                    ));
                                    continue;
                                }
                                let compiled = self.compile_lambda_chunk(
                                    Some(fn_sym),
                                    &params,
                                    &fn_body,
                                    macro_env,
                                    Some(scope),
                                    &cap_env,
                                    &[],
                                    false,
                                )?;
                                Self::emit_compiled_lambda(compiled, Some(fn_sym), chunk, scope);
                                let slot = scope.stack_depth - 1;
                                let boxed = cap_fns.contains(&fn_sym);
                                if boxed {
                                    chunk.emit(Op::BoxLocal(slot));
                                }
                                pending_fns.push((fn_sym, LocalFnBinding::Closure { slot, boxed }));
                            }
                            scope.local_fns.extend(pending_fns);
                        }

                        let saved_macro_funcs_len = macro_env.funcs.len();
                        for &fn_sym in &sibling_syms {
                            macro_env.bind_func(fn_sym, Value::T);
                        }
                        let body_res = self.compile_sequence(&items[2..], chunk, scope, macro_env);
                        macro_env.truncate_funcs(saved_macro_funcs_len);
                        body_res?;
                        scope.local_fns.truncate(saved_local_fns_len);
                        if scope.stack_depth > saved_depth + 1 {
                            chunk.emit(Op::TrimLocals(saved_depth));
                        }
                        scope.stack_depth = saved_depth + 1;
                    }
                    CompileOp::Defun => {
                        if !scope.allow_defun {
                            return Err(self.make_error(
                                "COMPILE-BAILOUT",
                                "DEFUN stays in Tier-0 AST during top-level thunk compilation",
                                form,
                            ));
                        }
                        // Also register the function in the VM and compile its body to bytecode if simple!
                        let tail = self.heap.cdr(form).unwrap_or(Value::NIL);
                        let res = self.eval_defun(tail, macro_env, form)?;
                        if let Some(fn_raw) = res.as_symbol_raw() {
                            let fn_val = self.heap.symbols.get(SymbolId(fn_raw)).function;
                            if let Some((0, c_idx)) = fn_val.as_function() {
                                let _ = self.compile_closure_idx(c_idx as usize);
                            }
                        } else if let Some(base_sym) = self.parse_setf_fn_name(res)
                            && let Some(&fn_val) = self.setf_functions.get(&base_sym)
                            && let Some((0, c_idx)) = fn_val.as_function()
                        {
                            let _ = self.compile_closure_idx(c_idx as usize);
                        }
                        let c = chunk.add_const(res);
                        chunk.emit(Op::Const(c));
                        scope.stack_depth += 1;
                    }
                    CompileOp::Function => {
                        if items.len() != 2 {
                            return Err(self.make_error(
                                "COMPILE-BAILOUT",
                                "FUNCTION arity stays in Tier-0 AST",
                                form,
                            ));
                        }
                        if let Some(fn_raw) = items[1].as_symbol_raw() {
                            let fn_sym = SymbolId(fn_raw);
                            match scope.resolve_or_capture(fn_sym, true) {
                                Ok(Some(VarLoc::Local { slot, boxed })) => {
                                    chunk.emit(if boxed {
                                        Op::GetCellLocal(slot)
                                    } else {
                                        Op::GetLocal(slot)
                                    });
                                }
                                Ok(Some(VarLoc::Upval(up_idx))) => {
                                    chunk.emit(Op::GetUpval(up_idx));
                                }
                                Ok(None) => {
                                    chunk.emit(Op::GetGlobalFn(fn_sym));
                                }
                                Err(()) => {
                                    return Err(self.make_error(
                                        "COMPILE-BAILOUT",
                                        "Unboxed local function capture stays in Tier-0 AST",
                                        form,
                                    ));
                                }
                            }
                            scope.stack_depth += 1;
                        } else if let Some(base_sym) = self.parse_setf_fn_name(items[1]) {
                            chunk.emit(Op::GetSetfFn(base_sym));
                            scope.stack_depth += 1;
                        } else {
                            self.compile_lambda_form(items[1], chunk, scope, macro_env)?;
                        }
                    }
                    CompileOp::Lambda => {
                        self.compile_lambda_form(form, chunk, scope, macro_env)?;
                    }
                    // Fast N-argument and 2-argument hardware intrinsics!
                    CompileOp::Add if items.len() >= 3 => {
                        self.compile_expr(items[1], chunk, scope, macro_env)?;
                        for &arg in &items[2..] {
                            self.compile_expr(arg, chunk, scope, macro_env)?;
                            chunk.emit(Op::Add2);
                            scope.stack_depth -= 1;
                        }
                    }
                    CompileOp::Sub if items.len() >= 2 => {
                        if items.len() == 2 {
                            let zero = chunk.add_const(Value::from_fixnum(0));
                            chunk.emit(Op::Const(zero));
                            scope.stack_depth += 1;
                            self.compile_expr(items[1], chunk, scope, macro_env)?;
                            chunk.emit(Op::Sub2);
                            scope.stack_depth -= 1;
                        } else {
                            self.compile_expr(items[1], chunk, scope, macro_env)?;
                            for &arg in &items[2..] {
                                self.compile_expr(arg, chunk, scope, macro_env)?;
                                chunk.emit(Op::Sub2);
                                scope.stack_depth -= 1;
                            }
                        }
                    }
                    CompileOp::Mul if items.len() >= 3 => {
                        self.compile_expr(items[1], chunk, scope, macro_env)?;
                        for &arg in &items[2..] {
                            self.compile_expr(arg, chunk, scope, macro_env)?;
                            chunk.emit(Op::Mul2);
                            scope.stack_depth -= 1;
                        }
                    }
                    CompileOp::Div if items.len() >= 2 => {
                        if items.len() == 2 {
                            let one = chunk.add_const(Value::from_fixnum(1));
                            chunk.emit(Op::Const(one));
                            scope.stack_depth += 1;
                            self.compile_expr(items[1], chunk, scope, macro_env)?;
                            chunk.emit(Op::Div2);
                            scope.stack_depth -= 1;
                        } else {
                            self.compile_expr(items[1], chunk, scope, macro_env)?;
                            for &arg in &items[2..] {
                                self.compile_expr(arg, chunk, scope, macro_env)?;
                                chunk.emit(Op::Div2);
                                scope.stack_depth -= 1;
                            }
                        }
                    }
                    CompileOp::Inc1 if items.len() == 2 => {
                        self.compile_expr(items[1], chunk, scope, macro_env)?;
                        let one = chunk.add_const(Value::from_fixnum(1));
                        chunk.emit(Op::Const(one));
                        chunk.emit(Op::Add2);
                    }
                    CompileOp::Dec1 if items.len() == 2 => {
                        self.compile_expr(items[1], chunk, scope, macro_env)?;
                        let one = chunk.add_const(Value::from_fixnum(1));
                        chunk.emit(Op::Const(one));
                        chunk.emit(Op::Sub2);
                    }
                    CompileOp::NumEq if items.len() == 3 => {
                        self.compile_expr(items[1], chunk, scope, macro_env)?;
                        self.compile_expr(items[2], chunk, scope, macro_env)?;
                        chunk.emit(Op::NumEq2);
                        scope.stack_depth -= 1;
                    }
                    CompileOp::NumNe if items.len() == 3 => {
                        self.compile_expr(items[1], chunk, scope, macro_env)?;
                        self.compile_expr(items[2], chunk, scope, macro_env)?;
                        chunk.emit(Op::NumEq2);
                        chunk.emit(Op::Not);
                        scope.stack_depth -= 1;
                    }
                    CompileOp::Lt if items.len() == 3 => {
                        self.compile_expr(items[1], chunk, scope, macro_env)?;
                        self.compile_expr(items[2], chunk, scope, macro_env)?;
                        chunk.emit(Op::Lt2);
                        scope.stack_depth -= 1;
                    }
                    CompileOp::Gt if items.len() == 3 => {
                        self.compile_expr(items[1], chunk, scope, macro_env)?;
                        self.compile_expr(items[2], chunk, scope, macro_env)?;
                        chunk.emit(Op::Gt2);
                        scope.stack_depth -= 1;
                    }
                    CompileOp::Le if items.len() == 3 => {
                        self.compile_expr(items[1], chunk, scope, macro_env)?;
                        self.compile_expr(items[2], chunk, scope, macro_env)?;
                        chunk.emit(Op::Le2);
                        scope.stack_depth -= 1;
                    }
                    CompileOp::Ge if items.len() == 3 => {
                        self.compile_expr(items[1], chunk, scope, macro_env)?;
                        self.compile_expr(items[2], chunk, scope, macro_env)?;
                        chunk.emit(Op::Ge2);
                        scope.stack_depth -= 1;
                    }
                    CompileOp::Eq if items.len() == 3 => {
                        self.compile_expr(items[1], chunk, scope, macro_env)?;
                        self.compile_expr(items[2], chunk, scope, macro_env)?;
                        chunk.emit(Op::Eq2);
                        scope.stack_depth -= 1;
                    }
                    CompileOp::Eql if items.len() == 3 => {
                        self.compile_expr(items[1], chunk, scope, macro_env)?;
                        self.compile_expr(items[2], chunk, scope, macro_env)?;
                        chunk.emit(Op::Eql2);
                        scope.stack_depth -= 1;
                    }
                    CompileOp::Not if items.len() == 2 => {
                        self.compile_expr(items[1], chunk, scope, macro_env)?;
                        chunk.emit(Op::Not);
                    }
                    CompileOp::Cons if items.len() == 3 => {
                        self.compile_expr(items[1], chunk, scope, macro_env)?;
                        self.compile_expr(items[2], chunk, scope, macro_env)?;
                        chunk.emit(Op::Cons);
                        scope.stack_depth -= 1;
                    }
                    CompileOp::List if items.len() <= 5 => {
                        for &arg in &items[1..] {
                            self.compile_expr(arg, chunk, scope, macro_env)?;
                        }
                        chunk.emit(Op::Nil);
                        scope.stack_depth += 1;
                        for _ in 1..items.len() {
                            chunk.emit(Op::Cons);
                            scope.stack_depth -= 1;
                        }
                    }
                    CompileOp::Cxr(steps) if items.len() == 2 => {
                        self.compile_expr(items[1], chunk, scope, macro_env)?;
                        if steps == [false, true] {
                            chunk.emit(Op::Cadr);
                        } else if steps == [false, false, true] {
                            chunk.emit(Op::Caddr);
                        } else {
                            for &is_car in steps {
                                chunk.emit(if is_car { Op::Car } else { Op::Cdr });
                            }
                        }
                    }
                    CompileOp::Car
                    | CompileOp::Cdr
                    | CompileOp::Consp
                    | CompileOp::Listp
                    | CompileOp::Last
                    | CompileOp::Length
                    | CompileOp::CharCode
                    | CompileOp::CodeChar
                    | CompileOp::FillPointer
                    | CompileOp::Nreverse
                    | CompileOp::Reverse
                    | CompileOp::CopyList
                        if items.len() == 2 =>
                    {
                        let op = match compile_op {
                            CompileOp::Car => Op::Car,
                            CompileOp::Cdr => Op::Cdr,
                            CompileOp::Consp => Op::Consp,
                            CompileOp::Listp => Op::Listp,
                            CompileOp::Last => Op::Last1,
                            CompileOp::Length => Op::Length,
                            CompileOp::CharCode => Op::CharCode,
                            CompileOp::CodeChar => Op::CodeChar,
                            CompileOp::FillPointer => Op::FillPointer,
                            CompileOp::Nreverse => Op::Nreverse,
                            CompileOp::Reverse => Op::Reverse,
                            CompileOp::CopyList => Op::CopyList,
                            _ => unreachable!(),
                        };
                        self.compile_unary_op(items[1], op, chunk, scope, macro_env)?;
                    }
                    CompileOp::Aref if items.len() == 3 => {
                        self.compile_binary_op(
                            items[1],
                            items[2],
                            Op::Aref,
                            chunk,
                            scope,
                            macro_env,
                        )?;
                    }
                    CompileOp::Nth if items.len() == 3 => {
                        self.compile_binary_op(
                            items[1],
                            items[2],
                            Op::Nth,
                            chunk,
                            scope,
                            macro_env,
                        )?;
                    }
                    CompileOp::Assoc if items.len() == 3 => {
                        self.compile_binary_op(
                            items[1],
                            items[2],
                            Op::Assoc,
                            chunk,
                            scope,
                            macro_env,
                        )?;
                    }
                    CompileOp::Logbitp if items.len() == 3 => {
                        self.compile_binary_op(
                            items[1],
                            items[2],
                            Op::Logbitp,
                            chunk,
                            scope,
                            macro_env,
                        )?;
                    }
                    CompileOp::Schar if items.len() == 3 => {
                        self.compile_binary_op(
                            items[1],
                            items[2],
                            Op::Schar,
                            chunk,
                            scope,
                            macro_env,
                        )?;
                    }
                    CompileOp::CharEq if items.len() == 3 => {
                        self.compile_expr(items[1], chunk, scope, macro_env)?;
                        self.compile_expr(items[2], chunk, scope, macro_env)?;
                        chunk.emit(Op::CharEq2);
                        scope.stack_depth -= 1;
                    }
                    CompileOp::CharEq
                        if items.len() == 4 && items[2].as_symbol_raw().is_some() =>
                    {
                        let base_depth = scope.stack_depth;
                        self.compile_expr(items[1], chunk, scope, macro_env)?;
                        self.compile_expr(items[2], chunk, scope, macro_env)?;
                        chunk.emit(Op::CharEq2);
                        chunk.emit(Op::Dup);
                        let fail_j = chunk.emit(Op::JumpIfNil(0));
                        chunk.emit(Op::Pop);
                        scope.stack_depth = base_depth;
                        self.compile_expr(items[2], chunk, scope, macro_env)?;
                        self.compile_expr(items[3], chunk, scope, macro_env)?;
                        chunk.emit(Op::CharEq2);
                        let fail_pc = chunk.code.len() as u32;
                        chunk.code[fail_j] = Op::JumpIfNil(fail_pc);
                        scope.stack_depth = base_depth + 1;
                    }
                    CompileOp::CharNe if items.len() == 3 => {
                        self.compile_expr(items[1], chunk, scope, macro_env)?;
                        self.compile_expr(items[2], chunk, scope, macro_env)?;
                        chunk.emit(Op::CharEq2);
                        chunk.emit(Op::Not);
                        scope.stack_depth -= 1;
                    }
                    CompileOp::CharCmp(cmp) if items.len() == 3 => {
                        if let Some(ch) = items[1].as_char() {
                            let idx = chunk.add_const(Value::from_fixnum(ch as i64));
                            chunk.emit(Op::Const(idx));
                            scope.stack_depth += 1;
                        } else {
                            self.compile_expr(items[1], chunk, scope, macro_env)?;
                            chunk.emit(Op::CharCode);
                        }
                        if let Some(ch) = items[2].as_char() {
                            let idx = chunk.add_const(Value::from_fixnum(ch as i64));
                            chunk.emit(Op::Const(idx));
                            scope.stack_depth += 1;
                        } else {
                            self.compile_expr(items[2], chunk, scope, macro_env)?;
                            chunk.emit(Op::CharCode);
                        }
                        chunk.emit(match cmp {
                            CmpKind::Lt => Op::Lt2,
                            CmpKind::Le => Op::Le2,
                            CmpKind::Gt => Op::Gt2,
                            CmpKind::Ge => Op::Ge2,
                        });
                        scope.stack_depth -= 1;
                    }
                    CompileOp::CharCmp(cmp)
                        if items.len() == 4 && items[2].as_symbol_raw().is_some() =>
                    {
                        let cmp_op = match cmp {
                            CmpKind::Lt => Op::Lt2,
                            CmpKind::Le => Op::Le2,
                            CmpKind::Gt => Op::Gt2,
                            CmpKind::Ge => Op::Ge2,
                        };
                        let base_depth = scope.stack_depth;
                        if let Some(ch) = items[1].as_char() {
                            let idx = chunk.add_const(Value::from_fixnum(ch as i64));
                            chunk.emit(Op::Const(idx));
                            scope.stack_depth += 1;
                        } else {
                            self.compile_expr(items[1], chunk, scope, macro_env)?;
                            chunk.emit(Op::CharCode);
                        }
                        self.compile_expr(items[2], chunk, scope, macro_env)?;
                        chunk.emit(Op::CharCode);
                        chunk.emit(cmp_op);
                        chunk.emit(Op::Dup);
                        let fail_j = chunk.emit(Op::JumpIfNil(0));
                        chunk.emit(Op::Pop);
                        scope.stack_depth = base_depth;
                        self.compile_expr(items[2], chunk, scope, macro_env)?;
                        chunk.emit(Op::CharCode);
                        if let Some(ch) = items[3].as_char() {
                            let idx = chunk.add_const(Value::from_fixnum(ch as i64));
                            chunk.emit(Op::Const(idx));
                            scope.stack_depth += 1;
                        } else {
                            self.compile_expr(items[3], chunk, scope, macro_env)?;
                            chunk.emit(Op::CharCode);
                        }
                        chunk.emit(cmp_op);
                        let fail_pc = chunk.code.len() as u32;
                        chunk.code[fail_j] = Op::JumpIfNil(fail_pc);
                        scope.stack_depth = base_depth + 1;
                    }
                    CompileOp::StrEq if items.len() == 3 => {
                        self.compile_expr(items[1], chunk, scope, macro_env)?;
                        self.compile_expr(items[2], chunk, scope, macro_env)?;
                        chunk.emit(Op::StrEq2);
                        scope.stack_depth -= 1;
                    }
                    CompileOp::CharCase { up } if items.len() == 2 => {
                        self.compile_expr(items[1], chunk, scope, macro_env)?;
                        chunk.emit(Op::CharCase { up });
                    }
                    CompileOp::CharPred(pred) if items.len() == 2 => {
                        self.compile_expr(items[1], chunk, scope, macro_env)?;
                        chunk.emit(Op::CharPred(pred));
                    }
                    CompileOp::Position
                    | CompileOp::VectorPush
                    | CompileOp::VectorPushExtend
                    | CompileOp::Gethash
                    | CompileOp::Values
                    | CompileOp::ConcatStr
                    | CompileOp::Subseq
                        if self.try_compile_collection_op(
                            compile_op, &items, chunk, scope, macro_env,
                        )? => {}
                    CompileOp::Ash if items.len() == 3 => {
                        self.compile_expr(items[1], chunk, scope, macro_env)?;
                        self.compile_expr(items[2], chunk, scope, macro_env)?;
                        chunk.emit(Op::Ash);
                        scope.stack_depth -= 1;
                    }
                    CompileOp::Logand => match items.len() {
                        1 => {
                            let c = chunk.add_const(Value::from_fixnum(-1));
                            chunk.emit(Op::Const(c));
                            scope.stack_depth += 1;
                        }
                        2 => {
                            self.compile_expr(items[1], chunk, scope, macro_env)?;
                        }
                        _ => {
                            self.compile_expr(items[1], chunk, scope, macro_env)?;
                            for &arg in &items[2..] {
                                self.compile_expr(arg, chunk, scope, macro_env)?;
                                chunk.emit(Op::Logand2);
                                scope.stack_depth -= 1;
                            }
                        }
                    },
                    CompileOp::Logior => match items.len() {
                        1 => {
                            let c = chunk.add_const(Value::from_fixnum(0));
                            chunk.emit(Op::Const(c));
                            scope.stack_depth += 1;
                        }
                        2 => {
                            self.compile_expr(items[1], chunk, scope, macro_env)?;
                        }
                        _ => {
                            self.compile_expr(items[1], chunk, scope, macro_env)?;
                            for &arg in &items[2..] {
                                self.compile_expr(arg, chunk, scope, macro_env)?;
                                chunk.emit(Op::Logior2);
                                scope.stack_depth -= 1;
                            }
                        }
                    },
                    CompileOp::Logxor => match items.len() {
                        1 => {
                            let c = chunk.add_const(Value::from_fixnum(0));
                            chunk.emit(Op::Const(c));
                            scope.stack_depth += 1;
                        }
                        2 => {
                            self.compile_expr(items[1], chunk, scope, macro_env)?;
                        }
                        _ => {
                            self.compile_expr(items[1], chunk, scope, macro_env)?;
                            for &arg in &items[2..] {
                                self.compile_expr(arg, chunk, scope, macro_env)?;
                                chunk.emit(Op::Logxor2);
                                scope.stack_depth -= 1;
                            }
                        }
                    },
                    CompileOp::Mod if items.len() == 3 => {
                        self.compile_expr(items[1], chunk, scope, macro_env)?;
                        self.compile_expr(items[2], chunk, scope, macro_env)?;
                        chunk.emit(Op::Mod2);
                        scope.stack_depth -= 1;
                    }
                    CompileOp::Rem if items.len() == 3 => {
                        self.compile_expr(items[1], chunk, scope, macro_env)?;
                        self.compile_expr(items[2], chunk, scope, macro_env)?;
                        chunk.emit(Op::Rem2);
                        scope.stack_depth -= 1;
                    }
                    CompileOp::Truncate
                    | CompileOp::Floor
                    | CompileOp::Abs
                    | CompileOp::Lognot
                    | CompileOp::Atom
                    | CompileOp::Symbolp
                    | CompileOp::Integerp => {
                        self.compile_extra_cl_op(
                            compile_op, &items, chunk, scope, macro_env, form,
                        )?;
                    }
                    CompileOp::Zerop if items.len() == 2 => {
                        self.compile_expr(items[1], chunk, scope, macro_env)?;
                        chunk.emit(Op::Zerop);
                    }
                    CompileOp::Evenp if items.len() == 2 => {
                        self.compile_expr(items[1], chunk, scope, macro_env)?;
                        let one = chunk.add_const(Value::from_fixnum(1));
                        chunk.emit(Op::Const(one));
                        scope.stack_depth += 1;
                        chunk.emit(Op::Logand2);
                        scope.stack_depth -= 1;
                        chunk.emit(Op::Zerop);
                    }
                    CompileOp::Oddp if items.len() == 2 => {
                        self.compile_expr(items[1], chunk, scope, macro_env)?;
                        let one = chunk.add_const(Value::from_fixnum(1));
                        chunk.emit(Op::Const(one));
                        scope.stack_depth += 1;
                        chunk.emit(Op::Logand2);
                        scope.stack_depth -= 1;
                        chunk.emit(Op::Zerop);
                        chunk.emit(Op::Not);
                    }
                    CompileOp::Reduce if items.len() == 3 || items.len() == 5 => {
                        let init_pair = if items.len() == 5 {
                            Some((items[3], items[4]))
                        } else {
                            None
                        };
                        self.compile_reduce_hof(
                            sym, items[1], items[2], init_pair, chunk, scope, macro_env,
                        )?;
                    }
                    CompileOp::Minusp if items.len() == 2 => {
                        self.compile_expr(items[1], chunk, scope, macro_env)?;
                        chunk.emit(Op::Minusp);
                    }
                    CompileOp::Plusp if items.len() == 2 => {
                        self.compile_expr(items[1], chunk, scope, macro_env)?;
                        chunk.emit(Op::Plusp);
                    }
                    CompileOp::Typep
                        if items.len() == 3 && self.quoted_const_arg(items[2]).is_some() =>
                    {
                        let ty_spec = self.quoted_const_arg(items[2]).expect("checked above");
                        self.compile_expr(items[1], chunk, scope, macro_env)?;
                        let tc = chunk.add_const(ty_spec);
                        chunk.emit(Op::TypepConst(tc));
                    }
                    CompileOp::Member
                        if items.len() == 3 && self.quoted_member_tails(items[2]).is_some() =>
                    {
                        let pairs = self.quoted_member_tails(items[2]).expect("checked above");
                        let saved_depth = scope.stack_depth;
                        self.compile_expr(items[1], chunk, scope, macro_env)?;
                        if pairs.is_empty() {
                            chunk.emit(Op::Pop);
                            chunk.emit(Op::Nil);
                            scope.stack_depth = saved_depth + 1;
                        } else {
                            let val_slot = saved_depth;
                            let mut hit_jumps = Vec::with_capacity(pairs.len());
                            for (elem, tail) in pairs {
                                chunk.emit(Op::GetLocal(val_slot));
                                let ec = chunk.add_const(elem);
                                chunk.emit(Op::Const(ec));
                                chunk.emit(Op::Eql2);
                                let j_miss = chunk.emit(Op::JumpIfNil(0));
                                chunk.emit(Op::Pop);
                                let tc = chunk.add_const(tail);
                                chunk.emit(Op::Const(tc));
                                hit_jumps.push(chunk.emit(Op::Jump(0)));
                                let next_pc = chunk.code.len() as u32;
                                chunk.code[j_miss] = Op::JumpIfNil(next_pc);
                            }
                            chunk.emit(Op::Pop);
                            chunk.emit(Op::Nil);
                            let end_pc = chunk.code.len() as u32;
                            for j in hit_jumps {
                                chunk.code[j] = Op::Jump(end_pc);
                            }
                            scope.stack_depth = saved_depth + 1;
                        }
                    }
                    CompileOp::Member | CompileOp::Max | CompileOp::Min if items.len() == 3 => {
                        let op = match compile_op {
                            CompileOp::Member => Op::Member2,
                            CompileOp::Max => Op::Max2,
                            _ => Op::Min2,
                        };
                        self.compile_expr(items[1], chunk, scope, macro_env)?;
                        self.compile_expr(items[2], chunk, scope, macro_env)?;
                        chunk.emit(op);
                        scope.stack_depth -= 1;
                    }
                    CompileOp::Rplaca | CompileOp::Rplacd if items.len() == 3 => {
                        let op = if matches!(compile_op, CompileOp::Rplaca) {
                            Op::SetCar
                        } else {
                            Op::SetCdr
                        };
                        // Eval cons first, dup to preserve return value, eval new-val, mutate, pop new-val.
                        self.compile_expr(items[1], chunk, scope, macro_env)?;
                        chunk.emit(Op::Dup);
                        scope.stack_depth += 1;
                        self.compile_expr(items[2], chunk, scope, macro_env)?;
                        chunk.emit(op);
                        scope.stack_depth -= 1;
                        chunk.emit(Op::Pop);
                        scope.stack_depth -= 1;
                    }
                    CompileOp::Funcall => {
                        if items.len() < 2 {
                            return Err(self.make_error(
                                "PROGRAM-ERROR",
                                "FUNCALL requires a function argument",
                                form,
                            ));
                        }
                        let base_depth = scope.stack_depth;
                        self.compile_expr(items[1], chunk, scope, macro_env)?;
                        for &arg in &items[2..] {
                            self.compile_expr(arg, chunk, scope, macro_env)?;
                        }
                        chunk.emit(Op::CallIndirect((items.len() - 2) as u8));
                        scope.stack_depth = base_depth + 1;
                    }
                    CompileOp::Bailout => {
                        return Err(self.make_error(
                            "COMPILE-BAILOUT",
                            "Form stays in Tier-0 AST",
                            form,
                        ));
                    }
                    _ => {
                        let base_depth = scope.stack_depth;
                        let argc = (items.len() - 1) as u8;
                        if let Some(binding) = scope.resolve_local_fn(sym).cloned() {
                            match binding {
                                LocalFnBinding::Closure { slot, boxed } => {
                                    chunk.emit(if boxed {
                                        Op::GetCellLocal(slot)
                                    } else {
                                        Op::GetLocal(slot)
                                    });
                                    scope.stack_depth += 1;
                                    for &arg in &items[1..] {
                                        self.compile_expr(arg, chunk, scope, macro_env)?;
                                    }
                                    chunk.emit(Op::CallIndirect(argc));
                                }
                                LocalFnBinding::Inline(inline_fn) => {
                                    let min_a = inline_fn.params.required.len();
                                    let max_a = min_a + inline_fn.params.optional.len();
                                    let n_args = items.len() - 1;
                                    if n_args < min_a || n_args > max_a {
                                        return Err(self.make_error(
                                            "PROGRAM-ERROR",
                                            "Invalid argument count for local FLET/LABELS function",
                                            form,
                                        ));
                                    }
                                    if scope.inline_call_depth >= 8 {
                                        return Err(self.make_error(
                                            "COMPILE-BAILOUT",
                                            "Deeply nested local inline call stays in Tier-0",
                                            form,
                                        ));
                                    }
                                    self.compile_inline_local_call(
                                        *inline_fn,
                                        &items[1..],
                                        chunk,
                                        scope,
                                        macro_env,
                                    )?;
                                    return Ok(());
                                }
                            }
                        } else if scope.self_fn_sym == Some(sym) {
                            for &arg in &items[1..] {
                                self.compile_expr(arg, chunk, scope, macro_env)?;
                            }
                            chunk.emit(Op::CallSelf(argc));
                        } else if items.len() >= 3
                            && self.try_compile_apply_direct(
                                sym,
                                &items,
                                base_depth,
                                chunk,
                                scope,
                                macro_env,
                            )?
                        {
                            // Emitted directly as `Op::CallIndirect(total_argc)`.
                        } else if let Some(inline_fn) = scope.resolve_parent_inline_fn(sym) {
                            let min_a = inline_fn.params.required.len();
                            let max_a = min_a + inline_fn.params.optional.len();
                            let n_args = items.len() - 1;
                            if n_args < min_a || n_args > max_a {
                                return Err(self.make_error(
                                    "PROGRAM-ERROR",
                                    "Invalid argument count for local FLET/LABELS function",
                                    form,
                                ));
                            }
                            if scope.inline_call_depth >= 8 {
                                return Err(self.make_error(
                                    "COMPILE-BAILOUT",
                                    "Deeply nested local inline call stays in Tier-0",
                                    form,
                                ));
                            }
                            self.compile_inline_local_call(
                                *inline_fn,
                                &items[1..],
                                chunk,
                                scope,
                                macro_env,
                            )?;
                            return Ok(());
                        } else {
                            match scope.resolve_or_capture(sym, true) {
                                Ok(Some(VarLoc::Upval(up_idx))) => {
                                    chunk.emit(Op::GetUpval(up_idx));
                                    scope.stack_depth += 1;
                                    for &arg in &items[1..] {
                                        self.compile_expr(arg, chunk, scope, macro_env)?;
                                    }
                                    chunk.emit(Op::CallIndirect(argc));
                                }
                                Ok(Some(VarLoc::Local { slot, boxed })) => {
                                    chunk.emit(if boxed {
                                        Op::GetCellLocal(slot)
                                    } else {
                                        Op::GetLocal(slot)
                                    });
                                    scope.stack_depth += 1;
                                    for &arg in &items[1..] {
                                        self.compile_expr(arg, chunk, scope, macro_env)?;
                                    }
                                    chunk.emit(Op::CallIndirect(argc));
                                }
                                Ok(None) => {
                                    if self.try_compile_maphash_collect(
                                        sym,
                                        &items[1..],
                                        chunk,
                                        scope,
                                        macro_env,
                                    )? {
                                        return Ok(());
                                    }
                                    if self.try_compile_global_inline_call(
                                        sym,
                                        &items[1..],
                                        chunk,
                                        scope,
                                        macro_env,
                                    )? {
                                        return Ok(());
                                    }
                                    if self.heap.symbols.name(sym) == "PARSE-INTEGER"
                                        && items.len() == 2
                                        && let Ok(sub_items) = self.heap.list_to_vec(items[1])
                                        && matches!(sub_items.len(), 3 | 4)
                                        && let Some(sub_raw) = sub_items[0].as_symbol_raw()
                                        && self.heap.symbols.name(SymbolId(sub_raw)) == "SUBSEQ"
                                        && let Some(kw_pkg) = self.heap.symbols.find_package("KEYWORD")
                                    {
                                        // Range-fusion transform:
                                        // `(parse-integer (subseq s a b))` -> `(parse-integer s :start a :end b)`
                                        let kw_start = Value::from_symbol_raw(
                                            self.heap.symbols.intern_in(kw_pkg, "START").0,
                                        );
                                        let kw_end = Value::from_symbol_raw(
                                            self.heap.symbols.intern_in(kw_pkg, "END").0,
                                        );
                                        self.compile_expr(sub_items[1], chunk, scope, macro_env)?;
                                        let c_start = chunk.add_const(kw_start);
                                        chunk.emit(Op::Const(c_start));
                                        scope.stack_depth += 1;
                                        self.compile_expr(sub_items[2], chunk, scope, macro_env)?;
                                        let final_argc = if sub_items.len() == 4 {
                                            let c_end = chunk.add_const(kw_end);
                                            chunk.emit(Op::Const(c_end));
                                            scope.stack_depth += 1;
                                            self.compile_expr(sub_items[3], chunk, scope, macro_env)?;
                                            5
                                        } else {
                                            3
                                        };
                                        chunk.emit(Op::CallGlobal {
                                            sym,
                                            argc: final_argc,
                                        });
                                    } else {
                                        for &arg in &items[1..] {
                                            self.compile_expr(arg, chunk, scope, macro_env)?;
                                        }
                                        chunk.emit(Op::CallGlobal { sym, argc });
                                    }
                                }
                                Err(()) => {
                                    return Err(self.make_error(
                                        "COMPILE-BAILOUT",
                                        "Unboxed local function capture stays in Tier-0 AST",
                                        form,
                                    ));
                                }
                            }
                        }
                        scope.stack_depth = base_depth + 1;
                    }
                }
                Ok(())
            }
            Tag::Unbound => Err(self.make_error("UNBOUND-VALUE", "Unbound value", form)),
        }
    }

    fn bind_inline_param_slot(
        &self,
        sym: SymbolId,
        slot: u16,
        chunk: &mut BytecodeChunk,
        scope: &mut CompilerScope,
    ) {
        if scope.is_special(self, sym) {
            chunk.emit(Op::GetLocal(slot));
            chunk.emit(Op::BindDynamic(sym));
            scope.dyn_depth += 1;
            scope.mark_special(sym);
        } else {
            scope.bind_local_at(sym, slot, false, chunk.code.len() as u32);
        }
    }

    fn compile_inline_local_call(
        &mut self,
        inline_fn: LocalInlineFn,
        arg_forms: &[Value],
        chunk: &mut BytecodeChunk,
        scope: &mut CompilerScope,
        macro_env: &mut LexicalEnv,
    ) -> Result<(), ControlSignal> {
        let saved_depth = scope.stack_depth;
        for &arg in arg_forms {
            self.compile_expr(arg, chunk, scope, macro_env)?;
        }

        scope.inline_call_depth += 1;
        let orig_locals = std::mem::replace(&mut scope.locals, inline_fn.env_locals);
        let orig_active_dbg = std::mem::take(&mut scope.active_debug_locals);
        let orig_var_shadows = std::mem::replace(&mut scope.var_shadows, inline_fn.env_var_shadows);
        let orig_local_fns = std::mem::replace(&mut scope.local_fns, inline_fn.env_local_fns);
        let orig_self_fn = scope.self_fn_sym.take();
        let split_b = inline_fn.def_blocks_len.min(scope.blocks.len());
        let tail_blocks = scope.blocks.split_off(split_b);
        let split_t = inline_fn.def_tags_len.min(scope.tagbody_tags.len());
        let tail_tags = scope.tagbody_tags.split_off(split_t);
        let saved_dyn = scope.dyn_depth;

        let req_count = inline_fn.params.required.len();
        for (i, pat) in inline_fn.params.required.iter().enumerate() {
            if let ParamPattern::Symbol(p_sym) = *pat {
                let slot = saved_depth + i as u16;
                self.bind_inline_param_slot(p_sym, slot, chunk, scope);
            }
        }
        let argc = arg_forms.len();
        for (i, opt) in inline_fn.params.optional.iter().enumerate() {
            let ParamPattern::Symbol(opt_sym) = opt.pattern else {
                continue;
            };
            if req_count + i < argc {
                let slot = saved_depth + (req_count + i) as u16;
                self.bind_inline_param_slot(opt_sym, slot, chunk, scope);
                if let Some(sp_sym) = opt.supplied_p {
                    let sp_slot = scope.stack_depth;
                    chunk.emit(Op::True);
                    scope.stack_depth += 1;
                    self.bind_inline_param_slot(sp_sym, sp_slot, chunk, scope);
                }
            } else {
                self.compile_expr(opt.default, chunk, scope, macro_env)?;
                let slot = scope.stack_depth - 1;
                self.bind_inline_param_slot(opt_sym, slot, chunk, scope);
                if let Some(sp_sym) = opt.supplied_p {
                    let sp_slot = scope.stack_depth;
                    chunk.emit(Op::Nil);
                    scope.stack_depth += 1;
                    self.bind_inline_param_slot(sp_sym, sp_slot, chunk, scope);
                }
            }
        }

        scope
            .blocks
            .push((inline_fn.sym, Vec::new(), saved_depth, saved_dyn));
        self.compile_sequence(&inline_fn.body, chunk, scope, macro_env)?;
        let (_, exit_jumps, _, _) = scope.blocks.pop().unwrap();
        Self::emit_unwind_dynamic(scope.dyn_depth, saved_dyn, chunk);
        if scope.stack_depth > saved_depth + 1 {
            chunk.emit(Op::TrimLocals(saved_depth));
        }
        let end_pc = chunk.code.len() as u32;
        for j in exit_jumps {
            chunk.code[j] = Op::Jump(end_pc);
        }

        scope.dyn_depth = saved_dyn;
        scope.stack_depth = saved_depth + 1;
        for dbg_idx in scope.active_debug_locals.drain(..) {
            if let Some(entry) = scope.debug_locals.get_mut(dbg_idx)
                && entry.end_pc == u32::MAX
            {
                entry.end_pc = end_pc;
            }
        }
        scope.active_debug_locals = orig_active_dbg;
        scope.locals = orig_locals;
        scope.var_shadows = orig_var_shadows;
        scope.local_fns = orig_local_fns;
        scope.self_fn_sym = orig_self_fn;
        scope.blocks.extend(tail_blocks);
        scope.tagbody_tags.extend(tail_tags);
        scope.inline_call_depth -= 1;
        Ok(())
    }

    fn ast_references_sym(forms: &[Value], heap: &Heap, sym: SymbolId) -> bool {
        let mut stack: Vec<Value> = forms.to_vec();
        let mut budget = 64_usize;
        while let Some(v) = stack.pop() {
            if budget == 0 {
                return true;
            }
            budget -= 1;
            if let Some(sr) = v.as_symbol_raw()
                && SymbolId(sr) == sym
            {
                return true;
            }
            let mut cur = v;
            while let Some(c) = cur.as_cons() {
                stack.push(heap.conses.car(c));
                cur = heap.conses.cdr(c);
            }
        }
        false
    }

    /// General compile-time fusion for hash-table collector patterns:
    /// 1. `(maphash (lambda (k v) (declare ...) (push k|v acc)) table)`
    /// 2. `(maphash (lambda (k v) (declare ...) (setq acc (cons k|v acc))) table)`
    /// 3. `(<inline-wrapper> (lambda (x) (declare ...) (push x acc)) table)`
    ///    where `<inline-wrapper>` is `(declaim (inline ...))` with a single-form body
    ///    `(maphash (lambda (k v) (declare ...) (funcall fn k|v)) table)`.
    ///
    /// Eliminates nested closure allocation, boxed cell allocation, and `MAPHASH`
    /// trampoline overhead while preserving exact ANSI `MAPHASH` order and return value (`NIL`).
    fn try_compile_maphash_collect(
        &mut self,
        sym: SymbolId,
        arg_forms: &[Value],
        chunk: &mut BytecodeChunk,
        scope: &mut CompilerScope,
        macro_env: &mut LexicalEnv,
    ) -> Result<bool, ControlSignal> {
        if arg_forms.len() != 2
            || scope.is_notinline(sym)
            || self.inline_hints.get(&sym) == Some(&false)
        {
            return Ok(false);
        }
        let Some(cl_maphash) = self.heap.symbols.find_in(self.heap.symbols.cl_pkg, "MAPHASH")
        else {
            return Ok(false);
        };
        if self.maphash_collect_keys_idx == u32::MAX || self.maphash_collect_vals_idx == u32::MAX {
            return Ok(false);
        }

        // Helper: strip leading `(DECLARE ...)` forms from a body slice.
        let strip_decls = |forms: &[Value], heap: &Heap| -> Option<Value> {
            let mut idx = 0;
            while idx < forms.len() {
                let Some(c) = forms[idx].as_cons() else {
                    break;
                };
                let h = heap.conses.car(c);
                if let Some(hs) = h.as_symbol_raw()
                    && heap.symbols.name(SymbolId(hs)) == "DECLARE"
                {
                    idx += 1;
                    continue;
                }
                break;
            }
            if forms.len() - idx == 1 {
                Some(forms[idx])
            } else {
                None
            }
        };

        // Helper: extract `(lambda (<params>...) <body>)` -> (param_syms, single_body_form).
        let parse_simple_lambda = |val: Value, expected_arity: usize, heap: &Heap| -> Option<(Vec<SymbolId>, Value)> {
            let items = heap.list_to_vec(val).ok()?;
            if items.len() < 3 {
                return None;
            }
            let h = items[0].as_symbol_raw()?;
            if heap.symbols.name(SymbolId(h)) != "LAMBDA" {
                return None;
            }
            let params = heap.list_to_vec(items[1]).ok()?;
            if params.len() != expected_arity {
                return None;
            }
            let mut psyms = Vec::with_capacity(expected_arity);
            for p in params {
                let ps = p.as_symbol_raw()?;
                psyms.push(SymbolId(ps));
            }
            let body = strip_decls(&items[2..], heap)?;
            Some((psyms, body))
        };

        // Helper: match `(push <item_sym> <acc_sym>)` or `(setq <acc_sym> (cons <item_sym> <acc_sym>))`.
        let match_push_acc = |form: Value, heap: &Heap| -> Option<(SymbolId, SymbolId)> {
            let parts = heap.list_to_vec(form).ok()?;
            let head_raw = parts.first()?.as_symbol_raw()?;
            let head_name = heap.symbols.name(SymbolId(head_raw));
            if head_name == "PUSH" && parts.len() == 3 {
                let item = SymbolId(parts[1].as_symbol_raw()?);
                let acc = SymbolId(parts[2].as_symbol_raw()?);
                return Some((item, acc));
            }
            if head_name == "SETQ" && parts.len() == 3 {
                let acc = SymbolId(parts[1].as_symbol_raw()?);
                let rhs = heap.list_to_vec(parts[2]).ok()?;
                if rhs.len() == 3
                    && let Some(ch) = rhs[0].as_symbol_raw()
                    && heap.symbols.name(SymbolId(ch)) == "CONS"
                    && let Some(item_r) = rhs[1].as_symbol_raw()
                    && rhs[2].as_symbol_raw() == Some(acc.0)
                {
                    return Some((SymbolId(item_r), acc));
                }
            }
            None
        };

        let collect_mode: Option<(bool, SymbolId)> = if sym == cl_maphash {
            // Direct `(maphash (lambda (k v) (push k|v acc)) table)`
            let Some((psyms, body)) = parse_simple_lambda(arg_forms[0], 2, &self.heap) else {
                return Ok(false);
            };
            let k_sym = psyms[0];
            let v_sym = psyms[1];
            let Some((item_sym, acc_sym)) = match_push_acc(body, &self.heap) else {
                return Ok(false);
            };
            if acc_sym == k_sym || acc_sym == v_sym {
                return Ok(false);
            }
            if item_sym == k_sym {
                Some((true, acc_sym))
            } else if item_sym == v_sym {
                Some((false, acc_sym))
            } else {
                None
            }
        } else if self.inline_hints.get(&sym) == Some(&true) {
            // Inline 2-arg wrapper like `maphash-keys` / `maphash-values`:
            // `(defun f (fn tbl) (maphash (lambda (k v) (declare ...) (funcall fn k|v)) tbl))`
            let Some(&c_idx) = self.inline_source_closures.get(&sym) else {
                return Ok(false);
            };
            let cur_fn = self.heap.symbols.get(sym).function;
            let matches_source = cur_fn == Value::from_function(0, c_idx)
                || matches!(
                    cur_fn.as_function(),
                    Some((2, bc)) if self.closures.get(c_idx as usize).and_then(|c| c.compiled_bc) == Some(bc)
                );
            if !matches_source {
                return Ok(false);
            }
            let Some(cl) = self.closures.get(c_idx as usize) else {
                return Ok(false);
            };
            if !cl.upval_cells.is_empty()
                || !cl.env.is_empty()
                || !cl.params.optional.is_empty()
                || cl.params.rest.is_some()
                || cl.params.has_keys
                || !cl.params.keys.is_empty()
                || !cl.params.aux.is_empty()
                || cl.params.required.len() != 2
            {
                return Ok(false);
            }
            let (ParamPattern::Symbol(fn_param), ParamPattern::Symbol(tbl_param)) =
                (&cl.params.required[0], &cl.params.required[1])
            else {
                return Ok(false);
            };
            let Some(wrap_body) = strip_decls(&cl.body, &self.heap) else {
                return Ok(false);
            };
            let Ok(call_parts) = self.heap.list_to_vec(wrap_body) else {
                return Ok(false);
            };
            if call_parts.len() != 3
                || call_parts[0].as_symbol_raw() != Some(cl_maphash.0)
                || call_parts[2].as_symbol_raw() != Some(tbl_param.0)
            {
                return Ok(false);
            }
            let Some((w_params, w_body)) = parse_simple_lambda(call_parts[1], 2, &self.heap) else {
                return Ok(false);
            };
            let Ok(fc_parts) = self.heap.list_to_vec(w_body) else {
                return Ok(false);
            };
            if fc_parts.len() != 3
                || fc_parts[0].as_symbol_raw().is_none_or(|sr| self.heap.symbols.name(SymbolId(sr)) != "FUNCALL")
                || fc_parts[1].as_symbol_raw() != Some(fn_param.0)
            {
                return Ok(false);
            }
            let Some(sel_raw) = fc_parts[2].as_symbol_raw() else {
                return Ok(false);
            };
            let is_keys = if sel_raw == w_params[0].0 {
                true
            } else if sel_raw == w_params[1].0 {
                false
            } else {
                return Ok(false);
            };
            // Now match user callback `(lambda (x) (declare ...) (push x acc))`.
            let Some((cb_params, cb_body)) = parse_simple_lambda(arg_forms[0], 1, &self.heap) else {
                return Ok(false);
            };
            let Some((item_sym, acc_sym)) = match_push_acc(cb_body, &self.heap) else {
                return Ok(false);
            };
            if item_sym != cb_params[0] || acc_sym == cb_params[0] {
                return Ok(false);
            }
            Some((is_keys, acc_sym))
        } else {
            None
        };

        let Some((is_keys, acc_sym)) = collect_mode else {
            return Ok(false);
        };
        let rucl_pkg = self
            .heap
            .symbols
            .find_package("RUCL")
            .unwrap_or_else(|| self.heap.symbols.make_package("RUCL", &[], &[]));
        let helper_name = if is_keys {
            "%MAPHASH-COLLECT-KEYS"
        } else {
            "%MAPHASH-COLLECT-VALUES"
        };
        let Some(helper_sym) = self.heap.symbols.find_in(rucl_pkg, helper_name) else {
            return Ok(false);
        };
        let acc_is_special = scope.is_special(self, acc_sym);
        let acc_loc = if acc_is_special {
            None
        } else {
            match scope.resolve_or_capture(acc_sym, false) {
                Ok(loc) => loc,
                Err(()) => return Ok(false),
            }
        };

        // Compile `table` and current `acc`, call helper, store back into `acc`, return `NIL`.
        self.compile_expr(arg_forms[1], chunk, scope, macro_env)?;
        match acc_loc {
            Some(VarLoc::Local { slot, boxed }) => {
                chunk.emit(if boxed {
                    Op::GetCellLocal(slot)
                } else {
                    Op::GetLocal(slot)
                });
            }
            Some(VarLoc::Upval(up_idx)) => {
                chunk.emit(Op::GetUpval(up_idx));
            }
            None => {
                chunk.emit(Op::GetGlobal(acc_sym));
            }
        }
        scope.stack_depth += 1;
        chunk.emit(Op::CallGlobal {
            sym: helper_sym,
            argc: 2,
        });
        scope.stack_depth -= 1; // pops 2, pushes 1
        match acc_loc {
            Some(VarLoc::Local { slot, boxed }) => {
                chunk.emit(if boxed {
                    Op::SetCellLocal(slot)
                } else {
                    Op::SetLocal(slot)
                });
            }
            Some(VarLoc::Upval(up_idx)) => {
                chunk.emit(Op::SetUpval(up_idx));
            }
            None => {
                chunk.emit(Op::SetGlobal(acc_sym));
            }
        }
        chunk.emit(Op::Pop);
        let nil_idx = chunk.add_const(Value::NIL);
        chunk.emit(Op::Const(nil_idx));
        Ok(true)
    }

    fn try_compile_global_inline_call(
        &mut self,
        sym: SymbolId,
        arg_forms: &[Value],
        chunk: &mut BytecodeChunk,
        scope: &mut CompilerScope,
        macro_env: &mut LexicalEnv,
    ) -> Result<bool, ControlSignal> {
        if self.inline_hints.get(&sym) != Some(&true)
            || scope.inline_call_depth >= 4
            || scope.self_fn_sym == Some(sym)
        {
            return Ok(false);
        }
        let Some(&c_idx) = self.inline_source_closures.get(&sym) else {
            return Ok(false);
        };
        let cur_fn = self.heap.symbols.get(sym).function;
        let matches_source = cur_fn == Value::from_function(0, c_idx)
            || matches!(
                cur_fn.as_function(),
                Some((2, bc)) if self.closures.get(c_idx as usize).and_then(|c| c.compiled_bc) == Some(bc)
            );
        if !matches_source {
            return Ok(false);
        }
        let Some(cl) = self.closures.get(c_idx as usize) else {
            return Ok(false);
        };
        if !cl.upval_cells.is_empty()
            || !cl.env.is_empty()
            || !cl.params.optional.is_empty()
            || cl.params.rest.is_some()
            || cl.params.has_keys
            || !cl.params.keys.is_empty()
            || !cl.params.aux.is_empty()
            || cl.params.whole.is_some()
            || cl.params.environment.is_some()
            || cl.params.required.len() != arg_forms.len()
            || !cl
                .params
                .required
                .iter()
                .all(|p| matches!(p, ParamPattern::Symbol(_)))
            || cl.body.is_empty()
            || ast_has_special_or_closure(&cl.body, &self.heap, 32)
            || Self::ast_references_sym(&cl.body, &self.heap, sym)
        {
            return Ok(false);
        }
        let params_req = cl.params.required.clone();
        let body = cl.body.clone();

        let saved_depth = scope.stack_depth;
        for &arg in arg_forms {
            self.compile_expr(arg, chunk, scope, macro_env)?;
        }

        scope.inline_call_depth += 1;
        let orig_locals = std::mem::take(&mut scope.locals);
        let orig_active_dbg = std::mem::take(&mut scope.active_debug_locals);
        let orig_var_shadows = std::mem::take(&mut scope.var_shadows);
        let orig_local_fns = std::mem::take(&mut scope.local_fns);
        let orig_self_fn = scope.self_fn_sym.take();
        let orig_blocks = std::mem::take(&mut scope.blocks);
        let orig_tags = std::mem::take(&mut scope.tagbody_tags);
        let saved_dyn = scope.dyn_depth;

        for (i, pat) in params_req.iter().enumerate() {
            if let ParamPattern::Symbol(p_sym) = *pat {
                self.bind_inline_param_slot(p_sym, saved_depth + i as u16, chunk, scope);
            }
        }
        scope
            .blocks
            .push((sym, Vec::new(), saved_depth, saved_dyn));
        let inline_pc = chunk.code.len();
        self.compile_sequence(&body, chunk, scope, macro_env)?;
        let (_, exit_jumps, _, _) = scope.blocks.pop().unwrap();
        Self::emit_unwind_dynamic(scope.dyn_depth, saved_dyn, chunk);
        if scope.stack_depth > saved_depth + 1 {
            chunk.emit(Op::TrimLocals(saved_depth));
        }
        let end_pc = chunk.code.len() as u32;
        for j in exit_jumps {
            chunk.code[j] = Op::Jump(end_pc);
        }

        scope.dyn_depth = saved_dyn;
        scope.stack_depth = saved_depth + 1;
        for dbg_idx in scope.active_debug_locals.drain(..) {
            if let Some(entry) = scope.debug_locals.get_mut(dbg_idx)
                && entry.end_pc == u32::MAX
            {
                entry.end_pc = end_pc;
            }
        }
        scope.active_debug_locals = orig_active_dbg;
        scope.locals = orig_locals;
        scope.var_shadows = orig_var_shadows;
        scope.local_fns = orig_local_fns;
        scope.self_fn_sym = orig_self_fn;
        scope.blocks = orig_blocks;
        scope.tagbody_tags = orig_tags;
        scope.inline_call_depth -= 1;

        let caller_name = chunk.name.map_or_else(
            || "<LAMBDA>".to_string(),
            |s| self.heap.symbols.name(s).to_string(),
        );
        let callee_name = self.heap.symbols.name(sym).to_string();
        chunk.opt_notes.push(crate::compiler_opt::OptimizationNote {
            function: caller_name,
            pc: inline_pc,
            severity: "note",
            kind: "INLINED-CALL",
            message: format!("inlined call to `{callee_name}`"),
            suggestion: "Remove (declaim (inline ...)) if binary size is preferred over speed".to_string(),
            source_span: scope.span_stack.last().copied(),
        });
        Ok(true)
    }

    #[inline(never)]
    fn compile_block(
        &mut self,
        items: &[Value],
        chunk: &mut BytecodeChunk,
        scope: &mut CompilerScope,
        macro_env: &mut LexicalEnv,
        form: Value,
    ) -> Result<(), ControlSignal> {
        let block_sym = SymbolId(items[1].as_symbol_raw().unwrap_or(0));
        if block_sym.0 != 0
            && (scope.has_outer_block(block_sym)
                || (scope.blocks.iter().any(|b| b.0 == block_sym)
                    && !chunk.closure_protos.is_empty()))
        {
            return Err(self.make_error(
                "COMPILE-BAILOUT",
                "Shadowed lexical BLOCK uses AST block ID",
                form,
            ));
        }
        let saved_depth = scope.stack_depth;
        let saved_dyn = scope.dyn_depth;
        let start_pc = chunk.code.len() as u32;
        scope
            .blocks
            .push((block_sym, Vec::new(), saved_depth, saved_dyn));
        self.compile_sequence(&items[2..], chunk, scope, macro_env)?;
        let (_, exit_jumps, _, _) = scope.blocks.pop().unwrap();
        let end_pc = chunk.code.len() as u32;
        for jmp_idx in exit_jumps {
            chunk.code[jmp_idx] = Op::Jump(end_pc);
        }
        chunk.block_exits.push(BlockExit {
            sym: block_sym,
            start_pc,
            end_pc,
            exit_pc: end_pc,
            stack_depth: saved_depth,
            dyn_depth: saved_dyn,
        });
        scope.stack_depth = saved_depth + 1;
        Ok(())
    }

    fn compile_return_from_sym(
        &mut self,
        block_sym: SymbolId,
        val_expr: Option<Value>,
        chunk: &mut BytecodeChunk,
        scope: &mut CompilerScope,
        macro_env: &mut LexicalEnv,
        form: Value,
    ) -> Result<(), ControlSignal> {
        let saved_depth = scope.stack_depth;
        if let Some(ve) = val_expr {
            self.compile_expr(ve, chunk, scope, macro_env)?;
        } else {
            chunk.emit(Op::Nil);
            scope.stack_depth += 1;
        }
        let cur_dyn = scope.dyn_depth;
        if let Some((_, jumps, target_depth, target_dyn)) =
            scope.blocks.iter_mut().rev().find(|b| b.0 == block_sym)
        {
            let td = *target_depth;
            let tdyn = *target_dyn;
            Self::emit_unwind_dynamic(cur_dyn, tdyn, chunk);
            chunk.emit(Op::TrimLocals(td));
            let jmp = chunk.emit(Op::Jump(0));
            jumps.push(jmp);
            scope.stack_depth = saved_depth + 1;
            Ok(())
        } else if scope.has_outer_block(block_sym) {
            chunk.emit(Op::ReturnFromNonLocal(block_sym));
            scope.stack_depth = saved_depth + 1;
            Ok(())
        } else {
            Err(self.make_error("CONTROL-ERROR", "Unknown BLOCK in RETURN-FROM", form))
        }
    }

    fn compile_dolist(
        &mut self,
        items: &[Value],
        chunk: &mut BytecodeChunk,
        scope: &mut CompilerScope,
        macro_env: &mut LexicalEnv,
        form: Value,
    ) -> Result<(), ControlSignal> {
        if items.len() < 2 {
            return Err(self.make_error("PROGRAM-ERROR", "DOLIST requires binding list", form));
        }
        let spec = self
            .heap
            .list_to_vec(items[1])
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, items[1]))?;
        if spec.len() < 2 || spec.len() > 3 {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                "DOLIST binding must be (var list [result])",
                items[1],
            ));
        }
        let Some(var_raw) = spec[0].as_symbol_raw() else {
            return Err(self.make_error("PROGRAM-ERROR", "DOLIST var must be a symbol", spec[0]));
        };
        let var_sym = SymbolId(var_raw);
        let result_expr = spec.get(2).copied().unwrap_or(Value::NIL);
        let g_cur = self.gensym_val("DOLIST-CUR");
        let block_sym = self.heap.symbols.intern_cl("BLOCK");
        let tagbody_sym = self.heap.symbols.intern_cl("TAGBODY");
        let go_sym = self.heap.symbols.intern_cl("GO");
        let let_sym = self.heap.symbols.intern_cl("LET");
        let if_sym = self.heap.symbols.intern_cl("IF");
        let progn_sym = self.heap.symbols.intern_cl("PROGN");
        let consp_sym = self.heap.symbols.intern_cl("CONSP");
        let setq_sym = self.heap.symbols.intern_cl("SETQ");
        let car_sym = self.heap.symbols.intern_cl("CAR");
        let cdr_sym = self.heap.symbols.intern_cl("CDR");
        let start_tag = self.gensym_val("DL-START");

        let mut decls = Vec::new();
        let mut stmts = Vec::new();
        for &b in &items[2..] {
            if self.check_elidable_declare(b)? && stmts.is_empty() {
                decls.push(b);
            } else {
                stmts.push(b);
            }
        }
        // Fast-path `(dolist (pair list [nil|t]) (when (eq (cdr pair) key) (return [t|nil])))` -> `Op::RassocEqP`
        if decls.is_empty()
            && stmts.len() == 1
            && (result_expr.is_nil() || result_expr == Value::T)
            && !self.heap.symbols.get(var_sym).is_special
            && !scope.var_shadows.contains(&(var_sym, true))
            && !macro_env.has_funcs_or_symbol_macros()
            && let Ok(stmt_items) = self.heap.list_to_vec(stmts[0])
            && let when_sym = self.heap.symbols.intern_cl("WHEN")
            && let eq_sym = self.heap.symbols.intern_cl("EQ")
            && let return_sym = self.heap.symbols.intern_cl("RETURN")
            && ((stmt_items.len() == 3 && stmt_items[0] == when_sym)
                || (stmt_items.len() == 3 && stmt_items[0] == if_sym)
                || (stmt_items.len() == 4
                    && stmt_items[0] == if_sym
                    && stmt_items[3].is_nil()))
            && let Ok(test_items) = self.heap.list_to_vec(stmt_items[1])
            && test_items.len() == 3
            && test_items[0] == eq_sym
            && let Ok(ret_items) = self.heap.list_to_vec(stmt_items[2])
            && ret_items.len() == 2
            && ret_items[0] == return_sym
            && ((result_expr.is_nil() && ret_items[1] == Value::T)
                || (result_expr == Value::T && ret_items[1].is_nil()))
        {
            let is_cdr_var = |v: Value| -> bool {
                self.heap
                    .list_to_vec(v)
                    .is_ok_and(|xs| xs.len() == 2 && xs[0] == cdr_sym && xs[1] == spec[0])
            };
            let key_opt = if is_cdr_var(test_items[1]) {
                Some(test_items[2])
            } else if is_cdr_var(test_items[2]) {
                Some(test_items[1])
            } else {
                None
            };
            if let Some(key_expr) = key_opt
                && let Some(k_raw) = key_expr.as_symbol_raw()
                && SymbolId(k_raw) != var_sym
            {
                self.compile_binary_op(key_expr, spec[1], Op::RassocEqP, chunk, scope, macro_env)?;
                if result_expr == Value::T {
                    chunk.emit(Op::Not);
                }
                return Ok(());
            }
        }
        // `(block nil (let ((cur list-form) (var nil)) <decls> (tagbody start (if (consp cur) (progn (setq var (car cur)) (setq cur (cdr cur)) ,@stmts (go start))) (setq var nil)) result))`
        let test_cond = self.heap.list(&[consp_sym, g_cur]);
        let car_cur = self.heap.list(&[car_sym, g_cur]);
        let set_var = self.heap.list(&[setq_sym, spec[0], car_cur]);
        let cdr_cur = self.heap.list(&[cdr_sym, g_cur]);
        let step_cur = self.heap.list(&[setq_sym, g_cur, cdr_cur]);
        let go_start = self.heap.list(&[go_sym, start_tag]);
        let clear_var = self.heap.list(&[setq_sym, spec[0], Value::NIL]);
        let mut then_parts = vec![progn_sym, set_var, step_cur];
        then_parts.extend(stmts);
        then_parts.push(go_start);
        let then_form = self.heap.list(&then_parts);
        let loop_if = self.heap.list(&[if_sym, test_cond, then_form]);
        let tb_form = self.heap.list(&[tagbody_sym, start_tag, loop_if, clear_var]);

        let b_cur = self.heap.list(&[g_cur, spec[1]]);
        let b_var = self.heap.list(&[spec[0], Value::NIL]);
        let bindings = self.heap.list(&[b_cur, b_var]);
        let mut let_parts = vec![let_sym, bindings];
        let_parts.extend(decls);
        let_parts.push(tb_form);
        let_parts.push(if result_expr.is_nil() {
            Value::NIL
        } else {
            self.heap.list(&[if_sym, Value::T, result_expr, Value::NIL])
        });
        let _ = var_sym;
        let let_form = self.heap.list(&let_parts);
        let block_form = self.heap.list(&[block_sym, Value::NIL, let_form]);
        self.compile_expr(block_form, chunk, scope, macro_env)
    }

    #[inline(never)]
    fn try_compile_apply_direct(
        &mut self,
        sym: SymbolId,
        items: &[Value],
        base_depth: u16,
        chunk: &mut BytecodeChunk,
        scope: &mut CompilerScope,
        macro_env: &mut LexicalEnv,
    ) -> Result<bool, ControlSignal> {
        if self.heap.symbols.get(sym).package != self.heap.symbols.cl_pkg
            || self.heap.symbols.name(sym) != "APPLY"
            || scope.resolve_local_fn(sym).is_some()
            || scope.has_outer_local_fn(sym)
        {
            return Ok(false);
        }
        let last = items[items.len() - 1];
        let (tail_vals, is_quoted) = if last == Value::NIL {
            (Vec::new(), false)
        } else if let Ok(l_parts) = self.heap.list_to_vec(last)
            && !l_parts.is_empty()
            && let Some(lh_raw) = l_parts[0].as_symbol_raw()
        {
            let lh_sym = SymbolId(lh_raw);
            if self.heap.symbols.get(lh_sym).package == self.heap.symbols.cl_pkg
                && self.heap.symbols.name(lh_sym) == "LIST"
                && scope.resolve_local_fn(lh_sym).is_none()
                && !scope.has_outer_local_fn(lh_sym)
            {
                (l_parts[1..].to_vec(), false)
            } else if self.heap.symbols.get(lh_sym).package == self.heap.symbols.cl_pkg
                && self.heap.symbols.name(lh_sym) == "QUOTE"
                && l_parts.len() == 2
            {
                if l_parts[1] == Value::NIL {
                    (Vec::new(), true)
                } else if let Ok(q_items) = self.heap.list_to_vec(l_parts[1]) {
                    (q_items, true)
                } else {
                    return Ok(false);
                }
            } else {
                return Ok(false);
            }
        } else {
            return Ok(false);
        };
        if (items.len() - 3) + tail_vals.len() > 32 {
            return Ok(false);
        }
        self.compile_expr(items[1], chunk, scope, macro_env)?;
        for &arg in &items[2..items.len() - 1] {
            self.compile_expr(arg, chunk, scope, macro_env)?;
        }
        if is_quoted {
            for qv in tail_vals {
                let idx = chunk.add_const(qv);
                chunk.emit(Op::Const(idx));
                scope.stack_depth += 1;
            }
        } else {
            for sv in tail_vals {
                self.compile_expr(sv, chunk, scope, macro_env)?;
            }
        }
        let total_argc = (scope.stack_depth - base_depth - 1) as u8;
        chunk.emit(Op::CallIndirect(total_argc));
        Ok(true)
    }

    fn is_direct_callable_cl_op(op: CompileOp) -> bool {
        matches!(
            op,
            CompileOp::Funcall
                | CompileOp::Add
                | CompileOp::Sub
                | CompileOp::Mul
                | CompileOp::Div
                | CompileOp::Inc1
                | CompileOp::Dec1
                | CompileOp::NumEq
                | CompileOp::NumNe
                | CompileOp::Lt
                | CompileOp::Gt
                | CompileOp::Le
                | CompileOp::Ge
                | CompileOp::Eq
                | CompileOp::Eql
                | CompileOp::Member
                | CompileOp::Max
                | CompileOp::Min
                | CompileOp::Typep
                | CompileOp::Not
                | CompileOp::Cons
                | CompileOp::List
                | CompileOp::Car
                | CompileOp::Cdr
                | CompileOp::Cxr(_)
                | CompileOp::Consp
                | CompileOp::Listp
                | CompileOp::Aref
                | CompileOp::Nth
                | CompileOp::Last
                | CompileOp::Assoc
                | CompileOp::Length
                | CompileOp::Schar
                | CompileOp::CharCode
                | CompileOp::CodeChar
                | CompileOp::CharEq
                | CompileOp::CharNe
                | CompileOp::CharCmp(_)
                | CompileOp::StrEq
                | CompileOp::CharCase { .. }
                | CompileOp::CharPred(_)
                | CompileOp::Position
                | CompileOp::FillPointer
                | CompileOp::VectorPush
                | CompileOp::VectorPushExtend
                | CompileOp::Gethash
                | CompileOp::Values
                | CompileOp::ConcatStr
                | CompileOp::Subseq
                | CompileOp::Nreverse
                | CompileOp::Reverse
                | CompileOp::CopyList
                | CompileOp::Ash
                | CompileOp::Logand
                | CompileOp::Logior
                | CompileOp::Logxor
                | CompileOp::Logbitp
                | CompileOp::Mod
                | CompileOp::Rem
                | CompileOp::Truncate
                | CompileOp::Floor
                | CompileOp::Abs
                | CompileOp::Lognot
                | CompileOp::Atom
                | CompileOp::Symbolp
                | CompileOp::Integerp
                | CompileOp::Zerop
                | CompileOp::Minusp
                | CompileOp::Plusp
                | CompileOp::Evenp
                | CompileOp::Oddp
                | CompileOp::ListHof(_)
                | CompileOp::Call
        )
    }

    fn parse_list_hof_fn(&self, fn_form: Value, scope: &mut CompilerScope) -> ListHofFn {
        // Peel optional `(function ...)` wrapper produced by `#'`.
        let mut unwrapped = fn_form;
        if let Ok(parts) = self.heap.list_to_vec(fn_form)
            && parts.len() == 2
            && let Some(head_raw) = parts[0].as_symbol_raw()
        {
            let head_sym = SymbolId(head_raw);
            if self.heap.symbols.name(head_sym) == "FUNCTION"
                && self.heap.symbols.get(head_sym).package == self.heap.symbols.cl_pkg
            {
                if let Some(target_raw) = parts[1].as_symbol_raw() {
                    let target_sym = SymbolId(target_raw);
                    let sym_info = self.heap.symbols.get(target_sym);
                    let op_kind = classify_compile_op(self.heap.symbols.name(target_sym));
                    if sym_info.package == self.heap.symbols.cl_pkg
                        && !sym_info.is_macro
                        && sym_info.function != Value::UNBOUND
                        && Self::is_direct_callable_cl_op(op_kind)
                        && matches!(scope.resolve_or_capture(target_sym, false), Ok(None))
                        && scope.self_fn_sym != Some(target_sym)
                    {
                        return ListHofFn::ClDirectSym(target_sym);
                    }
                    return ListHofFn::Dynamic;
                }
                unwrapped = parts[1];
            }
        }

        if let Ok(lambda_parts) = self.heap.list_to_vec(unwrapped)
            && lambda_parts.len() >= 2
            && let Some(head_raw) = lambda_parts[0].as_symbol_raw()
        {
            let head_sym = SymbolId(head_raw);
            if self.heap.symbols.name(head_sym) == "LAMBDA"
                && self.heap.symbols.get(head_sym).package == self.heap.symbols.cl_pkg
                && let Ok(params) = self.heap.list_to_vec(lambda_parts[1])
                && params.len() == 1
                && let Some(p_raw) = params[0].as_symbol_raw()
            {
                let p_sym = SymbolId(p_raw);
                let p_name = self.heap.symbols.name(p_sym);
                let p_info = self.heap.symbols.get(p_sym);
                if !p_name.starts_with('&')
                    && p_info.package != self.heap.symbols.keyword_pkg
                    && !p_info.is_constant
                    && params[0] != Value::NIL
                    && params[0] != Value::T
                {
                    return ListHofFn::InlineLambda {
                        param_val: params[0],
                        body: lambda_parts[2..].to_vec(),
                    };
                }
            }
        }

        ListHofFn::Dynamic
    }

    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    fn compile_list_hof(
        &mut self,
        kind: ListHofKind,
        hof_sym: SymbolId,
        fn_form: Value,
        seq_form: Value,
        chunk: &mut BytecodeChunk,
        scope: &mut CompilerScope,
        macro_env: &mut LexicalEnv,
    ) -> Result<(), ControlSignal> {
        let fn_kind = self.parse_list_hof_fn(fn_form, scope);

        let block_sym = self.heap.symbols.intern_cl("BLOCK");
        let ret_from_sym = self.heap.symbols.intern_cl("RETURN-FROM");
        let let_sym = self.heap.symbols.intern_cl("LET");
        let if_sym = self.heap.symbols.intern_cl("IF");
        let progn_sym = self.heap.symbols.intern_cl("PROGN");
        let when_sym = self.heap.symbols.intern_cl("WHEN");
        let unless_sym = self.heap.symbols.intern_cl("UNLESS");
        let setq_sym = self.heap.symbols.intern_cl("SETQ");
        let tagbody_sym = self.heap.symbols.intern_cl("TAGBODY");
        let go_sym = self.heap.symbols.intern_cl("GO");
        let listp_sym = self.heap.symbols.intern_cl("LISTP");
        let consp_sym = self.heap.symbols.intern_cl("CONSP");
        let car_sym = self.heap.symbols.intern_cl("CAR");
        let cdr_sym = self.heap.symbols.intern_cl("CDR");
        let cons_sym = self.heap.symbols.intern_cl("CONS");
        let nreverse_sym = self.heap.symbols.intern_cl("NREVERSE");
        let setf_sym = self.heap.symbols.intern_cl("SETF");
        let funcall_sym = self.heap.symbols.intern_cl("FUNCALL");
        let function_sym = self.heap.symbols.intern_cl("FUNCTION");

        let one_plus_sym = self.heap.symbols.intern_cl("1+");
        let g_blk = self.gensym_val("HOF-BLK");
        let g_seq = self.gensym_val("HOF-SEQ");
        let g_cur = self.gensym_val("HOF-CUR");
        let direct_param = !matches!(kind, ListHofKind::RemoveIf { .. })
            && matches!(&fn_kind, ListHofFn::InlineLambda { .. });
        let g_elem = match &fn_kind {
            ListHofFn::InlineLambda { param_val, .. } if direct_param => *param_val,
            _ => self.gensym_val("HOF-ELEM"),
        };
        let g_start = self.gensym_val("HOF-START");
        let g_fn = self.gensym_val("HOF-FN");

        let make_call = |heap: &mut Heap, elem: Value| -> Value {
            match &fn_kind {
                ListHofFn::InlineLambda { param_val, body } => {
                    if direct_param {
                        if body.len() == 1 {
                            body[0]
                        } else {
                            let mut parts = vec![progn_sym];
                            parts.extend_from_slice(body);
                            heap.list(&parts)
                        }
                    } else {
                        let binding = heap.list(&[*param_val, elem]);
                        let bindings = heap.list(&[binding]);
                        let mut parts = vec![let_sym, bindings];
                        parts.extend_from_slice(body);
                        heap.list(&parts)
                    }
                }
                ListHofFn::ClDirectSym(target_sym) => {
                    heap.list(&[Value::from_symbol_raw(target_sym.0), elem])
                }
                ListHofFn::Dynamic => heap.list(&[funcall_sym, g_fn, elem]),
            }
        };

        let mut bindings = Vec::new();
        if matches!(fn_kind, ListHofFn::Dynamic) {
            bindings.push(self.heap.list(&[g_fn, fn_form]));
        }
        bindings.push(self.heap.list(&[g_seq, seq_form]));
        bindings.push(self.heap.list(&[g_cur, Value::NIL]));
        bindings.push(self.heap.list(&[g_elem, Value::NIL]));
        let uses_list_acc = matches!(
            kind,
            ListHofKind::Mapcar | ListHofKind::RemoveIf { .. } | ListHofKind::Mapcan
        );
        let uses_int_acc = matches!(kind, ListHofKind::CountIf { .. });
        let g_acc = if uses_list_acc {
            let acc = self.gensym_val("HOF-ACC");
            bindings.push(self.heap.list(&[acc, Value::NIL]));
            acc
        } else if uses_int_acc {
            let acc = self.gensym_val("HOF-ACC");
            bindings.push(self.heap.list(&[acc, Value::from_fixnum(0)]));
            acc
        } else {
            Value::NIL
        };
        let g_sub = if matches!(kind, ListHofKind::Mapcan) {
            let sub = self.gensym_val("HOF-SUB");
            bindings.push(self.heap.list(&[sub, Value::NIL]));
            sub
        } else {
            Value::NIL
        };
        let g_tail = if matches!(kind, ListHofKind::Mapcar) {
            let tail = self.gensym_val("HOF-TAIL");
            bindings.push(self.heap.list(&[tail, Value::NIL]));
            tail
        } else {
            Value::NIL
        };
        let g_new = if matches!(kind, ListHofKind::Mapcar) {
            let new = self.gensym_val("HOF-NEW");
            bindings.push(self.heap.list(&[new, Value::NIL]));
            new
        } else {
            Value::NIL
        };
        let bindings_list = self.heap.list(&bindings);

        let go_start = self.heap.list(&[go_sym, g_start]);
        let consp_cur = self.heap.list(&[consp_sym, g_cur]);
        let car_cur = self.heap.list(&[car_sym, g_cur]);
        let cdr_cur = self.heap.list(&[cdr_sym, g_cur]);
        let set_elem = self.heap.list(&[setq_sym, g_elem, car_cur]);
        let step_cur = self.heap.list(&[setq_sym, g_cur, cdr_cur]);

        let fast_branch = if matches!(kind, ListHofKind::Mapcar) {
            // Single-pass forward tail-append: avoids the 2nd-pass `nreverse`
            // serial pointer-chase (~1.84x faster on 1000-element lists).
            let mapped0 = make_call(&mut self.heap, g_elem);
            let head_cons = self.heap.list(&[cons_sym, mapped0, Value::NIL]);
            let set_head = self.heap.list(&[setq_sym, g_acc, head_cons]);
            let set_tail0 = self.heap.list(&[setq_sym, g_tail, g_acc]);
            let mapped_n = make_call(&mut self.heap, g_elem);
            let new_cons = self.heap.list(&[cons_sym, mapped_n, Value::NIL]);
            let set_new = self.heap.list(&[setq_sym, g_new, new_cons]);
            let cdr_tail = self.heap.list(&[cdr_sym, g_tail]);
            let link_tail = self.heap.list(&[setf_sym, cdr_tail, g_new]);
            let adv_tail = self.heap.list(&[setq_sym, g_tail, g_new]);
            let loop_body = self.heap.list(&[
                progn_sym, set_elem, step_cur, set_new, link_tail, adv_tail, go_start,
            ]);
            let loop_if = self.heap.list(&[if_sym, consp_cur, loop_body]);
            let tb = self.heap.list(&[tagbody_sym, g_start, loop_if]);
            let tail_check = self.heap.list(&[if_sym, g_cur, car_cur, g_acc]);
            let non_empty = self.heap.list(&[
                progn_sym, set_elem, step_cur, set_head, set_tail0, tb, tail_check,
            ]);
            let empty_check = self.heap.list(&[if_sym, g_cur, car_cur, Value::NIL]);
            let init_cur = self.heap.list(&[setq_sym, g_cur, g_seq]);
            let outer_if = self.heap.list(&[if_sym, consp_cur, non_empty, empty_check]);
            self.heap.list(&[progn_sym, init_cur, outer_if])
        } else {
            let body_step = match kind {
                ListHofKind::Mapcar => unreachable!(),
                ListHofKind::RemoveIf { keep } => {
                    let pred_call = make_call(&mut self.heap, g_elem);
                    let pushed = self.heap.list(&[cons_sym, g_elem, g_acc]);
                    let push_acc = self.heap.list(&[setq_sym, g_acc, pushed]);
                    self.heap.list(&[
                        if keep { when_sym } else { unless_sym },
                        pred_call,
                        push_acc,
                    ])
                }
                ListHofKind::Every => {
                    let pred_call = make_call(&mut self.heap, g_elem);
                    let ret_nil = self.heap.list(&[ret_from_sym, g_blk, Value::NIL]);
                    self.heap.list(&[unless_sym, pred_call, ret_nil])
                }
                ListHofKind::Some => {
                    let g_res = self.gensym_val("HOF-RES");
                    let pred_call = make_call(&mut self.heap, g_elem);
                    let ret_res = self.heap.list(&[ret_from_sym, g_blk, g_res]);
                    let when_res = self.heap.list(&[when_sym, g_res, ret_res]);
                    let res_bind = self.heap.list(&[g_res, pred_call]);
                    let rb = self.heap.list(&[res_bind]);
                    self.heap.list(&[let_sym, rb, when_res])
                }
                ListHofKind::FindIf { invert } => {
                    let pred_call = make_call(&mut self.heap, g_elem);
                    let ret_elem = self.heap.list(&[ret_from_sym, g_blk, g_elem]);
                    self.heap.list(&[
                        if invert { unless_sym } else { when_sym },
                        pred_call,
                        ret_elem,
                    ])
                }
                ListHofKind::CountIf { invert } => {
                    let pred_call = make_call(&mut self.heap, g_elem);
                    let inc = self.heap.list(&[one_plus_sym, g_acc]);
                    let step = self.heap.list(&[setq_sym, g_acc, inc]);
                    self.heap.list(&[
                        if invert { unless_sym } else { when_sym },
                        pred_call,
                        step,
                    ])
                }
                ListHofKind::Mapcan => {
                    let g_sub_lp = self.gensym_val("HOF-SUB-LP");
                    let sub_expr = make_call(&mut self.heap, g_elem);
                    let set_sub = self.heap.list(&[setq_sym, g_sub, sub_expr]);
                    let consp_sub = self.heap.list(&[consp_sym, g_sub]);
                    let car_sub = self.heap.list(&[car_sym, g_sub]);
                    let cdr_sub = self.heap.list(&[cdr_sym, g_sub]);
                    let pushed = self.heap.list(&[cons_sym, car_sub, g_acc]);
                    let set_acc = self.heap.list(&[setq_sym, g_acc, pushed]);
                    let step_sub = self.heap.list(&[setq_sym, g_sub, cdr_sub]);
                    let go_sub = self.heap.list(&[go_sym, g_sub_lp]);
                    let sub_body = self.heap.list(&[progn_sym, set_acc, step_sub, go_sub]);
                    let sub_if = self.heap.list(&[if_sym, consp_sub, sub_body]);
                    let sub_tb = self.heap.list(&[tagbody_sym, g_sub_lp, sub_if]);
                    let sub_tail = self.heap.list(&[when_sym, g_sub, car_sub]);
                    self.heap.list(&[progn_sym, set_sub, sub_tb, sub_tail])
                }
            };

            let loop_body = self
                .heap
                .list(&[progn_sym, set_elem, step_cur, body_step, go_start]);
            let loop_if = self.heap.list(&[if_sym, consp_cur, loop_body]);
            let tb = self.heap.list(&[tagbody_sym, g_start, loop_if]);

            let done_val = match kind {
                ListHofKind::Mapcar | ListHofKind::RemoveIf { .. } | ListHofKind::Mapcan => {
                    self.heap.list(&[nreverse_sym, g_acc])
                }
                ListHofKind::Every => Value::T,
                ListHofKind::Some | ListHofKind::FindIf { .. } => Value::NIL,
                ListHofKind::CountIf { .. } => g_acc,
            };
            // Dotted tail preserves ANSI TYPE-ERROR via `(car g_cur)` without extra loops.
            let tail_check = self.heap.list(&[if_sym, g_cur, car_cur, done_val]);
            let init_cur = self.heap.list(&[setq_sym, g_cur, g_seq]);
            self.heap.list(&[progn_sym, init_cur, tb, tail_check])
        };

        let dispatch = if matches!(kind, ListHofKind::Mapcar | ListHofKind::Mapcan) {
            fast_branch
        } else {
            let fallback_fn = if matches!(fn_kind, ListHofFn::Dynamic) {
                g_fn
            } else {
                fn_form
            };
            let hof_fn_ref = self
                .heap
                .list(&[function_sym, Value::from_symbol_raw(hof_sym.0)]);
            let fallback_branch = self
                .heap
                .list(&[funcall_sym, hof_fn_ref, fallback_fn, g_seq]);
            let listp_guard = self.heap.list(&[listp_sym, g_seq]);
            self.heap
                .list(&[if_sym, listp_guard, fast_branch, fallback_branch])
        };
        let let_form = self.heap.list(&[let_sym, bindings_list, dispatch]);
        let block_form = self.heap.list(&[block_sym, g_blk, let_form]);
        self.compile_expr(block_form, chunk, scope, macro_env)
    }

    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn compile_reduce_hof(
        &mut self,
        hof_sym: SymbolId,
        fn_form: Value,
        seq_form: Value,
        init_pair: Option<(Value, Value)>,
        chunk: &mut BytecodeChunk,
        scope: &mut CompilerScope,
        macro_env: &mut LexicalEnv,
    ) -> Result<(), ControlSignal> {
        let fn_kind = self.parse_list_hof_fn(fn_form, scope);

        let block_sym = self.heap.symbols.intern_cl("BLOCK");
        let ret_from_sym = self.heap.symbols.intern_cl("RETURN-FROM");
        let let_sym = self.heap.symbols.intern_cl("LET");
        let if_sym = self.heap.symbols.intern_cl("IF");
        let progn_sym = self.heap.symbols.intern_cl("PROGN");
        let setq_sym = self.heap.symbols.intern_cl("SETQ");
        let tagbody_sym = self.heap.symbols.intern_cl("TAGBODY");
        let go_sym = self.heap.symbols.intern_cl("GO");
        let listp_sym = self.heap.symbols.intern_cl("LISTP");
        let consp_sym = self.heap.symbols.intern_cl("CONSP");
        let car_sym = self.heap.symbols.intern_cl("CAR");
        let cdr_sym = self.heap.symbols.intern_cl("CDR");
        let funcall_sym = self.heap.symbols.intern_cl("FUNCALL");
        let function_sym = self.heap.symbols.intern_cl("FUNCTION");

        let g_blk = self.gensym_val("RED-BLK");
        let g_seq = self.gensym_val("RED-SEQ");
        let g_cur = self.gensym_val("RED-CUR");
        let g_elem = self.gensym_val("RED-ELEM");
        let g_acc = self.gensym_val("RED-ACC");
        let g_start = self.gensym_val("RED-START");
        let g_fn = self.gensym_val("RED-FN");

        let mut bindings = Vec::new();
        if !matches!(fn_kind, ListHofFn::ClDirectSym(_)) {
            bindings.push(self.heap.list(&[g_fn, fn_form]));
        }
        bindings.push(self.heap.list(&[g_seq, seq_form]));
        bindings.push(self.heap.list(&[g_cur, Value::NIL]));
        bindings.push(self.heap.list(&[g_elem, Value::NIL]));
        bindings.push(self.heap.list(&[g_acc, Value::NIL]));
        let bindings_list = self.heap.list(&bindings);

        let go_start = self.heap.list(&[go_sym, g_start]);
        let consp_cur = self.heap.list(&[consp_sym, g_cur]);
        let car_cur = self.heap.list(&[car_sym, g_cur]);
        let cdr_cur = self.heap.list(&[cdr_sym, g_cur]);
        let set_elem = self.heap.list(&[setq_sym, g_elem, car_cur]);
        let step_cur = self.heap.list(&[setq_sym, g_cur, cdr_cur]);

        let combine_expr = match &fn_kind {
            ListHofFn::ClDirectSym(target_sym) => {
                self.heap
                    .list(&[Value::from_symbol_raw(target_sym.0), g_acc, g_elem])
            }
            _ => self.heap.list(&[funcall_sym, g_fn, g_acc, g_elem]),
        };
        let set_acc_step = self.heap.list(&[setq_sym, g_acc, combine_expr]);
        let loop_body = self
            .heap
            .list(&[progn_sym, set_elem, step_cur, set_acc_step, go_start]);
        let loop_if = self.heap.list(&[if_sym, consp_cur, loop_body]);
        let tb = self.heap.list(&[tagbody_sym, g_start, loop_if]);

        let init_fast = if let Some((_, init_expr)) = init_pair {
            let set_acc_init = self.heap.list(&[setq_sym, g_acc, init_expr]);
            let set_cur_seq = self.heap.list(&[setq_sym, g_cur, g_seq]);
            self.heap.list(&[progn_sym, set_acc_init, set_cur_seq])
        } else {
            let consp_seq = self.heap.list(&[consp_sym, g_seq]);
            let car_seq = self.heap.list(&[car_sym, g_seq]);
            let cdr_seq = self.heap.list(&[cdr_sym, g_seq]);
            let set_acc_first = self.heap.list(&[setq_sym, g_acc, car_seq]);
            let set_cur_rest = self.heap.list(&[setq_sym, g_cur, cdr_seq]);
            let non_empty = self.heap.list(&[progn_sym, set_acc_first, set_cur_rest]);
            let empty_call = match &fn_kind {
                ListHofFn::ClDirectSym(target_sym) => {
                    self.heap.list(&[Value::from_symbol_raw(target_sym.0)])
                }
                _ => self.heap.list(&[funcall_sym, g_fn]),
            };
            let ret_empty = self.heap.list(&[ret_from_sym, g_blk, empty_call]);
            self.heap.list(&[if_sym, consp_seq, non_empty, ret_empty])
        };

        let tail_check = self.heap.list(&[if_sym, g_cur, car_cur, g_acc]);
        let fast_branch = self.heap.list(&[progn_sym, init_fast, tb, tail_check]);

        let fallback_fn = if matches!(fn_kind, ListHofFn::ClDirectSym(_)) {
            fn_form
        } else {
            g_fn
        };
        let hof_fn_ref = self
            .heap
            .list(&[function_sym, Value::from_symbol_raw(hof_sym.0)]);
        let fallback_branch = if let Some((iv_kw, init_expr)) = init_pair {
            self.heap
                .list(&[funcall_sym, hof_fn_ref, fallback_fn, g_seq, iv_kw, init_expr])
        } else {
            self.heap
                .list(&[funcall_sym, hof_fn_ref, fallback_fn, g_seq])
        };
        let listp_guard = self.heap.list(&[listp_sym, g_seq]);
        let dispatch = self
            .heap
            .list(&[if_sym, listp_guard, fast_branch, fallback_branch]);
        let let_form = self.heap.list(&[let_sym, bindings_list, dispatch]);
        let block_form = self.heap.list(&[block_sym, g_blk, let_form]);
        self.compile_expr(block_form, chunk, scope, macro_env)
    }

    #[inline(never)]
    fn compile_extra_cl_op(
        &mut self,
        compile_op: CompileOp,
        items: &[Value],
        chunk: &mut BytecodeChunk,
        scope: &mut CompilerScope,
        macro_env: &mut LexicalEnv,
        form: Value,
    ) -> Result<(), ControlSignal> {
        match compile_op {
            CompileOp::Truncate if items.len() == 3 => {
                self.compile_expr(items[1], chunk, scope, macro_env)?;
                self.compile_expr(items[2], chunk, scope, macro_env)?;
                chunk.emit(Op::Truncate2);
                scope.stack_depth -= 1;
                Ok(())
            }
            CompileOp::Floor if items.len() == 3 => {
                self.compile_expr(items[1], chunk, scope, macro_env)?;
                self.compile_expr(items[2], chunk, scope, macro_env)?;
                chunk.emit(Op::Floor2);
                scope.stack_depth -= 1;
                Ok(())
            }
            CompileOp::Abs if items.len() == 2 => {
                self.compile_expr(items[1], chunk, scope, macro_env)?;
                chunk.emit(Op::Abs);
                Ok(())
            }
            CompileOp::Lognot if items.len() == 2 => {
                self.compile_expr(items[1], chunk, scope, macro_env)?;
                let minus_one = chunk.add_const(Value::from_fixnum(-1));
                chunk.emit(Op::Const(minus_one));
                scope.stack_depth += 1;
                chunk.emit(Op::Logxor2);
                scope.stack_depth -= 1;
                Ok(())
            }
            CompileOp::Atom if items.len() == 2 => {
                self.compile_expr(items[1], chunk, scope, macro_env)?;
                chunk.emit(Op::Atom);
                Ok(())
            }
            CompileOp::Symbolp if items.len() == 2 => {
                self.compile_expr(items[1], chunk, scope, macro_env)?;
                chunk.emit(Op::Symbolp);
                Ok(())
            }
            CompileOp::Integerp if items.len() == 2 => {
                self.compile_expr(items[1], chunk, scope, macro_env)?;
                chunk.emit(Op::Integerp);
                Ok(())
            }
            _ => {
                let _ = form;
                let callee = items[0];
                let Some(sym_raw) = callee.as_symbol_raw() else {
                    return Err(self.make_error("PROGRAM-ERROR", "Expected symbol", form));
                };
                for &arg in &items[1..] {
                    self.compile_expr(arg, chunk, scope, macro_env)?;
                }
                chunk.emit(Op::CallGlobal {
                    sym: SymbolId(sym_raw),
                    argc: (items.len() - 1) as u8,
                });
                scope.stack_depth = scope.stack_depth + 1 - (items.len() - 1) as u16;
                Ok(())
            }
        }
    }

    #[inline(never)]
    fn compile_case(
        &mut self,
        items: &[Value],
        exhaustive: bool,
        chunk: &mut BytecodeChunk,
        scope: &mut CompilerScope,
        macro_env: &mut LexicalEnv,
        form: Value,
    ) -> Result<(), ControlSignal> {
        if items.len() < 2 {
            return Err(self.make_error("PROGRAM-ERROR", "CASE requires keyform", form));
        }
        let saved_depth = scope.stack_depth;
        self.compile_expr(items[1], chunk, scope, macro_env)?;
        let key_slot = saved_depth;
        let mut end_jumps = Vec::new();
        let mut matched_unconditional = false;
        for &clause in &items[2..] {
            let parts = self
                .heap
                .list_to_vec(clause)
                .map_err(|m| self.make_error("PROGRAM-ERROR", &m, clause))?;
            if parts.is_empty() {
                continue;
            }
            let keys = parts[0];
            let is_otherwise = !exhaustive
                && keys.as_symbol_raw().is_some_and(|s| {
                    matches!(self.heap.symbols.name(SymbolId(s)), "OTHERWISE" | "T")
                });
            if is_otherwise {
                chunk.emit(Op::Pop);
                scope.stack_depth = saved_depth;
                self.compile_sequence(&parts[1..], chunk, scope, macro_env)?;
                end_jumps.push(chunk.emit(Op::Jump(0)));
                matched_unconditional = true;
                break;
            }
            let key_list = if keys.is_cons() {
                self.heap.list_to_vec(keys).unwrap_or_default()
            } else if keys.is_nil() {
                Vec::new()
            } else {
                vec![keys]
            };
            if key_list.is_empty() {
                continue;
            }
            let mut body_jumps = Vec::with_capacity(key_list.len());
            for &k in &key_list {
                chunk.emit(Op::GetLocal(key_slot));
                let kc = chunk.add_const(k);
                chunk.emit(Op::Const(kc));
                chunk.emit(if needs_eql(k) { Op::Eql2 } else { Op::Eq2 });
                body_jumps.push(chunk.emit(Op::JumpIfTruthy(0)));
            }
            let j_next = chunk.emit(Op::Jump(0));
            let body_pc = chunk.code.len() as u32;
            for j in body_jumps {
                chunk.code[j] = Op::JumpIfTruthy(body_pc);
            }
            chunk.emit(Op::Pop);
            scope.stack_depth = saved_depth;
            self.compile_sequence(&parts[1..], chunk, scope, macro_env)?;
            end_jumps.push(chunk.emit(Op::Jump(0)));
            let next_pc = chunk.code.len() as u32;
            chunk.code[j_next] = Op::Jump(next_pc);
            scope.stack_depth = saved_depth + 1;
        }
        if !matched_unconditional {
            if exhaustive {
                chunk.emit(Op::RaiseTypeError);
            } else {
                chunk.emit(Op::Pop);
                chunk.emit(Op::Nil);
            }
        }
        let end_pc = chunk.code.len() as u32;
        for j in end_jumps {
            chunk.code[j] = Op::Jump(end_pc);
        }
        scope.stack_depth = saved_depth + 1;
        Ok(())
    }

    fn compile_dotimes(
        &mut self,
        items: &[Value],
        chunk: &mut BytecodeChunk,
        scope: &mut CompilerScope,
        macro_env: &mut LexicalEnv,
        form: Value,
    ) -> Result<(), ControlSignal> {
        if items.len() < 2 {
            return Err(self.make_error("PROGRAM-ERROR", "DOTIMES requires binding list", form));
        }
        let spec = self
            .heap
            .list_to_vec(items[1])
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, items[1]))?;
        if spec.len() < 2 || spec.len() > 3 {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                "DOTIMES binding must be (var count [result])",
                items[1],
            ));
        }
        if spec[0].as_symbol_raw().is_none() {
            return Err(self.make_error("PROGRAM-ERROR", "DOTIMES var must be a symbol", spec[0]));
        }
        let result_expr = spec.get(2).copied().unwrap_or(Value::NIL);
        let g_limit = self.gensym_val("DT-LIMIT");
        let block_sym = self.heap.symbols.intern_cl("BLOCK");
        let do_sym = self.heap.symbols.intern_cl("DO");
        let ge_sym = self.heap.symbols.intern_cl(">=");
        let one_plus = self.heap.symbols.intern_cl("1+");

        let mut decls = Vec::new();
        let mut stmts = Vec::new();
        for &b in &items[2..] {
            if self.check_elidable_declare(b)? && stmts.is_empty() {
                decls.push(b);
            } else {
                stmts.push(b);
            }
        }
        // `(block nil (let ((limit count)) (do ((var 0 (1+ var))) ((>= var limit) result) <decls> ,@stmts)))`
        let step_expr = self.heap.list(&[one_plus, spec[0]]);
        let v_clause = self.heap.list(&[spec[0], Value::from_fixnum(0), step_expr]);
        let l_clause = self.heap.list(&[g_limit, spec[1]]);
        let var_clauses = self.heap.list(&[l_clause, v_clause]);
        let end_test = self.heap.list(&[ge_sym, spec[0], g_limit]);
        let end_clause = self.heap.list(&[end_test, result_expr]);
        let mut do_parts = vec![do_sym, var_clauses, end_clause];
        do_parts.extend(decls);
        do_parts.extend(stmts);
        let do_form = self.heap.list(&do_parts);
        let block_form = self.heap.list(&[block_sym, Value::NIL, do_form]);
        self.compile_expr(block_form, chunk, scope, macro_env)
    }

    fn append_destructure_bindings(
        &mut self,
        pattern: &LambdaList,
        src_sym: Value,
        bindings: &mut Vec<Value>,
    ) -> Result<(), ControlSignal> {
        let car_sym = self.heap.symbols.intern_cl("CAR");
        let cdr_sym = self.heap.symbols.intern_cl("CDR");
        let if_sym = self.heap.symbols.intern_cl("IF");
        let not_sym = self.heap.symbols.intern_cl("NOT");
        let null_sym = self.heap.symbols.intern_cl("NULL");
        let eq_sym = self.heap.symbols.intern_cl("EQ");
        let quote_sym = self.heap.symbols.intern_cl("QUOTE");
        let getf_sym = self.heap.symbols.intern_cl("GETF");

        if let Some(whole_sym) = pattern.whole {
            bindings.push(
                self.heap
                    .list(&[Value::from_symbol_raw(whole_sym.0), src_sym]),
            );
        }
        let g_cur = self.gensym_val("DB-CUR");
        bindings.push(self.heap.list(&[g_cur, src_sym]));

        let bind_pat = |vm: &mut Self,
                        p: &ParamPattern,
                        val_expr: Value,
                        b: &mut Vec<Value>|
         -> Result<(), ControlSignal> {
            match p {
                ParamPattern::Symbol(s) => {
                    b.push(vm.heap.list(&[Value::from_symbol_raw(s.0), val_expr]));
                }
                ParamPattern::Destructure(sub) => {
                    if sub.is_empty() {
                        return Err(vm.make_error(
                            "COMPILE-BAILOUT",
                            "Empty destructuring pattern checks NIL at runtime",
                            Value::NIL,
                        ));
                    }
                    let g_sub = vm.gensym_val("DB-SUB");
                    b.push(vm.heap.list(&[g_sub, val_expr]));
                    vm.append_destructure_bindings(sub, g_sub, b)?;
                }
            }
            Ok(())
        };

        if let Some(whole_pat) = pattern.whole_pattern.clone() {
            bind_pat(self, &whole_pat, src_sym, bindings)?;
        }

        for req in &pattern.required {
            let head_expr = self.heap.list(&[car_sym, g_cur]);
            bind_pat(self, req, head_expr, bindings)?;
            let tail_expr = self.heap.list(&[cdr_sym, g_cur]);
            let next_cur = self.gensym_val("DB-CUR");
            bindings.push(self.heap.list(&[next_cur, tail_expr]));
            // Note: we reuse `g_cur` name vs binding a chain? Wait — update cursor symbol isn't needed if we rebind or use `let*` shadowing `g_cur` itself!
            // Rebinding the same gensym `g_cur` in `LET*` keeps every subsequent step clean!
            let _ = next_cur;
            bindings.pop();
            bindings.push(self.heap.list(&[g_cur, tail_expr]));
        }

        for opt in &pattern.optional {
            let g_sup = self.gensym_val("DB-SUP");
            let null_cur = self.heap.list(&[null_sym, g_cur]);
            let sup_expr = self.heap.list(&[not_sym, null_cur]);
            bindings.push(self.heap.list(&[g_sup, sup_expr]));
            let car_cur = self.heap.list(&[car_sym, g_cur]);
            let val_expr = self.heap.list(&[if_sym, g_sup, car_cur, opt.default]);
            bind_pat(self, &opt.pattern, val_expr, bindings)?;
            if let Some(sp_sym) = opt.supplied_p {
                bindings.push(self.heap.list(&[Value::from_symbol_raw(sp_sym.0), g_sup]));
            }
            let cdr_cur = self.heap.list(&[cdr_sym, g_cur]);
            let next_expr = self.heap.list(&[if_sym, g_sup, cdr_cur, Value::NIL]);
            bindings.push(self.heap.list(&[g_cur, next_expr]));
        }

        if let Some(rest_pat) = &pattern.rest {
            bind_pat(self, rest_pat, g_cur, bindings)?;
        }

        if !pattern.keys.is_empty() {
            let sentinel = self.gensym_val("DB-MISS");
            let q_sentinel = self.heap.list(&[quote_sym, sentinel]);
            for kp in &pattern.keys {
                let g_got = self.gensym_val("DB-GOT");
                let g_sup = self.gensym_val("DB-KSUP");
                let kw_val = Value::from_symbol_raw(kp.keyword.0);
                let getf_expr = self.heap.list(&[getf_sym, g_cur, kw_val, q_sentinel]);
                bindings.push(self.heap.list(&[g_got, getf_expr]));
                let eq_miss = self.heap.list(&[eq_sym, g_got, q_sentinel]);
                let sup_expr = self.heap.list(&[not_sym, eq_miss]);
                bindings.push(self.heap.list(&[g_sup, sup_expr]));
                let val_expr = self.heap.list(&[if_sym, g_sup, g_got, kp.default]);
                bind_pat(self, &kp.pattern, val_expr, bindings)?;
                if let Some(sp_sym) = kp.supplied_p {
                    bindings.push(self.heap.list(&[Value::from_symbol_raw(sp_sym.0), g_sup]));
                }
            }
        }

        for &(aux_sym, init_expr) in &pattern.aux {
            bindings.push(
                self.heap
                    .list(&[Value::from_symbol_raw(aux_sym.0), init_expr]),
            );
        }
        Ok(())
    }

    fn compile_destructuring_bind(
        &mut self,
        items: &[Value],
        chunk: &mut BytecodeChunk,
        scope: &mut CompilerScope,
        macro_env: &mut LexicalEnv,
        form: Value,
    ) -> Result<(), ControlSignal> {
        if items.len() < 3 {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                "DESTRUCTURING-BIND requires pattern and expression",
                form,
            ));
        }
        let pattern = self.parse_lambda_list(items[1], true)?;
        let g_root = self.gensym_val("DB-ROOT");
        let let_star_sym = self.heap.symbols.intern_cl("LET*");
        let mut bindings = vec![self.heap.list(&[g_root, items[2]])];
        self.append_destructure_bindings(&pattern, g_root, &mut bindings)?;
        let bind_list = self.heap.list(&bindings);
        let mut parts = Vec::with_capacity(items.len());
        parts.push(let_star_sym);
        parts.push(bind_list);
        parts.extend_from_slice(&items[3..]);
        let expanded = self.heap.list(&parts);
        self.compile_expr(expanded, chunk, scope, macro_env)
    }

    fn compile_psetf(
        &mut self,
        items: &[Value],
        chunk: &mut BytecodeChunk,
        scope: &mut CompilerScope,
        macro_env: &mut LexicalEnv,
        form: Value,
    ) -> Result<(), ControlSignal> {
        if items.len() <= 1 {
            chunk.emit(Op::Nil);
            scope.stack_depth += 1;
            return Ok(());
        }
        if !(items.len() - 1).is_multiple_of(2) {
            return Err(self.make_error("PROGRAM-ERROR", "PSETF requires place/value pairs", form));
        }
        let base_depth = scope.stack_depth;
        let mut planned = Vec::with_capacity((items.len() - 1) / 2);
        for pair in items[1..].as_chunks::<2>().0 {
            let plan = self.plan_place(pair[0], scope, macro_env, form)?;
            if matches!(plan, PlacePlan::SetfExpander(_)) {
                return Err(self.make_error(
                    "COMPILE-BAILOUT",
                    "PSETF SETF expander stays in Tier-0 AST",
                    form,
                ));
            }
            let sub_slots = self.eval_place_subforms(&plan, chunk, scope, macro_env)?;
            let val_slot = scope.stack_depth;
            self.compile_expr(pair[1], chunk, scope, macro_env)?;
            planned.push((plan, sub_slots, val_slot));
        }
        for (plan, sub_slots, val_slot) in planned.into_iter().rev() {
            self.emit_write_planned_place(&plan, &sub_slots, val_slot, chunk, scope);
            chunk.emit(Op::Pop);
            scope.stack_depth -= 1;
        }
        chunk.emit(Op::Nil);
        chunk.emit(Op::TrimLocals(base_depth));
        scope.stack_depth = base_depth + 1;
        Ok(())
    }

    fn compile_rotatef_or_shiftf(
        &mut self,
        items: &[Value],
        is_rotatef: bool,
        chunk: &mut BytecodeChunk,
        scope: &mut CompilerScope,
        macro_env: &mut LexicalEnv,
        form: Value,
    ) -> Result<(), ControlSignal> {
        let place_end = if is_rotatef {
            items.len()
        } else {
            if items.len() < 3 {
                return Err(self.make_error(
                    "PROGRAM-ERROR",
                    "SHIFTF requires at least one place and a value",
                    form,
                ));
            }
            items.len() - 1
        };
        if items.len() <= 2 {
            if is_rotatef {
                chunk.emit(Op::Nil);
                scope.stack_depth += 1;
                return Ok(());
            }
        }
        let base_depth = scope.stack_depth;
        let mut places = Vec::with_capacity(place_end - 1);
        for &p in &items[1..place_end] {
            let plan = self.plan_place(p, scope, macro_env, form)?;
            if matches!(plan, PlacePlan::SetfExpander(_)) {
                return Err(self.make_error(
                    "COMPILE-BAILOUT",
                    "ROTATEF/SHIFTF SETF expander stays in Tier-0 AST",
                    form,
                ));
            }
            let sub_slots = self.eval_place_subforms(&plan, chunk, scope, macro_env)?;
            places.push((plan, sub_slots));
        }
        let mut read_slots = Vec::with_capacity(items.len());
        for (plan, sub_slots) in &places {
            let slot = scope.stack_depth;
            if let PlacePlan::Var(sym) = plan {
                self.emit_load_var(*sym, chunk, scope)?;
            } else {
                self.emit_read_planned_place(plan, sub_slots, chunk, scope);
            }
            read_slots.push(slot);
        }
        if !is_rotatef {
            let new_slot = scope.stack_depth;
            self.compile_expr(items[items.len() - 1], chunk, scope, macro_env)?;
            read_slots.push(new_slot);
        }
        let n = places.len();
        for (i, (plan, sub_slots)) in places.into_iter().enumerate() {
            let src_idx = if is_rotatef { (i + 1) % n } else { i + 1 };
            self.emit_write_planned_place(&plan, &sub_slots, read_slots[src_idx], chunk, scope);
            chunk.emit(Op::Pop);
            scope.stack_depth -= 1;
        }
        if is_rotatef {
            chunk.emit(Op::Nil);
        } else {
            chunk.emit(Op::GetLocal(read_slots[0]));
        }
        scope.stack_depth += 1;
        chunk.emit(Op::TrimLocals(base_depth));
        scope.stack_depth = base_depth + 1;
        Ok(())
    }

    fn compile_macrolet(
        &mut self,
        items: &[Value],
        chunk: &mut BytecodeChunk,
        scope: &mut CompilerScope,
        macro_env: &mut LexicalEnv,
        _form: Value,
    ) -> Result<(), ControlSignal> {
        if items.len() < 2 {
            chunk.emit(Op::Nil);
            scope.stack_depth += 1;
            return Ok(());
        }
        let defs = self
            .heap
            .list_to_vec(items[1])
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, items[1]))?;
        let saved_lm_len = macro_env.local_macros.len();
        for def in defs {
            let def_parts = self
                .heap
                .list_to_vec(def)
                .map_err(|m| self.make_error("PROGRAM-ERROR", &m, def))?;
            if def_parts.is_empty() {
                continue;
            }
            let Some(sym_raw) = def_parts[0].as_symbol_raw() else {
                continue;
            };
            let sym = SymbolId(sym_raw);
            let lambda_tail = self.heap.cdr(def).unwrap_or(Value::NIL);
            let cval = self.make_macro_closure(Some(sym), lambda_tail, macro_env)?;
            macro_env.bind_local_macro(sym, cval);
        }
        let res = self.compile_sequence(&items[2..], chunk, scope, macro_env);
        macro_env.truncate_local_macros(saved_lm_len);
        res
    }

    fn compile_with_slots(
        &mut self,
        items: &[Value],
        chunk: &mut BytecodeChunk,
        scope: &mut CompilerScope,
        macro_env: &mut LexicalEnv,
        form: Value,
    ) -> Result<(), ControlSignal> {
        if items.len() < 3 {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                "WITH-SLOTS requires slots and instance",
                form,
            ));
        }
        let slot_entries = self
            .heap
            .list_to_vec(items[1])
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, items[1]))?;
        let g_inst = self.gensym_val("WS-INST");
        let let_sym = self.heap.symbols.intern_cl("LET");
        let sm_sym = self.heap.symbols.intern_cl("SYMBOL-MACROLET");
        let sv_sym = self.heap.symbols.intern_cl("SLOT-VALUE");
        let quote_sym = self.heap.symbols.intern_cl("QUOTE");
        let mut sm_bindings = Vec::with_capacity(slot_entries.len());
        for entry in slot_entries {
            if let Ok(pair) = self.heap.list_to_vec(entry)
                && pair.len() == 2
            {
                let q_slot = self.heap.list(&[quote_sym, pair[1]]);
                let exp = self.heap.list(&[sv_sym, g_inst, q_slot]);
                sm_bindings.push(self.heap.list(&[pair[0], exp]));
            } else {
                let q_slot = self.heap.list(&[quote_sym, entry]);
                let exp = self.heap.list(&[sv_sym, g_inst, q_slot]);
                sm_bindings.push(self.heap.list(&[entry, exp]));
            }
        }
        let sm_bind_list = self.heap.list(&sm_bindings);
        let mut sm_parts = vec![sm_sym, sm_bind_list];
        sm_parts.extend_from_slice(&items[3..]);
        let sm_form = self.heap.list(&sm_parts);
        let inst_bind = self.heap.list(&[g_inst, items[2]]);
        let let_bindings = self.heap.list(&[inst_bind]);
        let expanded = self.heap.list(&[let_sym, let_bindings, sm_form]);
        self.compile_expr(expanded, chunk, scope, macro_env)
    }

    fn compile_with_output_to_string(
        &mut self,
        items: &[Value],
        chunk: &mut BytecodeChunk,
        scope: &mut CompilerScope,
        macro_env: &mut LexicalEnv,
        form: Value,
    ) -> Result<(), ControlSignal> {
        if items.len() < 2 {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                "WITH-OUTPUT-TO-STRING requires stream spec",
                form,
            ));
        }
        let spec = self
            .heap
            .list_to_vec(items[1])
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, items[1]))?;
        if spec.is_empty() {
            return Err(self.make_error("PROGRAM-ERROR", "Missing stream variable", items[1]));
        }
        if spec.len() > 1 && !spec[1].is_nil() {
            return Err(self.make_error(
                "COMPILE-BAILOUT",
                "WITH-OUTPUT-TO-STRING with string-form or options stays in Tier-0 AST",
                items[1],
            ));
        }
        let stream_var = spec[0];
        let let_sym = self.heap.symbols.intern_cl("LET");
        let make_sym = self.heap.symbols.intern_cl("MAKE-STRING-OUTPUT-STREAM");
        let get_sym = self.heap.symbols.intern_cl("GET-OUTPUT-STREAM-STRING");
        let make_call = self.heap.list(&[make_sym]);
        let stream_bind = self.heap.list(&[stream_var, make_call]);
        let bindings = self.heap.list(&[stream_bind]);
        let mut parts = vec![let_sym, bindings];
        parts.extend_from_slice(&items[2..]);
        parts.push(self.heap.list(&[get_sym, stream_var]));
        let expanded = self.heap.list(&parts);
        self.compile_expr(expanded, chunk, scope, macro_env)
    }

    fn compile_with_input_from_string(
        &mut self,
        items: &[Value],
        chunk: &mut BytecodeChunk,
        scope: &mut CompilerScope,
        macro_env: &mut LexicalEnv,
        form: Value,
    ) -> Result<(), ControlSignal> {
        if items.len() < 2 {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                "WITH-INPUT-FROM-STRING requires stream spec",
                form,
            ));
        }
        let spec = self
            .heap
            .list_to_vec(items[1])
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, items[1]))?;
        if spec.len() < 2 {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                "WITH-INPUT-FROM-STRING requires var and string",
                items[1],
            ));
        }
        let stream_var = spec[0];
        let str_expr = spec[1];
        let mut start_expr = Value::from_fixnum(0);
        let mut end_expr = Value::NIL;
        for pair in spec[2..].chunks(2) {
            if pair.len() == 2 {
                let k = self.designator_str(pair[0]);
                if k == "START" {
                    start_expr = pair[1];
                } else if k == "END" {
                    end_expr = pair[1];
                }
            }
        }
        let let_sym = self.heap.symbols.intern_cl("LET");
        let make_sym = self.heap.symbols.intern_cl("MAKE-STRING-INPUT-STREAM");
        let init_call = self.heap.list(&[make_sym, str_expr, start_expr, end_expr]);
        let stream_bind = self.heap.list(&[stream_var, init_call]);
        let bindings = self.heap.list(&[stream_bind]);
        let mut parts = vec![let_sym, bindings];
        parts.extend_from_slice(&items[2..]);
        let expanded = self.heap.list(&parts);
        self.compile_expr(expanded, chunk, scope, macro_env)
    }

    fn compile_tagbody_stmts(
        &mut self,
        stmts: &[Value],
        chunk: &mut BytecodeChunk,
        scope: &mut CompilerScope,
        macro_env: &mut LexicalEnv,
    ) -> Result<(), ControlSignal> {
        let saved_tags_len = scope.tagbody_tags.len();
        let cur_depth = scope.stack_depth;
        let cur_dyn = scope.dyn_depth;
        for &item in stmts {
            if item.is_symbol() || self.heap.is_integer(item) {
                scope
                    .tagbody_tags
                    .push((item, None, Vec::new(), cur_depth, cur_dyn));
            }
        }
        for &item in stmts {
            if item.is_symbol() || self.heap.is_integer(item) {
                let label_pc = chunk.code.len() as u32;
                if let Some(entry) = scope
                    .tagbody_tags
                    .iter_mut()
                    .rev()
                    .find(|t| self.values_eql(t.0, item))
                {
                    entry.1 = Some(label_pc);
                    for pending_jmp in entry.2.drain(..) {
                        chunk.code[pending_jmp] = Op::Jump(label_pc);
                    }
                }
            } else if !self.check_elidable_declare(item)? {
                self.compile_expr(item, chunk, scope, macro_env)?;
                chunk.emit(Op::Pop);
                scope.stack_depth = cur_depth;
            }
        }
        scope.tagbody_tags.truncate(saved_tags_len);
        Ok(())
    }

    fn compile_sequence(
        &mut self,
        forms: &[Value],
        chunk: &mut BytecodeChunk,
        scope: &mut CompilerScope,
        macro_env: &mut LexicalEnv,
    ) -> Result<(), ControlSignal> {
        let saved_sp = scope.var_shadows.len();
        let saved_ty = scope.var_types.as_ref().map_or(0, |v| v.len());
        let saved_il = scope.inline_decls.as_ref().map_or(0, |v| v.len());
        let body_specials = self.collect_declared_specials(forms);
        for sp in body_specials {
            scope.mark_special(sp);
        }
        let body_types = self.collect_declared_types(forms);
        if !body_types.is_empty() {
            scope
                .var_types
                .get_or_insert_with(Box::default)
                .extend(body_types);
        }
        let body_inline_decls = self.collect_declared_inline_decls(forms);
        if !body_inline_decls.is_empty() {
            scope
                .inline_decls
                .get_or_insert_with(Box::default)
                .extend(body_inline_decls);
        }
        let mut active = Vec::with_capacity(forms.len());
        for &f in forms {
            if !self.check_elidable_declare(f)? {
                active.push(f);
            }
        }
        if active.is_empty() {
            chunk.emit(Op::Nil);
            scope.stack_depth += 1;
            scope.var_shadows.truncate(saved_sp);
            if let Some(vt) = scope.var_types.as_mut() {
                vt.truncate(saved_ty);
            }
            if let Some(il) = scope.inline_decls.as_mut() {
                il.truncate(saved_il);
            }
            return Ok(());
        }
        for (i, &f) in active.iter().enumerate() {
            self.compile_expr(f, chunk, scope, macro_env)?;
            if i + 1 < active.len() {
                chunk.emit(Op::Pop);
                scope.stack_depth -= 1;
            }
        }
        scope.var_shadows.truncate(saved_sp);
        if let Some(vt) = scope.var_types.as_mut() {
            vt.truncate(saved_ty);
        }
        if let Some(il) = scope.inline_decls.as_mut() {
            il.truncate(saved_il);
        }
        Ok(())
    }

    /// Execute a compiled `BytecodeChunk` reference on the flat register/stack VM loop.
    pub fn exec_bytecode(
        &mut self,
        chunk: &BytecodeChunk,
        initial_args: &[Value],
    ) -> Result<Value, ControlSignal> {
        if self.debug_flags == 0
            && self.fuel_remaining.is_none()
            && chunk.has_loop
            && jit_min_max_arity(chunk).is_some()
            && !chunk.has_prologue_box
            && !chunk.has_dyn_prologue
            && chunk.closure_protos.is_empty()
            && let Some(jit) = compile_chunk_to_jit(chunk)
        {
            let uses_cons = chunk.code.iter().any(|op| matches!(op, Op::Cons));
            if let Some(res) =
                self.call_jit_with_vm(&jit, initial_args, None, uses_cons, true, true)
            {
                return res;
            }
        }
        self.exec_bytecode_inner(Some(chunk), None, None, initial_args)
    }

    /// Execute `self.bytecode_chunks[bc_idx]` with zero `BytecodeChunk` cloning.
    pub fn exec_bytecode_idx(
        &mut self,
        bc_idx: u32,
        initial_args: &[Value],
    ) -> Result<Value, ControlSignal> {
        if let Some(res) = self.maybe_try_jit_idx(bc_idx, None, initial_args) {
            return res;
        }
        self.exec_bytecode_inner(None, Some(bc_idx), None, initial_args)
    }

    /// Execute `self.bytecode_chunks[bc_idx]` on behalf of closure `self.closures[c_idx]`.
    pub fn exec_bytecode_closure_idx(
        &mut self,
        c_idx: u32,
        bc_idx: u32,
        initial_args: &[Value],
    ) -> Result<Value, ControlSignal> {
        if let Some(res) = self.maybe_try_jit_idx(bc_idx, Some(c_idx), initial_args) {
            return res;
        }
        self.exec_bytecode_inner(None, Some(bc_idx), Some(c_idx), initial_args)
    }

    #[inline(always)]
    fn prepare_jit_ctx(
        &mut self,
        closure_idx: Option<u32>,
        min_spare: usize,
        min_float_spare: usize,
    ) -> (JitRuntimeCtx, usize) {
        if min_float_spare > 0
            && self
                .heap
                .floats
                .capacity()
                .saturating_sub(self.heap.floats.len())
                < min_float_spare
        {
            self.heap.floats.reserve(min_float_spare);
        }
        let mut ctx = JitRuntimeCtx::new_empty(closure_idx);
        self.refresh_jit_ctx(&mut ctx, min_spare);
        (ctx, self.jit_dyn_saves.len())
    }

    #[inline(always)]
    fn sync_ht_dirty(&mut self, ctx: &mut JitRuntimeCtx) {
        let dirty = ctx.ht_dirty;
        if dirty == 0 || self.jit_ht_descs.is_empty() {
            return;
        }
        ctx.ht_dirty = 0;
        if dirty <= 8 {
            for &raw_idx in &ctx.ht_dirty_buf[..dirty as usize] {
                let idx = raw_idx as usize;
                if let (Some(desc), Some(ht)) = (
                    self.jit_ht_descs.get(idx),
                    self.heap.hash_tables.get_mut(idx),
                ) {
                    rucl_jit::sync_ht_desc_one(desc, ht);
                }
            }
            return;
        }
        rucl_jit::sync_ht_descs_from_slice(&self.jit_ht_descs, &mut self.heap.hash_tables);
    }

    #[inline(always)]
    fn sync_bridges_to_cells(&mut self) {
        if !self.env_cell_bridges.is_empty() {
            for (&cid, rc) in &self.env_cell_bridges {
                if let Some(slot) = self.lexical_cells.get_mut(cid as usize) {
                    *slot = *rc.borrow();
                }
            }
        }
    }

    #[inline(always)]
    fn sync_cells_to_bridges(&mut self) {
        if !self.env_cell_bridges.is_empty() {
            for (&cid, rc) in &self.env_cell_bridges {
                if let Some(&v) = self.lexical_cells.get(cid as usize) {
                    *rc.borrow_mut() = v;
                }
            }
        }
    }

    #[inline(always)]
    fn finish_jit_ctx(&mut self, ctx: &mut JitRuntimeCtx, dyn_mark: usize) {
        {
            let (nursery, _, total_alloc) = self.heap.conses.jit_buffers_mut(0);
            ctx.sync_to_vecs(nursery, total_alloc, &mut self.heap.floats);
        }
        self.sync_ht_dirty(ctx);
        if self.in_jit_depth == 0 {
            self.sync_cells_to_bridges();
        }
        ctx.sync_dyn_saves_to_vec(&mut self.jit_dyn_saves);
        self.flush_jit_str_slices(ctx);
        while self.jit_dyn_saves.len() > dyn_mark {
            let save = self.jit_dyn_saves.pop().unwrap();
            self.heap.symbols.set_val(SymbolId(save.sym), Value(save.val));
        }
    }

    pub(crate) fn eval_abs(&mut self, x: Value) -> Result<Value, ControlSignal> {
        if let Some(n) = x.as_fixnum() {
            let abs = i128::from(n).abs();
            if abs <= i128::from(Value::MOST_POSITIVE_FIXNUM) {
                return Ok(Value::from_fixnum(abs as i64));
            }
            return Ok(self.heap.alloc_bigint(rucl_core::BigInt::from_i128(abs)));
        }
        if let Some(n) = self.heap.get_bigint(x) {
            return Ok(self.heap.alloc_bigint(n.abs()));
        }
        if let Some((num, den)) = self.heap.get_ratio_big(x) {
            return self
                .heap
                .alloc_ratio_big(num.abs(), den)
                .map_err(|m| self.make_error("ARITHMETIC-ERROR", &m, x));
        }
        if let Some((re, im)) = self.heap.get_complex(x) {
            let is_double =
                self.heap.get_double_f64(re).is_some() || self.heap.get_double_f64(im).is_some();
            let r = self.num_to_f64(re)?.hypot(self.num_to_f64(im)?);
            return Ok(self.alloc_float_prec(r, is_double));
        }
        if let Some(f) = x.as_f32() {
            return Ok(Value::from_f32(f.abs()));
        }
        let f = self.num_to_f64(x)?;
        Ok(self.heap.alloc_f64(f.abs()))
    }

    #[inline(always)]
    fn jit_host_error_signal(&mut self) -> ControlSignal {
        let sig = self
            .jit_last_signal
            .take()
            .unwrap_or_else(|| self.make_error("SIMPLE-ERROR", "JIT host error", Value::NIL));
        if !matches!(sig, ControlSignal::ReturnFrom { .. }) {
            self.multiple_values.clear();
        }
        sig
    }

    #[inline(always)]
    fn call_jit_with_vm(
        &mut self,
        jit: &JitCode,
        args: &[Value],
        closure_idx: Option<u32>,
        uses_cons: bool,
        uses_floats: bool,
        has_loop: bool,
    ) -> Option<Result<Value, ControlSignal>> {
        let min_spare = if uses_cons {
            if has_loop { 65_536 } else { 16 }
        } else {
            0
        };
        let min_float_spare = if uses_floats {
            if has_loop { 16_384 } else { 64 }
        } else {
            0
        };
        let (mut ctx, dyn_mark) = self.prepare_jit_ctx(closure_idx, min_spare, min_float_spare);
        if let Some(prof) = self.host_call_profile.as_deref_mut() {
            prof.record_jit_entry();
        }
        self.in_jit_depth += 1;
        let outcome = jit.call_with_ctx(args, &mut ctx, self);
        self.in_jit_depth -= 1;
        self.finish_jit_ctx(&mut ctx, dyn_mark);
        match outcome {
            JitHostCallResult::Value(val) => {
                if ctx.mv_active == 0 {
            self.multiple_values.clear();
        } else if (2..=4).contains(&ctx.mv_active) {
            self.multiple_values.clear();
            self.multiple_values.push(val);
            self.multiple_values.push(Value(ctx.mv_val1));
            if ctx.mv_active >= 3 {
                self.multiple_values.push(Value(ctx.mv_val2));
            }
            if ctx.mv_active >= 4 {
                self.multiple_values.push(Value(ctx.mv_val3));
            }
        }
                Some(Ok(val))
            }
            JitHostCallResult::Deopt => {
                if let Some(prof) = self.host_call_profile.as_deref_mut() {
                    prof.record_deopt();
                }
                self.multiple_values.clear();
                None
            }
            JitHostCallResult::HostError => Some(Err(self.jit_host_error_signal())),
        }
    }

    /// Invoke a 2-arg callable across `(k, v)` pairs, hoisting JIT context and pre-compiling hot targets once per batch.
    pub(crate) fn map_2arg_pairs(
        &mut self,
        fn_val: Value,
        pairs: &[(Value, Value)],
    ) -> Result<(), ControlSignal> {
        if pairs.is_empty() {
            return Ok(());
        }
        let target_bc_closure = match fn_val.as_function() {
            Some((2, idx)) => Some((idx, None)),
            Some((0, c_idx)) => {
                let ci = c_idx as usize;
                let bc_opt = if let Some(bc) = self.closures[ci].compiled_bc {
                    Some(bc)
                } else if self.evaluator_mode() != crate::EvaluatorMode::Interpret {
                    self.closures[ci].call_count = self.closures[ci]
                        .call_count
                        .saturating_add(u32::try_from(pairs.len()).unwrap_or(u32::MAX));
                    self.compile_closure_idx(ci)?
                } else {
                    None
                };
                bc_opt.map(|bc| (bc, Some(c_idx)))
            }
            _ => None,
        };
        if let Some((bc_idx, closure_idx)) = target_bc_closure
            && self.fuel_remaining.is_none()
            && let Some(abi) = jit_chunk_abi(&self.bytecode_chunks[bc_idx as usize])
            && !abi.needs_prep
            && abi.min_arity <= 2
            && abi.max_call_arity >= 2
        {
            if self.jit_entries.len() < self.bytecode_chunks.len() {
                self.jit_entries.resize(self.bytecode_chunks.len(), 0);
            }
            if self.bytecode_chunks[bc_idx as usize].jit_code.is_some()
                && !self.is_jit_valid(bc_idx)
            {
                self.invalidate_jit_idx(bc_idx);
            }
            let is_compile_mode = matches!(self.evaluator_mode(), crate::EvaluatorMode::Compile);
            let chunk = &mut self.bytecode_chunks[bc_idx as usize];
            chunk.exec_count = chunk.exec_count.saturating_add(pairs.len() as u64);
            if chunk.jit_code.is_none() && !chunk.jit_attempted {
                let threshold = if is_compile_mode { 2 } else { 128 };
                if chunk.has_loop || chunk.exec_count >= threshold || pairs.len() >= 8 {
                    let mut visiting = Vec::with_capacity(8);
                    self.try_compile_chunk_jit_idx(bc_idx, &mut visiting);
                }
            }
            let chunk = &self.bytecode_chunks[bc_idx as usize];
            if let Some(jit) = chunk.jit_code.clone() {
                let uses_cons = chunk.jit_uses_cons;
                let uses_floats = chunk.jit_uses_floats;
                let has_loop = chunk.has_loop;
                let min_spare = if uses_cons {
                    (pairs.len() * if has_loop { 16 } else { 4 }).clamp(64, 65_536)
                } else {
                    0
                };
                let min_float_spare = if uses_floats {
                    (pairs.len() * 4).clamp(64, 16_384)
                } else {
                    0
                };
                let (mut ctx, dyn_mark) =
                    self.prepare_jit_ctx(closure_idx, min_spare, min_float_spare);
                let batch_res = jit.call_2arg_batch(pairs, &mut ctx, self);
                self.finish_jit_ctx(&mut ctx, dyn_mark);
                if !self.env_cell_bridges.is_empty() {
                    self.sync_cells_to_bridges();
                }
                return match batch_res {
                    Ok(()) => {
                        self.multiple_values.clear();
                        Ok(())
                    }
                    Err((_, JitHostCallResult::HostError)) => Err(self.jit_host_error_signal()),
                    Err((idx, JitHostCallResult::Deopt | JitHostCallResult::Value(_))) => {
                        self.multiple_values.clear();
                        let (k, v) = pairs[idx];
                        self.exec_bytecode_inner(None, Some(bc_idx), closure_idx, &[k, v])?;
                        for &(rk, rv) in &pairs[(idx + 1)..] {
                            self.call_function_fast(fn_val, &[rk, rv])?;
                        }
                        Ok(())
                    }
                };
            }
        }
        for &(k, v) in pairs {
            self.call_function_fast(fn_val, &[k, v])?;
        }
        Ok(())
    }

    #[inline]
    fn is_jit_valid(&self, bc_idx: u32) -> bool {
        let chunk = &self.bytecode_chunks[bc_idx as usize];
        chunk
            .jit_callees
            .iter()
            .all(|&(sym, expected)| self.heap.symbols.get(sym).function == expected)
            && chunk.jit_gfs.iter().all(|&(gf_idx, expected_epoch)| {
                self.generics
                    .get(gf_idx as usize)
                    .is_some_and(|gf| gf.gf_epoch == expected_epoch)
            })
    }

    fn invalidate_jit_idx(&mut self, bc_idx: u32) {
        let chunk = &mut self.bytecode_chunks[bc_idx as usize];
        chunk.jit_code = None;
        chunk.jit_attempted = false;
        chunk.jit_callees.clear();
        chunk.jit_gfs.clear();
        chunk.jit_uses_cons = false;
        chunk.jit_uses_floats = false;
        if (bc_idx as usize) < self.jit_entries.len() {
            self.jit_entries[bc_idx as usize] = 0;
        }
        if (bc_idx as usize) < self.jit_arities.len() {
            self.jit_arities[bc_idx as usize] = 0;
        }
        self.jit_closure_descs_dirty = true;
    }

    #[inline]
    fn maybe_try_jit_idx(
        &mut self,
        bc_idx: u32,
        closure_idx: Option<u32>,
        args: &[Value],
    ) -> Option<Result<Value, ControlSignal>> {
        if self.fuel_remaining.is_some() || self.debug_flags != 0 {
            return None;
        }
        let chunk_meta = &self.bytecode_chunks[bc_idx as usize];
        let abi = jit_chunk_abi(chunk_meta)?;
        if !abi.needs_prep
            && (args.len() < usize::from(abi.min_arity)
                || args.len() > usize::from(abi.max_call_arity))
        {
            return None;
        }
        let eff_arity = abi.frame_param_slots;
        let needs_prep = abi.needs_prep;
        if self.jit_entries.len() < self.bytecode_chunks.len() {
            self.jit_entries.resize(self.bytecode_chunks.len(), 0);
        }
        if self.bytecode_chunks[bc_idx as usize].jit_code.is_some()
            && !(self.bytecode_chunks[bc_idx as usize].jit_callees.is_empty()
                && self.bytecode_chunks[bc_idx as usize].jit_gfs.is_empty())
            && !self.is_jit_valid(bc_idx)
        {
            self.invalidate_jit_idx(bc_idx);
        }
        let is_compile_mode = matches!(self.evaluator_mode(), crate::EvaluatorMode::Compile);
        let chunk = &mut self.bytecode_chunks[bc_idx as usize];
        chunk.exec_count = chunk.exec_count.saturating_add(1);
        if chunk.jit_code.is_none() && !chunk.jit_attempted {
            let threshold = if is_compile_mode { 2 } else { 128 };
            if chunk.has_loop || chunk.exec_count >= threshold {
                let mut visiting = Vec::with_capacity(8);
                self.try_compile_chunk_jit_idx(bc_idx, &mut visiting);
            }
        }
        let chunk = &self.bytecode_chunks[bc_idx as usize];
        if let Some(jit) = chunk.jit_code.clone() {
            let uses_cons = chunk.jit_uses_cons;
            let uses_floats = chunk.jit_uses_floats;
            let has_loop = chunk.has_loop;
            if needs_prep {
                let eff = eff_arity as usize;
                if eff <= 16 {
                    let mut prep_buf = [Value::UNBOUND; 16];
                    if let Err(sig) = self.prepare_chunk_slots(
                        args,
                        &mut prep_buf[..eff],
                        bc_idx,
                        Value::NIL,
                    ) {
                        return Some(Err(sig));
                    }
                    let res = self.call_jit_with_vm(
                        &jit,
                        &prep_buf[..eff],
                        closure_idx,
                        uses_cons,
                        uses_floats,
                        has_loop,
                    );
                    if res.is_none() {
                        self.record_chunk_deopt(bc_idx);
                    }
                    return res;
                }
                let mut prep_buf = [Value::UNBOUND; 64];
                if let Err(sig) = self.prepare_chunk_slots(
                    args,
                    &mut prep_buf[..eff],
                    bc_idx,
                    Value::NIL,
                ) {
                    return Some(Err(sig));
                }
                let res = self.call_jit_with_vm(
                    &jit,
                    &prep_buf[..eff],
                    closure_idx,
                    uses_cons,
                    uses_floats,
                    has_loop,
                );
                if res.is_none() {
                    self.record_chunk_deopt(bc_idx);
                }
                return res;
            }
            let res = self.call_jit_with_vm(
                &jit,
                args,
                closure_idx,
                uses_cons,
                uses_floats,
                has_loop,
            );
            if res.is_none() {
                self.record_chunk_deopt(bc_idx);
            }
            return res;
        }
        None
    }

    fn record_chunk_deopt(&mut self, bc_idx: u32) {
        let should_heal = {
            let chunk = &mut self.bytecode_chunks[bc_idx as usize];
            chunk.jit_deopt_count = chunk.jit_deopt_count.saturating_add(1);
            if !chunk.jit_conservative && chunk.jit_deopt_count >= 2 {
                chunk.jit_conservative = true;
                chunk.declared_fixnum_params = 0;
                true
            } else {
                false
            }
        };
        if should_heal {
            self.invalidate_jit_idx(bc_idx);
        }
    }

    /// Reuse the caller's live `JitRuntimeCtx` when calling a compiled bytecode chunk
    /// from `host_op::CALL_GLOBAL` (including `SinglePrimary` generic function methods like
    /// `cl-ppcre:scan`), skipping `JitRuntimeCtx::new_empty`, entry `refresh_jit_ctx`, and
    /// exit `finish_jit_ctx`.
    fn try_call_bc_reusing_ctx(
        &mut self,
        bc_idx: u32,
        args: &[Value],
        ctx: &mut JitRuntimeCtx,
    ) -> Option<Result<Value, ControlSignal>> {
        if self.fuel_remaining.is_some() || self.debug_flags != 0 {
            return None;
        }
        let chunk_meta = self.bytecode_chunks.get(bc_idx as usize)?;
        let abi = jit_chunk_abi(chunk_meta)?;
        if !abi.needs_prep
            && (args.len() < usize::from(abi.min_arity)
                || args.len() > usize::from(abi.max_call_arity))
        {
            return None;
        }
        if chunk_meta.jit_code.is_some()
            && !(chunk_meta.jit_callees.is_empty() && chunk_meta.jit_gfs.is_empty())
            && !self.is_jit_valid(bc_idx)
        {
            self.invalidate_jit_idx(bc_idx);
        }
        let chunk = &mut self.bytecode_chunks[bc_idx as usize];
        chunk.exec_count = chunk.exec_count.saturating_add(1);
        let hit_spec_gate = chunk.exec_count == 256;
        let jit = chunk.jit_code.as_ref()?.clone();
        let uses_cons = chunk.jit_uses_cons;
        let uses_floats = chunk.jit_uses_floats;
        let has_loop = chunk.has_loop;
        if hit_spec_gate
            && let Some(&first_arg) = args.first()
            && let Some((0, root_c)) = first_arg.as_function()
        {
            self.specialize_hot_closure_chain(root_c, ctx);
        }
        let min_spare = if uses_cons {
            if has_loop { 65_536 } else { 16 }
        } else {
            0
        };
        if min_spare > 0 && ctx.nursery_cap.saturating_sub(ctx.nursery_len) < min_spare {
            let (nursery, old, _) = self.heap.conses.jit_buffers_mut(min_spare as usize);
            ctx.refresh_from_vecs(nursery, old, &mut self.heap.floats, &self.jit_entries);
        }
        if uses_floats && ctx.floats_cap.saturating_sub(ctx.floats_len) < 64 {
            self.heap.floats.reserve(1024);
            let (nursery, old, _) = self.heap.conses.jit_buffers_mut(0);
            ctx.refresh_from_vecs(nursery, old, &mut self.heap.floats, &self.jit_entries);
        }

        let mut prep_buf = [Value::UNBOUND; 16];
        let call_args: &[Value] = if abi.needs_prep {
            let eff = abi.frame_param_slots as usize;
            if eff > 16 {
                return None;
            }
            if let Err(sig) = self.prepare_chunk_slots(args, &mut prep_buf[..eff], bc_idx, Value::NIL)
            {
                return Some(Err(sig));
            }
            &prep_buf[..eff]
        } else {
            args
        };

        let saved_closure_idx = ctx.cur_closure_idx;
        let saved_upvals_len = ctx.cur_upvals_len;
        let saved_upvals_ptr = ctx.cur_upvals_ptr;
        ctx.cur_closure_idx = u32::MAX;
        ctx.cur_upvals_len = 0;
        ctx.cur_upvals_ptr = std::ptr::null();
        let dyn_mark = self.jit_dyn_saves.len();

        if let Some(prof) = self.host_call_profile.as_deref_mut() {
            prof.record_jit_entry();
        }
        self.in_jit_depth += 1;
        let outcome = jit.call_with_ctx(call_args, ctx, self);
        self.in_jit_depth -= 1;

        ctx.cur_closure_idx = saved_closure_idx;
        ctx.cur_upvals_len = saved_upvals_len;
        ctx.cur_upvals_ptr = saved_upvals_ptr;
        ctx.sync_dyn_saves_to_vec(&mut self.jit_dyn_saves);
        self.flush_jit_str_slices(ctx);
        while self.jit_dyn_saves.len() > dyn_mark {
            let save = self.jit_dyn_saves.pop().unwrap();
            self.heap.symbols.set_val(SymbolId(save.sym), Value(save.val));
        }

        match outcome {
            JitHostCallResult::Value(val) => {
                if ctx.mv_active == 0 {
                    self.multiple_values.clear();
                } else if (2..=4).contains(&ctx.mv_active) {
                    self.multiple_values.clear();
                    self.multiple_values.push(val);
                    self.multiple_values.push(Value(ctx.mv_val1));
                    if ctx.mv_active >= 3 {
                        self.multiple_values.push(Value(ctx.mv_val2));
                    }
                    if ctx.mv_active >= 4 {
                        self.multiple_values.push(Value(ctx.mv_val3));
                    }
                }
                Some(Ok(val))
            }
            JitHostCallResult::Deopt => {
                if let Some(prof) = self.host_call_profile.as_deref_mut() {
                    prof.record_deopt();
                }
                self.multiple_values.clear();
                None
            }
            JitHostCallResult::HostError => Some(Err(self.jit_host_error_signal())),
        }
    }

    fn jit_host_dispatch(
        &mut self,
        ctx: &mut JitRuntimeCtx,
        op_kind: u32,
        op_arg: u64,
        args: &[Value],
    ) -> Result<Value, ControlSignal> {
        match op_kind {
            host_op::GET_CONST => {
                let bc = (op_arg >> 32) as usize;
                let idx = (op_arg & 0xFFFF_FFFF) as usize;
                Ok(self.bytecode_chunks[bc].consts[idx])
            }
            host_op::GET_GLOBAL => {
                let sym = SymbolId(op_arg as u32);
                let v = self.heap.symbols.val(sym);
                if v == Value::UNBOUND {
                    return Err(self.make_error(
                        "UNBOUND-VARIABLE",
                        &format!("Unbound variable {}", self.heap.symbols.name(sym)),
                        Value::from_symbol_raw(sym.0),
                    ));
                }
                Ok(v)
            }
            host_op::SET_GLOBAL => {
                let sym = SymbolId(op_arg as u32);
                let val = args[0];
                self.heap.symbols.set_val(sym, val);
                Ok(val)
            }
            host_op::GET_GLOBAL_FN => {
                let sym = SymbolId(op_arg as u32);
                let fn_val = self.heap.symbols.get(sym).function;
                if fn_val == Value::UNBOUND {
                    return Err(self.make_error(
                        "UNDEFINED-FUNCTION",
                        &format!("The function {} is undefined.", self.heap.symbols.name(sym)),
                        Value::from_symbol_raw(sym.0),
                    ));
                }
                Ok(fn_val)
            }
            host_op::GET_SETF_FN => {
                let sym = SymbolId(op_arg as u32);
                let Some(&fn_val) = self.setf_functions.get(&sym) else {
                    return Err(self.make_error(
                        "UNDEFINED-FUNCTION",
                        &format!(
                            "The function (SETF {}) is undefined.",
                            self.heap.symbols.name(sym)
                        ),
                        Value::from_symbol_raw(sym.0),
                    ));
                };
                Ok(fn_val)
            }
            host_op::CALL_GLOBAL => {
                let sym = SymbolId(op_arg as u32);
                let fn_val = self.heap.symbols.get(sym).function;
                if fn_val == Value::UNBOUND {
                    return Err(self.make_error(
                        "UNDEFINED-FUNCTION",
                        &format!("The function {} is undefined.", self.heap.symbols.name(sym)),
                        Value::from_symbol_raw(sym.0),
                    ));
                }
                match fn_val.as_function() {
                    Some((2, bc_idx)) => {
                        if let Some(res) = self.try_call_bc_reusing_ctx(bc_idx, args, ctx) {
                            return res;
                        }
                        self.exec_bytecode_idx(bc_idx, args)
                    }
                    Some((3, gf_idx)) => {
                        if sym.0 == self.make_instance_sym
                            && self.percent_make_instance_idx != u32::MAX
                            && self.boot_complete
                            && self.generics.get(gf_idx as usize).is_some_and(|gf| {
                                gf.methods.len() == 2
                                    && gf.methods.iter().all(|m| {
                                        m.qualifier == crate::MethodQualifier::Primary
                                            && m.eql_specializers.iter().all(Option::is_none)
                                    })
                            })
                        {
                            self.clear_stale_mv();
                            return self.invoke_builtin(self.percent_make_instance_idx, args);
                        }
                        match self.resolve_gf_dispatch(gf_idx, args, fn_val)? {
                            crate::CachedDispatch::SinglePrimary(m_fn) => match m_fn.as_function() {
                                Some((2, bc_idx)) => {
                                    if let Some(res) =
                                        self.try_call_bc_reusing_ctx(bc_idx, args, ctx)
                                    {
                                        return res;
                                    }
                                    self.exec_bytecode_idx(bc_idx, args)
                                }
                                Some((1, idx)) => {
                                    self.clear_stale_mv();
                                    self.invoke_builtin(idx, args)
                                }
                                Some((0, idx)) => self.call_closure_fast(idx, args),
                                _ => {
                                    let mut env = LexicalEnv::new();
                                    self.apply_function(m_fn, args, &mut env)
                                }
                            },
                            crate::CachedDispatch::Steps(steps) => {
                                let mut env = LexicalEnv::new();
                                self.exec_next_method_chain(args, &steps, &mut env, fn_val)
                            }
                        }
                    }
                    _ => self.call_function_fast(fn_val, args),
                }
            }
            host_op::CALL_BUILTIN => {
                if let Some(prof) = self.host_call_profile.as_deref_mut() {
                    *prof.builtin_calls.entry(op_arg as u32).or_insert(0) += 1;
                }
                self.clear_stale_mv();
                self.invoke_builtin(op_arg as u32, args)
            }
            host_op::CALL_BC => self.exec_bytecode_idx(op_arg as u32, args),
            host_op::CALL_INDIRECT => {
                let raw_fn = args[0];
                if let Some(prof) = self.host_call_profile.as_deref_mut() {
                    *prof.indirect_misses.entry(raw_fn.0).or_insert(0) += 1;
                }
                let call_args = &args[1..];
                let fn_val = if raw_fn.is_symbol() {
                    self.resolve_callable(raw_fn)?
                } else {
                    raw_fn
                };
                self.call_function_fast(fn_val, call_args)
            }
            host_op::CALL_SETF_FN => {
                let sym = SymbolId(op_arg as u32);
                let Some(&fn_val) = self.setf_functions.get(&sym) else {
                    return Err(self.make_error(
                        "UNDEFINED-FUNCTION",
                        &format!("Undefined (SETF {}) function", self.heap.symbols.name(sym)),
                        Value::from_symbol_raw(sym.0),
                    ));
                };
                let mut env = LexicalEnv::new();
                self.apply_setf_traced(sym, fn_val, args, &mut env)
            }
            host_op::MAKE_CLOSURE => {
                let caller_bc = (op_arg >> 32) as usize;
                let proto_idx = (op_arg & 0xFFFF_FFFF) as usize;
                let (proto_name, proto_params, proto_bc_idx, upval_cells) = {
                    let proto = &self.bytecode_chunks[caller_bc].closure_protos[proto_idx];
                    if proto.captures.is_empty() && proto.name.is_none() {
                        return Ok(Value::from_function(2, proto.bc_idx));
                    }
                    let mut upval_cells = crate::UpvalCells::default();
                    let mut local_i = 0_usize;
                    let active_c = ctx.cur_closure_idx as usize;
                    for &cap in &proto.captures {
                        let cid = match cap {
                            CaptureSrc::LocalCell(_) => {
                                let c = args[local_i].as_fixnum().unwrap_or(0) as u32;
                                local_i += 1;
                                c
                            }
                            CaptureSrc::OuterUpval(up_idx) => {
                                self.closures[active_c].upval_cells[up_idx as usize]
                            }
                        };
                        upval_cells.push(cid);
                    }
                    (proto.name, Rc::clone(&proto.params), proto.bc_idx, upval_cells)
                };
                let upval_len = upval_cells.len() as u64;
                let new_closure = Closure {
                    name: proto_name,
                    params: proto_params,
                    body: Rc::clone(&self.empty_closure_body),
                    env: LexicalEnv::new(),
                    docstring: None,
                    call_count: 0,
                    compiled_bc: Some(proto_bc_idx),
                    upval_cells,
                };
                let c_idx = self.closures.len() as u32;
                self.closures.push(new_closure);
                if self.jit_closure_bcs.len() == c_idx as usize {
                    self.jit_closure_bcs.push(proto_bc_idx);
                    ctx.set_closure_bcs(&self.jit_closure_bcs);
                }
                if self.jit_closure_upval_meta.len() == c_idx as usize {
                    let off = self.jit_closure_upval_data.len() as u64;
                    self.jit_closure_upval_data
                        .extend_from_slice(&self.closures[c_idx as usize].upval_cells);
                    self.jit_closure_upval_meta.push((off << 32) | upval_len);
                    ctx.set_closure_upvals(
                        &self.jit_closure_upval_meta,
                        &self.jit_closure_upval_data,
                    );
                }
                if self.jit_closure_flat_offs.len() == c_idx as usize {
                    let is_flat = self
                        .bytecode_chunks
                        .get(proto_bc_idx as usize)
                        .is_some_and(|ch| ch.flat_upvals);
                    if is_flat && upval_len > 0 {
                        let old_ptr = self.jit_closure_flat_data.as_ptr();
                        let flat_off = self.jit_closure_flat_data.len() as u32;
                        for &cid in &self.closures[c_idx as usize].upval_cells {
                            let v = if !self.env_cell_bridges.is_empty()
                                && let Some(rc) = self.env_cell_bridges.get(&cid)
                            {
                                *rc.borrow()
                            } else {
                                self.lexical_cells[cid as usize]
                            };
                            self.jit_closure_flat_data.push(v);
                        }
                        self.jit_closure_flat_offs.push(flat_off);
                        if self.jit_closure_flat_data.as_ptr() != old_ptr {
                            let n = self.jit_closure_descs.len();
                            for j in 0..n {
                                if let Some(&fo) = self.jit_closure_flat_offs.get(j)
                                    && fo != u32::MAX
                                {
                                    self.jit_closure_descs[j].upvals_ptr = self
                                        .jit_closure_flat_data[fo as usize..]
                                        .as_ptr()
                                        .cast::<u32>();
                                }
                            }
                            ctx.set_closure_descs(&self.jit_closure_descs);
                            let cur_c = ctx.cur_closure_idx as usize;
                            if cur_c < self.jit_closure_descs.len() {
                                ctx.cur_upvals_ptr = self.jit_closure_descs[cur_c].upvals_ptr;
                            }
                        }
                    } else {
                        self.jit_closure_flat_offs.push(u32::MAX);
                    }
                }
                Ok(Value::from_function(0, c_idx))
            }
            host_op::BOX_LOCAL => {
                let cell_id = self.lexical_cells.len();
                self.lexical_cells.push(args[0]);
                if self.in_jit_depth == 0 {
            self.sync_bridges_to_cells();
        }
        ctx.set_lexical_cells(&mut self.lexical_cells);
                Ok(Value::from_fixnum(cell_id as i64))
            }
            host_op::GET_CELL => {
                let cell_id = args[0].as_fixnum().unwrap_or(0) as usize;
                Ok(self.lexical_cells[cell_id])
            }
            host_op::SET_CELL => {
                let val = args[0];
                let cell_id = args[1].as_fixnum().unwrap_or(0) as usize;
                self.lexical_cells[cell_id] = val;
                Ok(val)
            }
            host_op::GET_UPVAL => {
                let c_idx = ctx.cur_closure_idx as usize;
                let cell_id = self.closures[c_idx].upval_cells[op_arg as usize];
                let val = if !self.env_cell_bridges.is_empty()
                    && let Some(rc) = self.env_cell_bridges.get(&cell_id)
                {
                    *rc.borrow()
                } else {
                    self.lexical_cells[cell_id as usize]
                };
                Ok(val)
            }
            host_op::SET_UPVAL => {
                let val = args[0];
                let c_idx = ctx.cur_closure_idx as usize;
                let cell_id = self.closures[c_idx].upval_cells[op_arg as usize];
                if !self.env_cell_bridges.is_empty()
                    && let Some(rc) = self.env_cell_bridges.get(&cell_id)
                {
                    *rc.borrow_mut() = val;
                } else {
                    self.lexical_cells[cell_id as usize] = val;
                }
                Ok(val)
            }
            host_op::FALLBACK_ADD_CONST_UPVAL => {
                let c_idx = ctx.cur_closure_idx as usize;
                let cell_id = self.closures[c_idx].upval_cells[op_arg as usize];
                let old_val = if !self.env_cell_bridges.is_empty()
                    && let Some(rc) = self.env_cell_bridges.get(&cell_id)
                {
                    *rc.borrow()
                } else {
                    self.lexical_cells[cell_id as usize]
                };
                let new_val = self.bc_add(old_val, args[0])?;
                if !self.env_cell_bridges.is_empty()
                    && let Some(rc) = self.env_cell_bridges.get(&cell_id)
                {
                    *rc.borrow_mut() = new_val;
                } else {
                    self.lexical_cells[cell_id as usize] = new_val;
                }
                Ok(new_val)
            }
            host_op::FALLBACK_FUSED_AREF_MUL_ADD => {
                let va = self.read_array_elem(args[1], args[2], args[2])?;
                let vb = self.read_array_elem(args[3], args[2], args[2])?;
                let prod = self.num_mul(va, vb)?;
                self.bc_add(args[0], prod)
            }
            host_op::CLEAR_MV => {
                self.multiple_values.clear();
                Ok(Value::NIL)
            }
            host_op::COLLECT_MV => {
                let primary = args[0];
                Ok(if self.multiple_values.is_empty() {
                    self.heap.list(&[primary])
                } else {
                    let mvs = std::mem::take(&mut self.multiple_values);
                    self.heap.list(&mvs)
                })
            }
            host_op::NTH_VALUE_CONST => {
                let idx = op_arg as usize;
                if self.multiple_values.is_empty() {
                    Ok(if idx == 0 { args[0] } else { Value::NIL })
                } else {
                    let mvs = std::mem::take(&mut self.multiple_values);
                    Ok(mvs.get(idx).copied().unwrap_or(Value::NIL))
                }
            }
            host_op::BIND_MV_1 => {
                let primary = args[0];
                Ok(if self.multiple_values.is_empty() {
                    primary
                } else {
                    let mvs = std::mem::take(&mut self.multiple_values);
                    mvs.first().copied().unwrap_or(Value::NIL)
                })
            }
            host_op::BIND_MV_STASH => {
                let primary = args[0];
                if self.multiple_values.is_empty() {
                    self.jit_mv_stash.clear();
                    Ok(primary)
                } else {
                    self.jit_mv_stash = std::mem::take(&mut self.multiple_values);
                    Ok(self.jit_mv_stash.first().copied().unwrap_or(Value::NIL))
                }
            }
            host_op::BIND_MV_SLOT => Ok(self
                .jit_mv_stash
                .get(op_arg as usize)
                .copied()
                .unwrap_or(Value::NIL)),
            host_op::PUSH_MV => {
                let primary = args[0];
                let mv_list = if self.multiple_values.is_empty() {
                    Value::NIL
                } else {
                    let mvs = std::mem::take(&mut self.multiple_values);
                    self.heap.list(&mvs)
                };
                self.jit_mv_pair_stash = primary;
                Ok(mv_list)
            }
            host_op::TAKE_MV_PAIR => Ok(std::mem::replace(&mut self.jit_mv_pair_stash, Value::NIL)),
            host_op::POP_MV => {
                let mv_list = args[0];
                let primary = args[1];
                if mv_list.is_nil() {
                    self.multiple_values.clear();
                } else {
                    self.multiple_values = self.heap.list_to_vec(mv_list).unwrap_or_default();
                }
                Ok(primary)
            }
            host_op::APPLY_COLLECTED_MV => {
                let raw_fn = args[0];
                let fn_val = if raw_fn.is_symbol() {
                    self.resolve_callable(raw_fn)?
                } else {
                    raw_fn
                };
                let mut all_args = Vec::new();
                for &mv_list in &args[1..] {
                    if let Ok(mut part) = self.heap.list_to_vec(mv_list) {
                        all_args.append(&mut part);
                    }
                }
                let mut env = LexicalEnv::new();
                self.apply_function(fn_val, &all_args, &mut env)
            }
            host_op::AREF => self.read_array_elem(args[0], args[1], args[1]),
            host_op::SET_CAR => {
                let Some(cid) = args[0].as_cons() else {
                    return Err(self.make_error("TYPE-ERROR", "SETF CAR expects CONS", args[0]));
                };
                let old_val = self.heap.conses.car(cid);
                self.heap.conses.set_car(cid, args[1]);
                if (self.debug_flags & crate::DEBUG_FLAG_RECORD) != 0 {
                    self.record_heap_write(format!("CONS#{}.CAR", cid.index), old_val, args[1])?;
                }
                Ok(args[1])
            }
            host_op::SET_CDR => {
                let Some(cid) = args[0].as_cons() else {
                    return Err(self.make_error("TYPE-ERROR", "SETF CDR expects CONS", args[0]));
                };
                let old_val = self.heap.conses.cdr(cid);
                self.heap.conses.set_cdr(cid, args[1]);
                if (self.debug_flags & crate::DEBUG_FLAG_RECORD) != 0 {
                    self.record_heap_write(format!("CONS#{}.CDR", cid.index), old_val, args[1])?;
                }
                Ok(args[1])
            }
            host_op::SET_ELEM => {
                self.write_elem_place(args[0], args[1], args[2], op_arg as u8, args[1])
            }
            host_op::SET_GETHASH => {
                let key = args[0];
                let ht = args[1];
                let new_val = args[2];
                let Some(ht_id) = self.heap.hash_table_id(ht) else {
                    return Err(self.make_error("TYPE-ERROR", "Expected HASH-TABLE", ht));
                };
                let rec = (self.debug_flags & crate::DEBUG_FLAG_RECORD) != 0;
                let old_val = if rec {
                    self.heap.hash_table_get(ht_id, key).unwrap_or(Value::UNBOUND)
                } else {
                    Value::UNBOUND
                };
                self.heap.hash_table_set(ht_id, key, new_val);
                if rec {
                    let target = format!("HASH[{}]", self.heap.prin1(key));
                    self.record_heap_write(target, old_val, new_val)?;
                }
                Ok(new_val)
            }
            host_op::SLOT_SET => {
                self.write_instance_slot(args[0], SymbolId(op_arg as u32), args[1], args[1])?;
                Ok(args[1])
            }
            host_op::SET_SLOT_DYN => {
                let slot_sym = SymbolId(args[1].as_symbol_raw().unwrap_or(0));
                self.write_instance_slot(args[0], slot_sym, args[2], args[1])?;
                Ok(args[2])
            }
            host_op::SET_FILL_POINTER => {
                let arr = args[0];
                let fp_val = args[1];
                let fp = fp_val.as_fixnum().filter(|&n| n >= 0).ok_or_else(|| {
                    self.make_error(
                        "TYPE-ERROR",
                        "FILL-POINTER must be a non-negative integer",
                        fp_val,
                    )
                })? as usize;
                self.heap
                    .set_vector_fill_pointer(arr, fp)
                    .map_err(|m| self.make_error("TYPE-ERROR", &m, arr))?;
                Ok(fp_val)
            }
            host_op::SET_SYMBOL_VALUE => {
                let sym_val = args[0];
                let new_val = args[1];
                let Some(sr) = sym_val.as_symbol_raw() else {
                    return Err(self.make_error("TYPE-ERROR", "Expected SYMBOL", sym_val));
                };
                self.heap.symbols.set_val(SymbolId(sr), new_val);
                Ok(new_val)
            }
            host_op::TYPEP_CONST => {
                let bc = (op_arg >> 32) as usize;
                let idx = (op_arg & 0xFFFF_FFFF) as usize;
                let ty = self.bytecode_chunks[bc].consts[idx];
                if let Some(prof) = self.host_call_profile.as_deref_mut() {
                    *prof.typep_misses.entry(ty.0).or_insert(0) += 1;
                }
                let matched = self.check_typep(args[0], ty)?;
                Ok(if matched { Value::T } else { Value::NIL })
            }
            host_op::ASSERT_FAIL => {
                let bc = (op_arg >> 32) as usize;
                let idx = (op_arg & 0xFFFF_FFFF) as usize;
                let expr = self.bytecode_chunks[bc].consts[idx];
                let retry = self.assert_signal_with_continue(expr, Err(expr))?;
                Ok(if retry { Value::T } else { Value::NIL })
            }
            host_op::SIGNAL_CONDITION => {
                let retry = self.assert_signal_with_continue(Value::NIL, Ok(args))?;
                self.clear_stale_mv();
                Ok(if retry { Value::T } else { Value::NIL })
            }
            host_op::BIND_DYNAMIC => {
                let sym = SymbolId(op_arg as u32);
                let old_val = self.heap.symbols.val(sym);
                self.jit_dyn_saves.push(rucl_jit::JitDynSave {
                    sym: sym.0,
                    pad: 0,
                    val: old_val.0,
                });
                self.heap.symbols.set_val(sym, args[0]);
                Ok(Value::NIL)
            }
            host_op::UNBIND_DYNAMIC => {
                for _ in 0..op_arg {
                    if let Some(save) = self.jit_dyn_saves.pop() {
                        self.heap.symbols.set_val(SymbolId(save.sym), Value(save.val));
                    }
                }
                Ok(Value::NIL)
            }
            host_op::RETURN_FROM_NON_LOCAL => Err(ControlSignal::ReturnFrom {
                name: SymbolId(op_arg as u32),
                value: args[0],
            }),
            host_op::RAISE_TYPE_ERROR => {
                let val = args[0];
                Err(self.make_error(
                    "TYPE-ERROR",
                    &format!("{} fell through ECASE expression", self.heap.prin1(val)),
                    val,
                ))
            }
            host_op::SET_SUBSEQ => {
                let seq = args[0];
                let start_val = args[1];
                let (end_val, new_val) = if op_arg != 0 {
                    (args[2], args[3])
                } else {
                    (Value::NIL, args[2])
                };
                let updated_opt = self.write_subseq_place(seq, start_val, end_val, new_val, seq)?;
                self.jit_mv_pair_stash = updated_opt.unwrap_or(Value::NIL);
                Ok(new_val)
            }
            host_op::FALLBACK_ADD2 => self.bc_add(args[0], args[1]),
            host_op::FALLBACK_SUB2 => self.bc_sub(args[0], args[1]),
            host_op::FALLBACK_MUL2 => self.num_mul(args[0], args[1]),
            host_op::FALLBACK_DIV2 => self.num_div(args[0], args[1]),
            host_op::FALLBACK_CMP_LE => Ok(if self.bc_cmp(args[0], args[1], CmpKind::Le)? {
                Value::T
            } else {
                Value::NIL
            }),
            host_op::FALLBACK_CMP_LT => Ok(if self.bc_cmp(args[0], args[1], CmpKind::Lt)? {
                Value::T
            } else {
                Value::NIL
            }),
            host_op::FALLBACK_CMP_GE => Ok(if self.bc_cmp(args[0], args[1], CmpKind::Ge)? {
                Value::T
            } else {
                Value::NIL
            }),
            host_op::FALLBACK_CMP_GT => Ok(if self.bc_cmp(args[0], args[1], CmpKind::Gt)? {
                Value::T
            } else {
                Value::NIL
            }),
            host_op::FALLBACK_MAX2 => Ok(if self.bc_cmp(args[0], args[1], CmpKind::Gt)? {
                args[0]
            } else {
                args[1]
            }),
            host_op::FALLBACK_MIN2 => Ok(if self.bc_cmp(args[0], args[1], CmpKind::Lt)? {
                args[0]
            } else {
                args[1]
            }),
            host_op::FALLBACK_CMP_EQ => {
                let eq = if args[0] == args[1] && args[0].as_fixnum().is_some() {
                    true
                } else {
                    self.numbers_equal_checked(args[0], args[1])?
                };
                Ok(if eq { Value::T } else { Value::NIL })
            }
            host_op::FALLBACK_EQL2 => Ok(if self.values_eql(args[0], args[1]) {
                Value::T
            } else {
                Value::NIL
            }),
            host_op::FALLBACK_ASH => {
                let (va, vb) = (args[0], args[1]);
                if let (Some(a), Some(shift)) = (va.as_fixnum(), vb.as_fixnum()) {
                    if shift <= 0 {
                        let s = (-shift) as u64;
                        let r = if s >= 64 {
                            if a < 0 { -1 } else { 0 }
                        } else {
                            a >> (s as u32)
                        };
                        return Ok(Value::from_fixnum(r));
                    } else if shift < 62 {
                        let shifted = (a as i128) << (shift as u32);
                        if (Value::MOST_NEGATIVE_FIXNUM as i128
                            ..=Value::MOST_POSITIVE_FIXNUM as i128)
                            .contains(&shifted)
                        {
                            return Ok(Value::from_fixnum(shifted as i64));
                        }
                        let res = BigInt::from_i64(a).shl_bits(shift as u32);
                        return Ok(self.heap.alloc_bigint(res));
                    }
                    let bits = u32::try_from(shift).map_err(|_| {
                        self.make_error("ARITHMETIC-ERROR", "ASH shift count too large", vb)
                    })?;
                    let res = BigInt::from_i64(a).shl_bits(bits);
                    return Ok(self.heap.alloc_bigint(res));
                }
                let n = self.heap.get_bigint(va).unwrap_or(BigInt::ZERO);
                let shift = self.heap.get_int(vb).unwrap_or(0);
                let res = if shift >= 0 {
                    let bits = u32::try_from(shift).map_err(|_| {
                        self.make_error("ARITHMETIC-ERROR", "ASH shift count too large", vb)
                    })?;
                    n.shl_bits(bits)
                } else {
                    let bits = u32::try_from(-shift).unwrap_or(u32::MAX);
                    n.shr_bits(bits)
                };
                Ok(self.heap.alloc_bigint(res))
            }
            host_op::FALLBACK_LOGAND2 => {
                let (va, vb) = (args[0], args[1]);
                if let (Some(a), Some(b)) = (va.as_fixnum(), vb.as_fixnum()) {
                    Ok(Value::from_fixnum(a & b))
                } else {
                    let a = self.heap.get_bigint(va).unwrap_or(BigInt::ZERO);
                    let b = self.heap.get_bigint(vb).unwrap_or(BigInt::ZERO);
                    Ok(self.heap.alloc_bigint(a.bitand(&b)))
                }
            }
            host_op::FALLBACK_LOGIOR2 => {
                let (va, vb) = (args[0], args[1]);
                if let (Some(a), Some(b)) = (va.as_fixnum(), vb.as_fixnum()) {
                    Ok(Value::from_fixnum(a | b))
                } else {
                    let a = self.heap.get_bigint(va).unwrap_or(BigInt::ZERO);
                    let b = self.heap.get_bigint(vb).unwrap_or(BigInt::ZERO);
                    Ok(self.heap.alloc_bigint(a.bitor(&b)))
                }
            }
            host_op::FALLBACK_LOGXOR2 => {
                let (va, vb) = (args[0], args[1]);
                if let (Some(a), Some(b)) = (va.as_fixnum(), vb.as_fixnum()) {
                    Ok(Value::from_fixnum(a ^ b))
                } else {
                    let a = self.heap.get_bigint(va).unwrap_or(BigInt::ZERO);
                    let b = self.heap.get_bigint(vb).unwrap_or(BigInt::ZERO);
                    Ok(self.heap.alloc_bigint(a.bitxor(&b)))
                }
            }
            host_op::FALLBACK_MOD2 => {
                let (_, rv) = crate::real_div_rem::<0>(self, args[0], args[1])?;
                Ok(rv)
            }
            host_op::FALLBACK_REM2 => {
                let (_, rv) = crate::real_div_rem::<1>(self, args[0], args[1])?;
                Ok(rv)
            }
            host_op::FALLBACK_TRUNCATE2 => {
                let (qv, rv) = crate::real_div_rem::<1>(self, args[0], args[1])?;
                self.multiple_values.clear();
                self.multiple_values.extend_from_slice(&[qv, rv]);
                Ok(qv)
            }
            host_op::FALLBACK_FLOOR2 => {
                let (qv, rv) = crate::real_div_rem::<0>(self, args[0], args[1])?;
                self.multiple_values.clear();
                self.multiple_values.extend_from_slice(&[qv, rv]);
                Ok(qv)
            }
            host_op::FALLBACK_ABS => self.eval_abs(args[0]),
            host_op::FALLBACK_INTEGERP => Ok(if args[0].is_fixnum()
                || self.heap.get_bigint(args[0]).is_some()
            {
                Value::T
            } else {
                Value::NIL
            }),
            host_op::FALLBACK_CHAR_CODE => {
                let c = args[0].as_char().unwrap_or('\0') as i64;
                Ok(Value::from_fixnum(c))
            }
            host_op::FALLBACK_CODE_CHAR => {
                let code = args[0].as_fixnum().unwrap_or(0) as u32;
                Ok(char::from_u32(code).map_or(Value::NIL, Value::from_char))
            }
            host_op::FALLBACK_CHAR_EQ2 => match (args[0].as_char(), args[1].as_char()) {
                (Some(ca), Some(cb)) if ca == cb => Ok(Value::T),
                (Some(_), Some(_)) => Ok(Value::NIL),
                _ => {
                    let bad = if args[0].as_char().is_none() {
                        args[0]
                    } else {
                        args[1]
                    };
                    Err(self.make_error("TYPE-ERROR", "Expected CHARACTER", bad))
                }
            },
            host_op::FALLBACK_STR_EQ2 => {
                crate::ansi_symbols::string_eq_values(self, args[0], args[1])
            }
            host_op::FALLBACK_ZEROP => {
                let is_z = if let Some(n) = args[0].as_fixnum() {
                    n == 0
                } else {
                    self.num_partial_cmp(args[0], Value::from_fixnum(0))?
                        == Some(std::cmp::Ordering::Equal)
                };
                Ok(if is_z { Value::T } else { Value::NIL })
            }
            host_op::FALLBACK_MINUSP => {
                let is_m = if let Some(n) = args[0].as_fixnum() {
                    n < 0
                } else {
                    self.num_partial_cmp(args[0], Value::from_fixnum(0))?
                        == Some(std::cmp::Ordering::Less)
                };
                Ok(if is_m { Value::T } else { Value::NIL })
            }
            host_op::FALLBACK_PLUSP => {
                let is_p = if let Some(n) = args[0].as_fixnum() {
                    n > 0
                } else {
                    self.num_partial_cmp(args[0], Value::from_fixnum(0))?
                        == Some(std::cmp::Ordering::Greater)
                };
                Ok(if is_p { Value::T } else { Value::NIL })
            }
            host_op::FALLBACK_CAR => self
                .heap
                .car(args[0])
                .map_err(|m| self.make_error("TYPE-ERROR", &m, args[0])),
            host_op::FALLBACK_CDR => self
                .heap
                .cdr(args[0])
                .map_err(|m| self.make_error("TYPE-ERROR", &m, args[0])),
            host_op::FALLBACK_CONS => Ok(self.heap.cons(args[0], args[1])),
            host_op::FALLBACK_SCHAR => {
                let str_val = args[0];
                let idx_val = args[1];
                if !self.heap.is_str(str_val) {
                    return Err(self.make_error("TYPE-ERROR", "Expected STRING", str_val));
                }
                let idx = idx_val.as_fixnum().filter(|&n| n >= 0).ok_or_else(|| {
                    self.make_error("TYPE-ERROR", "Expected non-negative index", idx_val)
                })? as usize;
                let ch = self
                    .heap
                    .get_char_at(str_val, idx)
                    .map_err(|m| self.make_error("INDEX-ERROR", &m, idx_val))?;
                Ok(Value::from_char(ch))
            }
            host_op::FALLBACK_LENGTH => self.seq_length(args[0]),
            host_op::FALLBACK_NTH => self.list_nth(args[0], args[1]),
            host_op::FALLBACK_LAST1 => Ok(self.list_last1(args[0])),
            host_op::FALLBACK_ASSOC => self.assoc_fast(args[0], args[1]),
            host_op::FALLBACK_ASSOC_CDR => {
                let entry = self.assoc_fast(args[0], args[1])?;
                Ok(if entry.is_nil() {
                    Value::NIL
                } else {
                    self.heap
                        .cdr(entry)
                        .map_err(|m| self.make_error("TYPE-ERROR", &m, entry))?
                })
            }
            host_op::FALLBACK_RASSOC_EQ_P => self.rassoc_eq_p_fast(args[0], args[1]),
            host_op::FALLBACK_CADR => {
                let d = self
                    .heap
                    .cdr(args[0])
                    .map_err(|m| self.make_error("TYPE-ERROR", &m, args[0]))?;
                self.heap
                    .car(d)
                    .map_err(|m| self.make_error("TYPE-ERROR", &m, d))
            }
            host_op::FALLBACK_CADDR => {
                let d1 = self
                    .heap
                    .cdr(args[0])
                    .map_err(|m| self.make_error("TYPE-ERROR", &m, args[0]))?;
                let d2 = self
                    .heap
                    .cdr(d1)
                    .map_err(|m| self.make_error("TYPE-ERROR", &m, d1))?;
                self.heap
                    .car(d2)
                    .map_err(|m| self.make_error("TYPE-ERROR", &m, d2))
            }
            host_op::FALLBACK_MEMBER2 => self.member2_fast(args[0], args[1]),
            host_op::FALLBACK_LOGBITP => self.logbitp_fast(args[0], args[1]),
            host_op::FALLBACK_CHAR_DOWNCASE | host_op::FALLBACK_CHAR_UPCASE => {
                let c = args[0]
                    .as_char()
                    .ok_or_else(|| self.make_error("TYPE-ERROR", "Expected CHARACTER", args[0]))?;
                let out = if op_kind == host_op::FALLBACK_CHAR_UPCASE {
                    c.to_ascii_uppercase()
                } else {
                    c.to_ascii_lowercase()
                };
                Ok(Value::from_char(out))
            }
            host_op::FALLBACK_CHAR_PRED_DIGIT
            | host_op::FALLBACK_CHAR_PRED_ALPHA
            | host_op::FALLBACK_CHAR_PRED_ALNUM => {
                let c = args[0]
                    .as_char()
                    .ok_or_else(|| self.make_error("TYPE-ERROR", "Expected CHARACTER", args[0]))?;
                Ok(match op_kind {
                    host_op::FALLBACK_CHAR_PRED_DIGIT => c
                        .to_digit(10)
                        .map_or(Value::NIL, |d| Value::from_fixnum(i64::from(d))),
                    host_op::FALLBACK_CHAR_PRED_ALPHA => {
                        if c.is_alphabetic() { Value::T } else { Value::NIL }
                    }
                    _ => {
                        if c.is_alphanumeric() { Value::T } else { Value::NIL }
                    }
                })
            }
            host_op::FALLBACK_POSITION2 => self.fast_position2(args[0], args[1]),
            host_op::FILL_POINTER => self
                .heap
                .vector_fill_pointer(args[0])
                .map(|fp| Value::from_fixnum(fp as i64))
                .ok_or_else(|| {
                    self.make_error("TYPE-ERROR", "Vector does not have a fill pointer", args[0])
                }),
            host_op::VECTOR_PUSH2 => match self.heap.vector_push(args[0], args[1], None) {
                Ok(Some(idx)) => Ok(Value::from_fixnum(idx as i64)),
                Ok(None) => Ok(Value::NIL),
                Err(m) => Err(self.make_error("TYPE-ERROR", &m, args[1])),
            },
            host_op::VECTOR_PUSH_EXTEND => {
                self.fast_vector_push_extend(args[0], args[1], args.get(2).copied())
            }
            host_op::GETHASH => {
                self.fast_gethash(args[0], args[1], args.get(2).copied().unwrap_or(Value::NIL))
            }
            host_op::VALUES => {
                self.multiple_values.clear();
                self.multiple_values.extend_from_slice(args);
                Ok(args.first().copied().unwrap_or(Value::NIL))
            }
            host_op::CONCAT_STR => {
                let val = crate::concat_str_values(self, args)?;
                self.sync_new_jit_vec(ctx, val);
                Ok(val)
            }
            host_op::SUBSEQ => {
                self.flush_jit_str_slices(ctx);
                let known_ascii = args[0].as_vector().is_some_and(|(sub, idx)| {
                    sub == 1
                        && self
                            .jit_vec_descs
                            .get(idx as usize)
                            .is_some_and(|d| (d.kind & !4) == 2)
                });
                let val = self.subseq_value_hint(
                    args[0],
                    args[1],
                    args.get(2).copied(),
                    known_ascii,
                )?;
                self.sync_new_jit_vec(ctx, val);
                if self.jit_str_slice_pool.is_empty() && self.heap.cow_slices_enabled() {
                    self.refill_jit_str_slice_pool(ctx);
                }
                Ok(val)
            }
            host_op::NREVERSE => {
                let val = self.nreverse_value(args[0])?;
                self.sync_new_jit_vec(ctx, val);
                Ok(val)
            }
            host_op::REVERSE => {
                let val = self.reverse_value(args[0])?;
                self.sync_new_jit_vec(ctx, val);
                Ok(val)
            }
            host_op::COPY_LIST => Ok(self.copy_list_value(args[0])),
            host_op::BOX_F64 => Ok(self.heap.alloc_f64(f64::from_bits(args[0].0))),
            host_op::RUCL_INSTANCE_OF_P => {
                let expected_cid = rucl_core::ClassId(op_arg as u32);
                let matched = self.instance_class_and_idx(args[0]).is_some_and(|(cid, _)| {
                    self.classes
                        .get(cid.0 as usize)
                        .is_some_and(|meta| meta.cpl.contains(&expected_cid))
                });
                Ok(if matched { Value::T } else { Value::NIL })
            }
            other => Err(self.make_error(
                "SIMPLE-ERROR",
                &format!("Unsupported JIT host operation kind {other}"),
                Value::NIL,
            )),
        }
    }

    fn flush_jit_str_slices(&mut self, ctx: &mut JitRuntimeCtx) {
        if ctx.str_slice_log_len == 0 && self.jit_str_slice_log.is_empty() {
            return;
        }
        ctx.sync_str_slice_log_to_vec(&mut self.jit_str_slice_pool, &mut self.jit_str_slice_log);
        let (items, _) = self.heap.vectors.items_and_dirty_mut();
        for entry in self.jit_str_slice_log.drain(..) {
            let parent_i = entry.parent_idx as usize;
            let slice_i = entry.slice_idx as usize;
            match items.get(parent_i) {
                Some(&rucl_core::SpecializedVector::StringSlice {
                    base_idx,
                    start: p_start,
                    ..
                }) if slice_i < items.len() => {
                    items[slice_i] = rucl_core::SpecializedVector::StringSlice {
                        base_idx,
                        start: p_start + entry.start,
                        len: entry.len,
                    };
                }
                Some(rucl_core::SpecializedVector::String(_)) if slice_i < items.len() => {
                    items[slice_i] = rucl_core::SpecializedVector::StringSlice {
                        base_idx: parent_i as u32,
                        start: entry.start,
                        len: entry.len,
                    };
                }
                _ => {}
            }
        }
        ctx.str_slice_log_len = 0;
    }

    fn refill_jit_str_slice_pool(&mut self, ctx: &mut JitRuntimeCtx) {
        const REFILL: usize = 256;
        self.jit_str_slice_pool.reserve(REFILL);
        if self.jit_str_slice_log.capacity() < REFILL {
            self.jit_str_slice_log
                .reserve(REFILL - self.jit_str_slice_log.capacity());
        }
        for _ in 0..REFILL {
            let pidx = self
                .heap
                .vectors
                .alloc(rucl_core::SpecializedVector::StringSlice {
                    base_idx: 0,
                    start: 0,
                    len: 0,
                });
            self.jit_str_slice_pool.push(pidx);
        }
        let (items, dirty) = self.heap.vectors.items_and_dirty_mut();
        sync_jit_vec_descs(
            &mut self.jit_vec_descs,
            &mut self.jit_vec_fps,
            items,
            dirty,
            &self.heap.vector_meta,
        );
        ctx.set_vec_descs(&self.jit_vec_descs);
        ctx.set_vec_fps(&self.jit_vec_fps);
        ctx.set_str_slice_pool(&mut self.jit_str_slice_pool, &mut self.jit_str_slice_log);
    }

    fn sync_new_jit_vec(&mut self, ctx: &mut JitRuntimeCtx, val: Value) {
        if let Some((sub, idx)) = val.as_vector() {
            let (items, dirty) = self.heap.vectors.items_and_dirty_mut();
            if self.jit_vec_descs.len() == idx as usize
                && self.jit_vec_fps.len() == idx as usize
                && sub == 1
                && dirty.is_empty()
                && (self.heap.vector_meta.is_empty()
                    || !self.heap.vector_meta.contains_key(&idx))
            {
                self.jit_vec_descs
                    .push(rucl_jit::JitVecDesc::from_sv_in(items, idx as usize));
                self.jit_vec_fps.push(-1);
            } else {
                sync_jit_vec_descs(
                    &mut self.jit_vec_descs,
                    &mut self.jit_vec_fps,
                    items,
                    dirty,
                    &self.heap.vector_meta,
                );
            }
            ctx.set_vec_descs(&self.jit_vec_descs);
            ctx.set_vec_fps(&self.jit_vec_fps);
        }
    }
}

impl JitHost for Vm {
    fn host_call(
        &mut self,
        ctx: &mut JitRuntimeCtx,
        op_kind: u32,
        op_arg: u64,
        args: &[Value],
    ) -> Option<Value> {
        // Ultra-fast path for common small `(make-array n)` and
        // `(make-array n :initial-element x)`: skips cons/float/ht/dyn/mv sync
        // and builtin table dispatch completely (hot in `cl-ppcre:scan`).
        if op_kind == host_op::CALL_BUILTIN
            && (op_arg as u32) == self.make_array_builtin_idx
            && let Some(n) = args.first().and_then(|v| v.as_fixnum())
            && (0..=32).contains(&n)
        {
            let fill = if args.len() == 1 {
                Some(Value::NIL)
            } else if args.len() == 3 && args[1].as_symbol_raw() == Some(self.make_array_syms[0]) {
                Some(args[2])
            } else {
                None
            };
            if let Some(fill_val) = fill {
                let val = self.heap.alloc_vector_filled(n as usize, fill_val);
                let (items, dirty) = self.heap.vectors.items_and_dirty_mut();
                if self.jit_vec_descs.len() + 1 == items.len()
                    && self.jit_vec_fps.len() == self.jit_vec_descs.len()
                    && dirty.is_empty()
                {
                    let idx = self.jit_vec_descs.len();
                    self.jit_vec_fps.push(-1);
                    self.jit_vec_descs
                        .push(rucl_jit::JitVecDesc::from_sv_in(items, idx));
                    ctx.set_vec_descs(&self.jit_vec_descs);
                    ctx.set_vec_fps(&self.jit_vec_fps);
                } else if dirty.len() == 1
                    && self.jit_vec_descs.len() == items.len()
                    && self.jit_vec_fps.len() == items.len()
                {
                    let idx = dirty.pop().unwrap() as usize;
                    if idx < items.len() {
                        self.jit_vec_fps[idx] = -1;
                        self.jit_vec_descs[idx] = rucl_jit::JitVecDesc::from_sv_in(items, idx);
                    }
                } else if self.jit_vec_descs.len() != items.len()
                    || self.jit_vec_fps.len() != items.len()
                    || !dirty.is_empty()
                {
                    sync_jit_vec_descs(
                        &mut self.jit_vec_descs,
                        &mut self.jit_vec_fps,
                        items,
                        dirty,
                        &self.heap.vector_meta,
                    );
                    ctx.set_vec_descs(&self.jit_vec_descs);
                    ctx.set_vec_fps(&self.jit_vec_fps);
                }
                // Refill exact-length bucket (0..16) with a small batch of 8 slots on miss.
                if (0..16).contains(&n) && args.len() == 3 {
                    let b = n as usize;
                    let live_len = self.jit_vec_pool_buckets[b].len as usize;
                    if live_len < self.jit_vec_pools[b].len() {
                        self.jit_vec_pools[b].truncate(live_len);
                    }
                    if self.jit_vec_pools[b].is_empty() {
                        const REFILL: usize = 64;
                        self.jit_vec_pools[b].reserve(REFILL);
                        let (_base_idx, slice_indices) =
                            self.heap.vectors.alloc_general_slab_batch(b, REFILL, Value::NIL);
                        let (items, dirty) = self.heap.vectors.items_and_dirty_mut();
                        let need_full_sync = !dirty.is_empty()
                            || self.jit_vec_descs.len() != self.jit_vec_fps.len();
                        if need_full_sync {
                            sync_jit_vec_descs(
                                &mut self.jit_vec_descs,
                                &mut self.jit_vec_fps,
                                items,
                                dirty,
                                &self.heap.vector_meta,
                            );
                        } else {
                            // Push descriptor for `_base_idx` and all newly allocated slices in order.
                            while self.jit_vec_descs.len() < items.len() {
                                let i = self.jit_vec_descs.len();
                                let desc = rucl_jit::JitVecDesc::from_sv_in(items, i);
                                self.jit_vec_fps.push(-1);
                                self.jit_vec_descs.push(desc);
                            }
                        }
                        for pidx in slice_indices {
                            let desc = self.jit_vec_descs[pidx as usize];
                            self.jit_vec_pools[b].push(rucl_jit::JitVecPoolSlot {
                                data_ptr: desc.ptr,
                                vec_idx: pidx,
                                pad: 0,
                            });
                        }
                        self.jit_vec_pool_buckets[b] = rucl_jit::JitVecPoolBucket {
                            ptr: self.jit_vec_pools[b].as_ptr(),
                            len: self.jit_vec_pools[b].len() as u32,
                            pad: 0,
                        };
                        ctx.set_vec_descs(&self.jit_vec_descs);
                        ctx.set_vec_fps(&self.jit_vec_fps);
                        ctx.set_vec_pool_buckets(&mut self.jit_vec_pool_buckets);
        ctx.set_str_slice_pool(&mut self.jit_str_slice_pool, &mut self.jit_str_slice_log);
                    }
                }
                ctx.mv_active = 0;
                return Some(val);
            }
        }
        // Zero-sync fast path for 2-arg SLOT-VALUE on bound standard instance slots.
        if op_kind == host_op::CALL_BUILTIN
            && (op_arg as u32) == self.slot_value_builtin_idx
            && args.len() == 2
            && let Some((class_id, inst_idx)) = self.instance_class_and_idx(args[0])
            && let Some(slot_raw) = args[1].as_symbol_raw()
        {
            let slot_sym = SymbolId(slot_raw);
            let meta = &self.classes[class_id.0 as usize];
            if let Some(slot_idx) = meta.slots.iter().position(|(s, _, _)| *s == slot_sym)
                && meta
                    .slot_class_owner
                    .get(slot_idx)
                    .copied()
                    .flatten()
                    .is_none()
                && let Some(val) = self
                    .heap
                    .instances
                    .get(inst_idx as usize)
                    .and_then(|slots| slots.get(slot_idx).copied())
                && val != Value::UNBOUND
            {
                ctx.mv_active = 0;
                return Some(val);
            }
        }
        // Zero-sync fast path for FIND-CLASS on existing symbol class names.
        if op_kind == host_op::CALL_BUILTIN
            && (op_arg as u32) == self.find_class_builtin_idx
            && !args.is_empty()
            && args.len() <= 3
            && let Some(s_raw) = args[0].as_symbol_raw()
        {
            if let Some(&cid) = self.class_by_name.get(&SymbolId(s_raw)) {
                ctx.mv_active = 0;
                return Some(self.classes[cid.0 as usize].class_object);
            }
            if args.get(1).is_some_and(|v| v.is_nil()) {
                ctx.mv_active = 0;
                return Some(Value::NIL);
            }
        }
        // Zero-sync fast path for MEMBER (2-arg default EQL or 4-arg :TEST EQ/EQL/CHAR=/CHAR-EQUAL).
        if op_kind == host_op::CALL_BUILTIN
            && (op_arg as u32) == self.member_builtin_idx
            && (args.len() == 2 || args.len() == 4)
            && args[1].is_list()
        {
            let mode = if args.len() == 2 {
                Some(0_u8) // EQL
            } else if let Some(kw) = args[2].as_symbol_raw()
                && self.heap.symbols.name(SymbolId(kw)).eq_ignore_ascii_case("TEST")
            {
                let t_name = if let Some(s) = args[3].as_symbol_raw() {
                    Some(self.heap.symbols.name(SymbolId(s)))
                } else if let Some((1, bi)) = args[3].as_function() {
                    self.builtins.get(bi as usize).map(|(n, _)| *n)
                } else {
                    None
                };
                t_name.and_then(|n| match n {
                    "EQ" => Some(1_u8),
                    "EQL" => Some(0_u8),
                    "CHAR=" => Some(2_u8),
                    "CHAR-EQUAL" => Some(3_u8),
                    _ => None,
                })
            } else {
                None
            };
            if let Some(m) = mode {
                let item = args[0];
                let mut cur = args[1];
                let mut matched = false;
                let mut ok_list = true;
                while let Some(cid) = cur.as_cons() {
                    let elem = self.heap.conses.car(cid);
                    let hit = match m {
                        1 => item == elem,
                        0 => self.values_eql(item, elem),
                        2 => {
                            if let (Some(a), Some(b)) = (item.as_char(), elem.as_char()) {
                                a == b
                            } else {
                                ok_list = false;
                                break;
                            }
                        }
                        _ => {
                            if let (Some(a), Some(b)) = (item.as_char(), elem.as_char()) {
                                a.eq_ignore_ascii_case(&b)
                            } else {
                                ok_list = false;
                                break;
                            }
                        }
                    };
                    if hit {
                        matched = true;
                        break;
                    }
                    cur = self.heap.conses.cdr(cid);
                }
                if ok_list && (matched || cur.is_nil()) {
                    ctx.mv_active = 0;
                    return Some(if matched { cur } else { Value::NIL });
                }
            }
        }
        // Ultra-fast path for `(parse-integer s)` and `(parse-integer s :start a :end b)`:
        // pure ASCII decimal scan, zero heap mutation, skips all container syncs.
        if op_kind == host_op::CALL_BUILTIN
            && (op_arg as u32) == self.parse_integer_builtin_idx
            && !args.is_empty()
            && (args.len() == 1 || args.len() == 5)
        {
            let range = if args.len() == 1 {
                Some((0_usize, None))
            } else if let (Some(k1), Some(s), Some(k2), Some(e)) = (
                args[1].as_symbol_raw(),
                args[2].as_fixnum(),
                args[3].as_symbol_raw(),
                args[4].as_fixnum(),
            ) && self.heap.symbols.get(SymbolId(k1)).name == "START"
                && self.heap.symbols.get(SymbolId(k2)).name == "END"
                && s >= 0
                && e >= s
            {
                Some((s as usize, Some(e as usize)))
            } else {
                None
            };
            if let Some((start, end_opt)) = range {
                let parsed = self.heap.with_str(args[0], |s| {
                    let bytes = s.as_bytes();
                    let end = end_opt.unwrap_or(bytes.len());
                    if end > bytes.len() || start >= end {
                        return None;
                    }
                    let mut i = start;
                    while i < end && matches!(bytes[i], b' ' | b'\t' | b'\n' | b'\r') {
                        i += 1;
                    }
                    let mut neg = false;
                    if i < end {
                        if bytes[i] == b'-' {
                            neg = true;
                            i += 1;
                        } else if bytes[i] == b'+' {
                            i += 1;
                        }
                    }
                    let digit_start = i;
                    let mut acc: i64 = 0;
                    while i < end {
                        let b = bytes[i];
                        if b.is_ascii_digit() {
                            acc = acc.checked_mul(10)?.checked_add(i64::from(b - b'0'))?;
                            i += 1;
                        } else {
                            break;
                        }
                    }
                    if i == digit_start {
                        return None;
                    }
                    while i < end && matches!(bytes[i], b' ' | b'\t' | b'\n' | b'\r') {
                        i += 1;
                    }
                    if i != end {
                        return None;
                    }
                    let val = if neg { acc.checked_neg()? } else { acc };
                    Some((val, i))
                });
                if let Some(Some((val, end_pos))) = parsed {
                    ctx.mv_active = 2;
                    ctx.mv_val1 = Value::from_fixnum(end_pos as i64).0;
                    return Some(Value::from_fixnum(val));
                }
            }
        }
        // Ultra-fast path for `(make-hash-table)` and `(make-hash-table :test #'eq|eql|equal|equalp)`:
        // skips cons/float/vec/dyn/mv sync, builtin dispatch, and RefreshKind::Full.
        if op_kind == host_op::CALL_BUILTIN
            && (op_arg as u32) == self.make_hash_table_builtin_idx
            && (args.is_empty() || args.len() == 2)
        {
            let test = if args.is_empty() {
                Some(rucl_core::HashTest::Eql)
            } else if let Some(kw) = args[0].as_symbol_raw()
                && self.heap.symbols.name(SymbolId(kw)).eq_ignore_ascii_case("TEST")
            {
                let t_val = args[1];
                let test_name = if let Some(s) = t_val.as_symbol_raw() {
                    Some(self.heap.symbols.name(SymbolId(s)))
                } else if let Some((1, bi)) = t_val.as_function() {
                    self.builtins.get(bi as usize).map(|(n, _)| *n)
                } else {
                    None
                };
                test_name.and_then(|name| {
                    if name.eq_ignore_ascii_case("EQ") {
                        Some(rucl_core::HashTest::Eq)
                    } else if name.eq_ignore_ascii_case("EQL") {
                        Some(rucl_core::HashTest::Eql)
                    } else if name.eq_ignore_ascii_case("EQUAL") {
                        Some(rucl_core::HashTest::Equal)
                    } else if name.eq_ignore_ascii_case("EQUALP") {
                        Some(rucl_core::HashTest::Equalp)
                    } else {
                        None
                    }
                })
            } else {
                None
            };
            if let Some(test) = test {
                if ctx.ht_dirty != 0 {
                    self.sync_ht_dirty(ctx);
                }
                let val = self.heap.alloc_hash_table_with(test, 0);
                if self.jit_ht_descs.len() != self.heap.hash_tables.len()
                    || !self.heap.hash_table_dirty.is_empty()
                {
                    rucl_jit::fill_ht_descs(
                        &mut self.jit_ht_descs,
                        &mut self.heap.hash_tables,
                        &mut self.heap.hash_table_dirty,
                    );
                }
                ctx.set_ht_descs(&mut self.jit_ht_descs);
                ctx.mv_active = 0;
                return Some(val);
            }
        }
        {
            let (nursery, _, total_alloc) = self.heap.conses.jit_buffers_mut(0);
            ctx.sync_to_vecs(nursery, total_alloc, &mut self.heap.floats);
        }
        self.sync_ht_dirty(ctx);
        if self.in_jit_depth == 0 {
            self.sync_cells_to_bridges();
        }
        ctx.sync_dyn_saves_to_vec(&mut self.jit_dyn_saves);
        self.flush_jit_str_slices(ctx);
        if ctx.mv_active == 0 {
            self.clear_stale_mv();
        } else if (2..=4).contains(&ctx.mv_active) && host_op::consumes_mv(op_kind) {
            self.multiple_values.clear();
            self.multiple_values.push(args[0]);
            self.multiple_values.push(Value(ctx.mv_val1));
            if ctx.mv_active >= 3 {
                self.multiple_values.push(Value(ctx.mv_val2));
            }
            if ctx.mv_active >= 4 {
                self.multiple_values.push(Value(ctx.mv_val3));
            }
        }
        let prof_t0 = self.host_call_profile.as_ref().map(|_| std::time::Instant::now());
        if op_kind != host_op::SUBSEQ {
            self.flush_jit_str_slices(ctx);
        }
        let res = self.jit_host_dispatch(ctx, op_kind, op_arg, args);
        if res.is_ok() {
            match host_op::refresh_kind(op_kind) {
                host_op::RefreshKind::None => {}
                host_op::RefreshKind::ConsAndFloats => {
                    let (nursery, old, _) = self.heap.conses.jit_buffers_mut(0);
                    ctx.refresh_from_vecs(nursery, old, &mut self.heap.floats, &self.jit_entries);
                }
                host_op::RefreshKind::Full => {
                    if op_kind == host_op::CALL_BUILTIN {
                        let b_idx = op_arg as u32;
                        if b_idx == self.parse_integer_builtin_idx
                            || b_idx == self.rucl_regex_match_p_builtin_idx
                            || b_idx == self.find_class_builtin_idx
                            || (b_idx == self.member_builtin_idx && args.len() == 2)
                        {
                            // Never allocates/mutates heap containers.
                        } else if b_idx == self.flatten_builtin_idx
                            || b_idx == self.maphash_collect_keys_idx
                            || b_idx == self.maphash_collect_vals_idx
                        {
                            let (nursery, old, _) = self.heap.conses.jit_buffers_mut(0);
                            ctx.refresh_from_vecs(
                                nursery,
                                old,
                                &mut self.heap.floats,
                                &self.jit_entries,
                            );
                        } else if b_idx == self.alist_hash_table_builtin_idx {
                            if self.jit_ht_descs.len() != self.heap.hash_tables.len()
                                || !self.heap.hash_table_dirty.is_empty()
                            {
                                rucl_jit::fill_ht_descs(
                                    &mut self.jit_ht_descs,
                                    &mut self.heap.hash_tables,
                                    &mut self.heap.hash_table_dirty,
                                );
                            }
                            ctx.set_ht_descs(&mut self.jit_ht_descs);
                        } else if b_idx == self.rucl_regex_scan_builtin_idx {
                            let (items, dirty) = self.heap.vectors.items_and_dirty_mut();
                            if self.jit_vec_descs.len() != items.len()
                                || self.jit_vec_fps.len() != items.len()
                                || !dirty.is_empty()
                            {
                                sync_jit_vec_descs(
                                    &mut self.jit_vec_descs,
                                    &mut self.jit_vec_fps,
                                    items,
                                    dirty,
                                    &self.heap.vector_meta,
                                );
                            }
                            ctx.set_vec_descs(&self.jit_vec_descs);
                            ctx.set_vec_fps(&self.jit_vec_fps);
                        } else if b_idx == self.split_sequence_builtin_idx && args.len() == 2 {
                            let (nursery, old, _) = self.heap.conses.jit_buffers_mut(0);
                            ctx.refresh_from_vecs(
                                nursery,
                                old,
                                &mut self.heap.floats,
                                &self.jit_entries,
                            );
                            let (items, dirty) = self.heap.vectors.items_and_dirty_mut();
                            if self.jit_vec_descs.len() != items.len()
                                || self.jit_vec_fps.len() != items.len()
                                || !dirty.is_empty()
                            {
                                sync_jit_vec_descs(
                                    &mut self.jit_vec_descs,
                                    &mut self.jit_vec_fps,
                                    items,
                                    dirty,
                                    &self.heap.vector_meta,
                                );
                            }
                            ctx.set_vec_descs(&self.jit_vec_descs);
                            ctx.set_vec_fps(&self.jit_vec_fps);
                        } else if b_idx == self.make_array_builtin_idx {
                            let (items, dirty) = self.heap.vectors.items_and_dirty_mut();
                            if self.jit_vec_descs.len() != items.len()
                                || self.jit_vec_fps.len() != items.len()
                                || !dirty.is_empty()
                            {
                                sync_jit_vec_descs(
                                    &mut self.jit_vec_descs,
                                    &mut self.jit_vec_fps,
                                    items,
                                    dirty,
                                    &self.heap.vector_meta,
                                );
                            }
                            ctx.set_vec_descs(&self.jit_vec_descs);
                            ctx.set_vec_fps(&self.jit_vec_fps);
                        } else {
                            self.refresh_jit_ctx(ctx, 0);
                        }
                    } else if op_kind == host_op::CALL_INDIRECT
                        && args.first().and_then(|v| v.as_function())
                            == Some((1, self.equalp_builtin_idx))
                    {
                        // EQUALP is a pure predicate; it never allocates/mutates heap containers.
                    } else {
                        self.refresh_jit_ctx(ctx, 0);
                    }
                }
            }
        }
        if let (Some(t0), Some(prof)) = (prof_t0, self.host_call_profile.as_deref_mut()) {
            prof.record_host_op(op_kind, t0.elapsed().as_nanos() as u64);
        }
        match res {
            Ok(val) => {
                if host_op::may_produce_mv(op_kind) {
                    let mv_len = self.multiple_values.len();
                    if (2..=4).contains(&mv_len) {
                        ctx.mv_val1 = self.multiple_values[1].0;
                        if mv_len >= 3 {
                            ctx.mv_val2 = self.multiple_values[2].0;
                        }
                        if mv_len >= 4 {
                            ctx.mv_val3 = self.multiple_values[3].0;
                        }
                        ctx.mv_active = mv_len as u32;
                    } else {
                        ctx.mv_active = u32::from(mv_len != 0);
                    }
                } else if !host_op::preserves_mv(op_kind) {
                    self.clear_stale_mv();
                    ctx.mv_active = 0;
                }
                Some(val)
            }
            Err(sig) => {
                self.jit_last_signal = Some(sig);
                None
            }
        }
    }
}

impl Vm {
    #[inline]
    fn refresh_jit_ctx(&mut self, ctx: &mut JitRuntimeCtx, min_spare: usize) {
        {
            let (nursery, old, _) = self.heap.conses.jit_buffers_mut(min_spare);
            ctx.refresh_from_vecs(nursery, old, &mut self.heap.floats, &self.jit_entries);
        }
        ctx.native_closures_ptr = self.jit_native_closures.as_ptr();
        ctx.native_closures_len = self.jit_native_closures.len() as u32;
        let (items, dirty) = self.heap.vectors.items_and_dirty_mut();
        if self.jit_vec_descs.len() != items.len()
            || self.jit_vec_fps.len() != items.len()
            || !dirty.is_empty()
        {
            sync_jit_vec_descs(
                &mut self.jit_vec_descs,
                &mut self.jit_vec_fps,
                items,
                dirty,
                &self.heap.vector_meta,
            );
        }
        ctx.set_vec_descs(&self.jit_vec_descs);
        ctx.set_vec_fps(&self.jit_vec_fps);
        ctx.set_vec_pool_buckets(&mut self.jit_vec_pool_buckets);
        ctx.set_str_slice_pool(&mut self.jit_str_slice_pool, &mut self.jit_str_slice_log);
        if self.heap.instances.all_dirty
            || self.jit_inst_descs.len() != self.heap.instances.len()
            || !self.heap.instance_dirty.is_empty()
        {
            sync_jit_inst_descs(
                &mut self.jit_inst_descs,
                &mut self.heap.instances,
                &mut self.heap.instance_dirty,
            );
        }
        ctx.set_inst_descs(&self.jit_inst_descs);
        if !self.heap.hash_tables.is_empty() {
            if self.jit_ht_descs.len() != self.heap.hash_tables.len()
                || !self.heap.hash_table_dirty.is_empty()
            {
                rucl_jit::fill_ht_descs(
                    &mut self.jit_ht_descs,
                    &mut self.heap.hash_tables,
                    &mut self.heap.hash_table_dirty,
                );
            }
            ctx.set_ht_descs(&mut self.jit_ht_descs);
        } else {
            self.jit_ht_descs.clear();
            self.heap.hash_table_dirty.clear();
            ctx.set_ht_descs(&mut []);
        }
        ctx.set_jit_arities(&self.jit_arities);
        if self.jit_closure_bcs.len() < self.closures.len() {
            let start = self.jit_closure_bcs.len();
            self.jit_closure_bcs.extend(
                self.closures[start..]
                    .iter()
                    .map(|c| c.compiled_bc.unwrap_or(u32::MAX)),
            );
        }
        ctx.set_closure_bcs(&self.jit_closure_bcs);
        if self.jit_closure_upval_meta.len() < self.closures.len() {
            let start = self.jit_closure_upval_meta.len();
            for c in &self.closures[start..] {
                let off = self.jit_closure_upval_data.len() as u64;
                let len = c.upval_cells.len() as u64;
                self.jit_closure_upval_data
                    .extend_from_slice(&c.upval_cells);
                self.jit_closure_upval_meta.push((off << 32) | len);
            }
        }
        if self.jit_closure_flat_offs.len() < self.closures.len() {
            let old_ptr = self.jit_closure_flat_data.as_ptr();
            let start = self.jit_closure_flat_offs.len();
            for c in &self.closures[start..] {
                let is_flat = c
                    .compiled_bc
                    .and_then(|bc| self.bytecode_chunks.get(bc as usize))
                    .is_some_and(|ch| ch.flat_upvals);
                if is_flat && !c.upval_cells.is_empty() {
                    let flat_off = self.jit_closure_flat_data.len() as u32;
                    for &cid in &c.upval_cells {
                        let v = if !self.env_cell_bridges.is_empty()
                            && let Some(rc) = self.env_cell_bridges.get(&cid)
                        {
                            *rc.borrow()
                        } else {
                            self.lexical_cells[cid as usize]
                        };
                        self.jit_closure_flat_data.push(v);
                    }
                    self.jit_closure_flat_offs.push(flat_off);
                } else {
                    self.jit_closure_flat_offs.push(u32::MAX);
                }
            }
            if self.jit_closure_flat_data.as_ptr() != old_ptr {
                self.jit_closure_descs_dirty = true;
            }
        }
        ctx.set_closure_upvals(&self.jit_closure_upval_meta, &self.jit_closure_upval_data);
        if self.jit_closure_descs_dirty || self.jit_closure_descs.len() > self.jit_closure_bcs.len()
        {
            self.jit_closure_descs.clear();
        }
        if self.jit_closure_descs.len() < self.jit_closure_bcs.len()
            || self.jit_closure_descs_dirty
        {
            let start = self.jit_closure_descs.len();
            let n = self.jit_closure_bcs.len();
            self.jit_closure_descs.reserve(n.saturating_sub(start));
            for i in start..n {
                let bc = self.jit_closure_bcs[i];
                let (entry_addr, arity_packed) = if bc != u32::MAX {
                    (
                        self.jit_entries.get(bc as usize).copied().unwrap_or(0),
                        self.jit_arities.get(bc as usize).copied().unwrap_or(0),
                    )
                } else {
                    (0, 0)
                };
                let (upvals_ptr, upvals_len) =
                    if let Some(&flat_off) = self.jit_closure_flat_offs.get(i)
                        && flat_off != u32::MAX
                        && let Some(&meta) = self.jit_closure_upval_meta.get(i)
                    {
                        let len = (meta & 0xFFFF_FFFF) as u32;
                        let off = flat_off as usize;
                        if len > 0 && off + (len as usize) <= self.jit_closure_flat_data.len() {
                            (
                                self.jit_closure_flat_data[off..].as_ptr().cast::<u32>(),
                                len,
                            )
                        } else {
                            (std::ptr::null(), 0)
                        }
                    } else if let Some(&meta) = self.jit_closure_upval_meta.get(i) {
                        let len = (meta & 0xFFFF_FFFF) as u32;
                        let off = (meta >> 32) as usize;
                        if len > 0 && off + (len as usize) <= self.jit_closure_upval_data.len() {
                            (self.jit_closure_upval_data[off..].as_ptr(), len)
                        } else {
                            (std::ptr::null(), 0)
                        }
                    } else {
                        (std::ptr::null(), 0)
                    };
                self.jit_closure_descs.push(rucl_jit::JitClosureDesc {
                    entry_addr,
                    upvals_ptr,
                    arity_packed,
                    upvals_len,
                    pad: 0,
                });
            }
            self.jit_closure_descs_dirty = false;
        }
        ctx.set_closure_descs(&self.jit_closure_descs);
        let cur_c = ctx.cur_closure_idx as usize;
        if cur_c < self.jit_closure_descs.len() {
            ctx.cur_upvals_ptr = self.jit_closure_descs[cur_c].upvals_ptr;
        }
        if self.in_jit_depth == 0 {
            self.sync_bridges_to_cells();
        }
        ctx.set_lexical_cells(&mut self.lexical_cells);
        ctx.set_symbols(self.heap.symbols.entries_slice_mut());
        ctx.sym_values_ptr = self.heap.symbols.values_slice_mut().as_mut_ptr();
        if self.jit_dyn_saves.capacity() - self.jit_dyn_saves.len() < 16 {
            self.jit_dyn_saves.reserve(64);
        }
        ctx.set_dyn_saves(&mut self.jit_dyn_saves);
    }

    pub(crate) fn rassoc_eq_p_fast(&self, key: Value, alist: Value) -> Result<Value, ControlSignal> {
        let mut curr = alist;
        loop {
            if curr == Value::NIL {
                return Ok(Value::NIL);
            }
            if !curr.is_cons() {
                return Err(self.make_error("TYPE-ERROR", "Expected proper list in DOLIST", curr));
            }
            let pair = self.heap.car(curr).unwrap_or(Value::NIL);
            let cdr_val = self
                .heap
                .cdr(pair)
                .map_err(|m| self.make_error("TYPE-ERROR", &m, pair))?;
            if cdr_val == key {
                return Ok(Value::T);
            }
            curr = self.heap.cdr(curr).unwrap_or(Value::NIL);
        }
    }

    pub(crate) fn member2_fast(&self, item: Value, list: Value) -> Result<Value, ControlSignal> {
        let mut curr = list;
        loop {
            if curr == Value::NIL {
                return Ok(Value::NIL);
            }
            if !curr.is_cons() {
                return Err(self.make_error("TYPE-ERROR", "Expected proper list in MEMBER", curr));
            }
            let elem = self.heap.car(curr).unwrap_or(Value::NIL);
            if self.values_eql(item, elem) {
                return Ok(curr);
            }
            curr = self.heap.cdr(curr).unwrap_or(Value::NIL);
        }
    }

    fn call_closure_fast(&mut self, c_idx: u32, args: &[Value]) -> Result<Value, ControlSignal> {
        let ci = c_idx as usize;
        let bc_opt = if let Some(bc) = self.closures[ci].compiled_bc {
            Some(bc)
        } else if self.evaluator_mode() != crate::EvaluatorMode::Interpret {
            self.closures[ci].call_count += 1;
            self.compile_closure_idx(ci).ok().flatten()
        } else {
            None
        };
        if let Some(bc_idx) = bc_opt {
            return self.exec_bytecode_closure_idx(c_idx, bc_idx, args);
        }
        let mut env = LexicalEnv::new();
        self.apply_function(Value::from_function(0, c_idx), args, &mut env)
    }

    pub(crate) fn call_function_fast(
        &mut self,
        fn_val: Value,
        args: &[Value],
    ) -> Result<Value, ControlSignal> {
        match fn_val.as_function() {
            Some((1, idx)) => {
                self.clear_stale_mv();
                self.invoke_builtin(idx, args)
            }
            Some((2, idx)) => self.exec_bytecode_idx(idx, args),
            Some((0, idx)) => self.call_closure_fast(idx, args),
            Some((3, gf_idx)) => match self.resolve_gf_dispatch(gf_idx, args, fn_val)? {
                crate::CachedDispatch::SinglePrimary(m_fn) => match m_fn.as_function() {
                    Some((1, idx)) => {
                        self.clear_stale_mv();
                        self.invoke_builtin(idx, args)
                    }
                    Some((2, idx)) => self.exec_bytecode_idx(idx, args),
                    Some((0, idx)) => self.call_closure_fast(idx, args),
                    _ => {
                        let mut env = LexicalEnv::new();
                        self.apply_function(m_fn, args, &mut env)
                    }
                },
                crate::CachedDispatch::Steps(steps) => {
                    let mut env = LexicalEnv::new();
                    self.exec_next_method_chain(args, &steps, &mut env, fn_val)
                }
            },
            Some((4, idx)) => self.apply_native_closure_fast(idx, args),
            _ => {
                let mut env = LexicalEnv::new();
                self.apply_function(fn_val, args, &mut env)
            }
        }
    }

    #[inline(always)]
    pub(crate) fn clear_stale_mv(&mut self) {
        if !self.multiple_values.is_empty() {
            self.multiple_values.clear();
        }
        self.multiple_values_zero = false;
    }

    /// Fill `out` (`len == eff_arity`) from raw call `args` according to `bytecode_chunks[bc_idx]`'s lambda list.
    fn prepare_chunk_slots(
        &mut self,
        args: &[Value],
        out: &mut [Value],
        bc_idx: u32,
        callee_sym_val: Value,
    ) -> Result<(), ControlSignal> {
        let argc = args.len();
        let Some(ref spec) = self.bytecode_chunks[bc_idx as usize].param_spec else {
            let expected = self.bytecode_chunks[bc_idx as usize].arity;
            if argc != expected as usize {
                return Err(self.make_error(
                    "PROGRAM-ERROR",
                    &format!("Expected {expected} arguments, got {argc}"),
                    callee_sym_val,
                ));
            }
            out[..argc].copy_from_slice(args);
            return Ok(());
        };
        let min_a = spec.min_arity as usize;
        if argc < min_a {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                &format!("Expected at least {min_a} arguments, got {argc}"),
                callee_sym_val,
            ));
        }
        let has_rest = spec.has_rest;
        let has_keys = spec.has_keys;
        let allow_other_keys = spec.allow_other_keys;
        let opt_len = spec.opt_supplied_p.len();
        let key_len = spec.keys.len();
        if !has_rest
            && !has_keys
            && let Some(max_a) = spec.max_arity
            && argc > max_a as usize
        {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                &format!("Expected at most {max_a} arguments, got {argc}"),
                callee_sym_val,
            ));
        }
        if !has_rest && !has_keys {
            out[..argc].copy_from_slice(args);
            out[argc..].fill(Value::UNBOUND);
            return Ok(());
        }
        let mut arg_idx = min_a;
        out[..min_a].copy_from_slice(&args[..min_a]);
        let mut out_idx = min_a;
        let opt_sp_count: usize = self.bytecode_chunks[bc_idx as usize]
            .param_spec
            .as_ref()
            .unwrap()
            .opt_supplied_p
            .iter()
            .filter(|&&b| b)
            .count();
        for _ in 0..opt_len {
            if arg_idx < args.len() {
                out[out_idx] = args[arg_idx];
                arg_idx += 1;
            } else {
                out[out_idx] = Value::UNBOUND;
            }
            out_idx += 1;
        }
        out[out_idx..out_idx + opt_sp_count].fill(Value::UNBOUND);
        out_idx += opt_sp_count;
        if has_rest {
            out[out_idx] = if arg_idx < args.len() {
                self.heap.list(&args[arg_idx..])
            } else {
                Value::NIL
            };
            out_idx += 1;
        }
        if has_keys {
            let key_slice = &args[arg_idx..];
            let spec_keys = &self.bytecode_chunks[bc_idx as usize]
                .param_spec
                .as_ref()
                .unwrap()
                .keys;
            Self::check_keyword_pairs(
                &self.heap,
                self.kw_allow_other_keys,
                key_slice,
                spec_keys,
                allow_other_keys || self.in_gf_key_dispatch,
                callee_sym_val,
            )?;
            for i in 0..key_len {
                let spec_ref = self.bytecode_chunks[bc_idx as usize]
                    .param_spec
                    .as_ref()
                    .unwrap();
                let kw_sym = spec_ref.keys[i];
                let has_sp = spec_ref.key_supplied_p[i];
                let kw_val = Value::from_symbol_raw(kw_sym.0);
                if let Some(v) = Self::lookup_keyword_pair(key_slice, kw_val) {
                    out[out_idx] = v;
                    out_idx += 1;
                    if has_sp {
                        out[out_idx] = Value::T;
                        out_idx += 1;
                    }
                } else {
                    out[out_idx] = Value::UNBOUND;
                    out_idx += 1;
                    if has_sp {
                        out[out_idx] = Value::NIL;
                        out_idx += 1;
                    }
                }
            }
        }
        Ok(())
    }

    /// Prepare frame slots at `stack[frame_base..]` for `bytecode_chunks[bc_idx]`
    /// given `argc` pushed arguments. Fast no-op when fixed arity matches.
    fn enter_chunk_frame(
        &mut self,
        stack: &mut Vec<Value>,
        frame_base: usize,
        argc: usize,
        bc_idx: u32,
        callee_sym_val: Value,
    ) -> Result<(), ControlSignal> {
        let Some(ref spec) = self.bytecode_chunks[bc_idx as usize].param_spec else {
            let expected = self.bytecode_chunks[bc_idx as usize].arity;
            if argc != expected as usize {
                return Err(self.make_error(
                    "PROGRAM-ERROR",
                    &format!("Expected {expected} arguments, got {argc}"),
                    callee_sym_val,
                ));
            }
            return Ok(());
        };
        let min_a = spec.min_arity as usize;
        if argc < min_a {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                &format!("Expected at least {min_a} arguments, got {argc}"),
                callee_sym_val,
            ));
        }
        let total_slots = spec.total_param_slots as usize;
        if !spec.has_rest && !spec.has_keys {
            if let Some(max_a) = spec.max_arity
                && argc > max_a as usize
            {
                return Err(self.make_error(
                    "PROGRAM-ERROR",
                    &format!("Expected at most {max_a} arguments, got {argc}"),
                    callee_sym_val,
                ));
            }
            stack.resize(frame_base + total_slots, Value::UNBOUND);
            return Ok(());
        }
        let mut buf = [Value::NIL; 16];
        let mut heap_buf = Vec::new();
        let args: &[Value] = if argc <= 16 {
            buf[..argc].copy_from_slice(&stack[frame_base..frame_base + argc]);
            &buf[..argc]
        } else {
            heap_buf.extend_from_slice(&stack[frame_base..frame_base + argc]);
            &heap_buf
        };
        stack.resize(frame_base + total_slots, Value::UNBOUND);
        self.prepare_chunk_slots(
            args,
            &mut stack[frame_base..frame_base + total_slots],
            bc_idx,
            callee_sym_val,
        )
    }

    fn exec_bytecode_inner(
        &mut self,
        root_chunk: Option<&BytecodeChunk>,
        init_slot: Option<u32>,
        init_closure: Option<u32>,
        initial_args: &[Value],
    ) -> Result<Value, ControlSignal> {
        if let (Some(bc_idx), Some(prof)) = (init_slot, self.host_call_profile.as_deref_mut()) {
            prof.record_vm_bc(bc_idx);
        }
        let (mut stack, mut frames) = self
            .bc_stack_pool
            .pop()
            .unwrap_or_else(|| (Vec::with_capacity(128), Vec::with_capacity(32)));
        stack.clear();
        frames.clear();
        stack.extend_from_slice(initial_args);
        let mut dyn_saves: Vec<(SymbolId, Value, usize)> = Vec::new();
        let res = self.exec_bytecode_loop(
            root_chunk,
            init_slot,
            init_closure,
            initial_args.len(),
            &mut stack,
            &mut frames,
            &mut dyn_saves,
        );
        while let Some((sym, old_val, _)) = dyn_saves.pop() {
            self.heap.symbols.set_val(sym, old_val);
        }
        stack.clear();
        frames.clear();
        if self.bc_stack_pool.len() < 16 {
            self.bc_stack_pool.push((stack, frames));
        }
        res
    }

    fn find_block_exit(
        chunks: &[BytecodeChunk],
        root_chunk: Option<&BytecodeChunk>,
        cur_slot: Option<u32>,
        pc: usize,
        name: SymbolId,
    ) -> Option<BlockExit> {
        let exits = match cur_slot {
            None => &root_chunk?.block_exits,
            Some(idx) => &chunks[idx as usize].block_exits,
        };
        let pc_u32 = pc.saturating_sub(1) as u32;
        exits
            .iter()
            .copied()
            .filter(|e| e.sym == name && e.start_pc <= pc_u32 && pc_u32 < e.end_pc)
            .min_by_key(|e| e.end_pc - e.start_pc)
    }

    #[allow(clippy::too_many_arguments)]
    fn unwind_block_exit(
        &mut self,
        name: SymbolId,
        value: Value,
        root_chunk: Option<&BytecodeChunk>,
        cur_slot: &mut Option<u32>,
        cur_closure: &mut Option<u32>,
        frame_base: &mut usize,
        pc: &mut usize,
        stack: &mut Vec<Value>,
        frames: &mut Vec<crate::BcFrame>,
        dyn_saves: &mut Vec<(SymbolId, Value, usize)>,
    ) -> bool {
        let mut try_depth = Some(frames.len());
        while let Some(d) = try_depth {
            if let Some(exit_hit) =
                Self::find_block_exit(&self.bytecode_chunks, root_chunk, *cur_slot, *pc, name)
            {
                while dyn_saves.last().is_some_and(|e| e.2 > d) {
                    let (sym, old_val, _) = dyn_saves.pop().unwrap();
                    self.heap.symbols.set_val(sym, old_val);
                }
                let at_d = dyn_saves.iter().rev().take_while(|e| e.2 == d).count();
                for _ in 0..at_d.saturating_sub(exit_hit.dyn_depth as usize) {
                    if let Some((sym, old_val, _)) = dyn_saves.pop() {
                        self.heap.symbols.set_val(sym, old_val);
                    }
                }
                stack.truncate(*frame_base + exit_hit.stack_depth as usize);
                stack.push(value);
                *pc = exit_hit.exit_pc as usize;
                return true;
            }
            if let Some((ret_slot, ret_pc, caller_base, caller_closure)) = frames.pop() {
                *cur_slot = ret_slot;
                *cur_closure = caller_closure;
                *frame_base = caller_base;
                *pc = ret_pc;
                try_depth = Some(frames.len());
            } else {
                try_depth = None;
            }
        }
        false
    }

    #[allow(clippy::too_many_arguments)]
    fn exec_bytecode_loop(
        &mut self,
        root_chunk: Option<&BytecodeChunk>,
        init_slot: Option<u32>,
        init_closure: Option<u32>,
        init_argc: usize,
        stack: &mut Vec<Value>,
        frames: &mut Vec<crate::BcFrame>,
        dyn_saves: &mut Vec<(SymbolId, Value, usize)>,
    ) -> Result<Value, ControlSignal> {
        if self.fuel_remaining.is_some() {
            self.tick_fuel(Value::NIL)?;
        }
        let mut cur_slot: Option<u32> = init_slot;
        let mut cur_closure: Option<u32> = init_closure;
        let mut frame_base: usize = 0;
        let mut pc: usize = 0;
        let mut dbg_frames: Vec<(u64, Vec<Value>)> = Vec::new();
        let mut cur_frame_id: u64 = if self.debug_flags != 0 {
            self.next_frame_id()
        } else {
            0
        };
        let mut cur_args: Vec<Value> = if self.debug_flags != 0 {
            stack[..init_argc.min(stack.len())].to_vec()
        } else {
            Vec::new()
        };
        if let Some(bi) = cur_slot {
            if self.debug_flags != 0 {
                let stashed = crate::DebugBcStack {
                    stack: std::mem::take(stack),
                    frames: std::mem::take(frames),
                    dbg_frames: std::mem::take(&mut dbg_frames),
                    cur_slot,
                    cur_closure,
                    frame_base,
                    pc,
                    cur_frame_id,
                    cur_args: std::mem::take(&mut cur_args),
                };
                self.push_live_bc_stack(stashed);
                let mut tmp_stack = self.debug_bc_stacks.last_mut().unwrap().stack.clone();
                let prep_res = self.enter_chunk_frame(&mut tmp_stack, 0, init_argc, bi, Value::NIL);
                let restored = self.pop_live_bc_stack();
                *stack = restored.stack;
                *frames = restored.frames;
                dbg_frames = restored.dbg_frames;
                cur_args = restored.cur_args;
                match prep_res {
                    Ok(()) => *stack = tmp_stack,
                    Err(ControlSignal::Condition(rep)) if !self.debug_unwinding => {
                        let stashed2 = crate::DebugBcStack {
                            stack: std::mem::take(stack),
                            frames: std::mem::take(frames),
                            dbg_frames: std::mem::take(&mut dbg_frames),
                            cur_slot,
                            cur_closure,
                            frame_base,
                            pc,
                            cur_frame_id,
                            cur_args: std::mem::take(&mut cur_args),
                        };
                        self.push_live_bc_stack(stashed2);
                        let d_res = self.maybe_debug_condition(rep);
                        let restored2 = self.pop_live_bc_stack();
                        *stack = restored2.stack;
                        *frames = restored2.frames;
                        dbg_frames = restored2.dbg_frames;
                        cur_args = restored2.cur_args;
                        d_res?;
                    }
                    Err(e) => return Err(e),
                }
            } else {
                self.enter_chunk_frame(stack, 0, init_argc, bi, Value::NIL)?;
            }
        }

        loop {
            let mut sig = match self.exec_bytecode_fast_loop(
                root_chunk,
                &mut cur_slot,
                &mut cur_closure,
                &mut frame_base,
                &mut pc,
                &mut cur_frame_id,
                &mut cur_args,
                stack,
                frames,
                &mut dbg_frames,
                dyn_saves,
            ) {
                Ok(v) => return Ok(v),
                Err(s) => s,
            };

            if self.debug_flags == 0 {
                return Err(sig);
            }

            if let ControlSignal::Condition(rep) = sig {
                if self.debug_unwinding {
                    return Err(ControlSignal::Condition(rep));
                }
                let stashed = crate::DebugBcStack {
                    stack: std::mem::take(stack),
                    frames: std::mem::take(frames),
                    dbg_frames: std::mem::take(&mut dbg_frames),
                    cur_slot,
                    cur_closure,
                    frame_base,
                    pc,
                    cur_frame_id,
                    cur_args: std::mem::take(&mut cur_args),
                };
                self.push_live_bc_stack(stashed);
                let dbg_res = self.maybe_debug_condition(rep);
                let restored = self.pop_live_bc_stack();
                *stack = restored.stack;
                *frames = restored.frames;
                dbg_frames = restored.dbg_frames;
                cur_slot = restored.cur_slot;
                cur_closure = restored.cur_closure;
                frame_base = restored.frame_base;
                pc = restored.pc;
                cur_frame_id = restored.cur_frame_id;
                cur_args = restored.cur_args;
                match dbg_res {
                    Ok(v) => {
                        stack.push(v);
                        continue;
                    }
                    Err(new_sig) => sig = new_sig,
                }
            }

            match sig {
                ControlSignal::DebugReturn {
                    frame_id: target_fid,
                    value,
                    multiple_values,
                } => {
                    let match_pos = if cur_frame_id == target_fid {
                        Some(frames.len())
                    } else {
                        dbg_frames.iter().rposition(|&(fid, _)| fid == target_fid)
                    };
                    let Some(target_depth) = match_pos else {
                        return Err(ControlSignal::DebugReturn {
                            frame_id: target_fid,
                            value,
                            multiple_values,
                        });
                    };
                    while frames.len() > target_depth {
                        let d = frames.len();
                        while dyn_saves.last().is_some_and(|e| e.2 >= d) {
                            let (sym, old_val, _) = dyn_saves.pop().unwrap();
                            self.heap.symbols.set_val(sym, old_val);
                        }
                        if let Some((_ret_slot, _ret_pc, caller_base, _caller_closure)) = frames.pop()
                        {
                            frame_base = caller_base;
                            let _ = dbg_frames.pop();
                        }
                    }
                    let d = frames.len();
                    while dyn_saves.last().is_some_and(|e| e.2 >= d) {
                        let (sym, old_val, _) = dyn_saves.pop().unwrap();
                        self.heap.symbols.set_val(sym, old_val);
                    }
                    self.multiple_values = multiple_values;
                    stack.truncate(frame_base);
                    if let Some((ret_slot, ret_pc, caller_base, caller_closure)) = frames.pop() {
                        stack.push(value);
                        cur_slot = ret_slot;
                        cur_closure = caller_closure;
                        pc = ret_pc;
                        frame_base = caller_base;
                        if let Some((fid, fargs)) = dbg_frames.pop() {
                            cur_frame_id = fid;
                            cur_args = fargs;
                        }
                        continue;
                    }
                    return Ok(value);
                }
                ControlSignal::DebugRestart {
                    frame_id: target_fid,
                    new_args,
                } => {
                    let match_pos = if cur_frame_id == target_fid {
                        Some(frames.len())
                    } else {
                        dbg_frames.iter().rposition(|&(fid, _)| fid == target_fid)
                    };
                    let Some(target_depth) = match_pos else {
                        return Err(ControlSignal::DebugRestart {
                            frame_id: target_fid,
                            new_args,
                        });
                    };
                    while frames.len() > target_depth {
                        let d = frames.len();
                        while dyn_saves.last().is_some_and(|e| e.2 >= d) {
                            let (sym, old_val, _) = dyn_saves.pop().unwrap();
                            self.heap.symbols.set_val(sym, old_val);
                        }
                        if let Some((_ret_slot, _ret_pc, caller_base, _caller_closure)) = frames.pop()
                        {
                            frame_base = caller_base;
                            let _ = dbg_frames.pop();
                        }
                    }
                    let d = frames.len();
                    while dyn_saves.last().is_some_and(|e| e.2 >= d) {
                        let (sym, old_val, _) = dyn_saves.pop().unwrap();
                        self.heap.symbols.set_val(sym, old_val);
                    }
                    let restart_args = new_args.unwrap_or_else(|| cur_args.clone());
                    let sym_opt = cur_slot
                        .and_then(|bi| self.bytecode_chunks.get(bi as usize).and_then(|c| c.name));
                    let new_global_fn = sym_opt.and_then(|sym| {
                        let gf = self.heap.symbols.get(sym).function;
                        if gf == Value::UNBOUND {
                            return None;
                        }
                        let cur_fn = cur_closure
                            .map(|ci| Value::from_function(0, ci))
                            .or_else(|| cur_slot.map(|bi| Value::from_function(2, bi)));
                        if Some(gf) != cur_fn {
                            Some(gf)
                        } else {
                            None
                        }
                    });
                    if let Some(new_fn) = new_global_fn {
                        stack.truncate(frame_base);
                        let stashed = crate::DebugBcStack {
                            stack: std::mem::take(stack),
                            frames: std::mem::take(frames),
                            dbg_frames: std::mem::take(&mut dbg_frames),
                            cur_slot,
                            cur_closure,
                            frame_base,
                            pc,
                            cur_frame_id,
                            cur_args: std::mem::take(&mut cur_args),
                        };
                        self.push_live_bc_stack(stashed);
                        let mut tmp_env = LexicalEnv::new();
                        let res = self.apply_function(new_fn, &restart_args, &mut tmp_env);
                        let restored = self.pop_live_bc_stack();
                        *stack = restored.stack;
                        *frames = restored.frames;
                        dbg_frames = restored.dbg_frames;
                        cur_slot = restored.cur_slot;
                        cur_closure = restored.cur_closure;
                        frame_base = restored.frame_base;
                        pc = restored.pc;
                        cur_frame_id = restored.cur_frame_id;
                        cur_args = restored.cur_args;
                        if let Err(e) = res {
                            if let ControlSignal::Condition(rep) = e {
                                if self.debug_unwinding {
                                    return Err(ControlSignal::Condition(rep));
                                }
                                let stashed2 = crate::DebugBcStack {
                                    stack: std::mem::take(stack),
                                    frames: std::mem::take(frames),
                                    dbg_frames: std::mem::take(&mut dbg_frames),
                                    cur_slot,
                                    cur_closure,
                                    frame_base,
                                    pc,
                                    cur_frame_id,
                                    cur_args: std::mem::take(&mut cur_args),
                                };
                                self.push_live_bc_stack(stashed2);
                                let d_res = self.maybe_debug_condition(rep);
                                let restored2 = self.pop_live_bc_stack();
                                *stack = restored2.stack;
                                *frames = restored2.frames;
                                let _ = (
                                    restored2.dbg_frames,
                                    restored2.cur_slot,
                                    restored2.cur_closure,
                                    restored2.frame_base,
                                    restored2.pc,
                                    restored2.cur_frame_id,
                                    restored2.cur_args,
                                );
                                return d_res;
                            }
                            return Err(e);
                        }
                        let val = res.unwrap();
                        if let Some((ret_slot, ret_pc, caller_base, caller_closure)) = frames.pop()
                        {
                            stack.push(val);
                            cur_slot = ret_slot;
                            cur_closure = caller_closure;
                            pc = ret_pc;
                            frame_base = caller_base;
                            if let Some((fid, fargs)) = dbg_frames.pop() {
                                cur_frame_id = fid;
                                cur_args = fargs;
                            }
                            continue;
                        }
                        return Ok(val);
                    }
                    stack.truncate(frame_base);
                    stack.extend_from_slice(&restart_args);
                    if let Some(bi) = cur_slot {
                        self.enter_chunk_frame(
                            stack,
                            frame_base,
                            restart_args.len(),
                            bi,
                            Value::NIL,
                        )?;
                    }
                    cur_args = restart_args;
                    pc = 0;
                }
                other => return Err(other),
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn exec_bytecode_fast_loop(
        &mut self,
        root_chunk: Option<&BytecodeChunk>,
        cur_slot_ref: &mut Option<u32>,
        cur_closure_ref: &mut Option<u32>,
        frame_base_ref: &mut usize,
        pc_ref: &mut usize,
        cur_frame_id_ref: &mut u64,
        cur_args_ref: &mut Vec<Value>,
        stack: &mut Vec<Value>,
        frames: &mut Vec<crate::BcFrame>,
        dbg_frames: &mut Vec<(u64, Vec<Value>)>,
        dyn_saves: &mut Vec<(SymbolId, Value, usize)>,
    ) -> Result<Value, ControlSignal> {
        macro_rules! bc_try_call {
            ($expr:expr) => {
                match $expr {
                    Ok(v) => v,
                    Err(ControlSignal::ReturnFrom { name, value }) => {
                        if !self.unwind_block_exit(
                            name,
                            value,
                            root_chunk,
                            cur_slot_ref,
                            cur_closure_ref,
                            frame_base_ref,
                            pc_ref,
                            stack,
                            frames,
                            dyn_saves,
                        ) {
                            return Err(ControlSignal::ReturnFrom { name, value });
                        }
                        continue;
                    }
                    Err(e) => return Err(e),
                }
            };
        }

        macro_rules! bc_stash_call {
            ($call:expr) => {{
                let r = if self.debug_flags != 0 {
                    let stashed = crate::DebugBcStack {
                        stack: std::mem::take(stack),
                        frames: std::mem::take(frames),
                        dbg_frames: std::mem::take(dbg_frames),
                        cur_slot: *cur_slot_ref,
                        cur_closure: *cur_closure_ref,
                        frame_base: *frame_base_ref,
                        pc: *pc_ref,
                        cur_frame_id: *cur_frame_id_ref,
                        cur_args: std::mem::take(cur_args_ref),
                    };
                    self.push_live_bc_stack(stashed);
                    let res = $call;
                    let restored = self.pop_live_bc_stack();
                    *stack = restored.stack;
                    *frames = restored.frames;
                    *dbg_frames = restored.dbg_frames;
                    *cur_slot_ref = restored.cur_slot;
                    *cur_closure_ref = restored.cur_closure;
                    *frame_base_ref = restored.frame_base;
                    *pc_ref = restored.pc;
                    *cur_frame_id_ref = restored.cur_frame_id;
                    *cur_args_ref = restored.cur_args;
                    res
                } else {
                    $call
                };
                bc_try_call!(r)
            }};
        }

        loop {
            let cur_slot = *cur_slot_ref;
            let cur_closure = *cur_closure_ref;
            let frame_base = *frame_base_ref;
            let pc = *pc_ref;
            let op = match cur_slot {
                None => {
                    root_chunk
                        .expect("root chunk present when cur_slot is None")
                        .code[pc]
                }
                Some(idx) => self.bytecode_chunks[idx as usize].code[pc],
            };
            *pc_ref = pc + 1;
            let pc = pc + 1;
            match op {
                Op::Const(idx) => {
                    let val = chunk_const(&self.bytecode_chunks, root_chunk, cur_slot, idx);
                    stack.push(val);
                }
                Op::Nil => stack.push(Value::NIL),
                Op::True => stack.push(Value::T),
                Op::Dup => {
                    let top = *stack.last().unwrap_or(&Value::NIL);
                    stack.push(top);
                }
                Op::Pop => {
                    self.clear_stale_mv();
                    stack.pop();
                }
                Op::GetLocal(slot) => {
                    stack.push(stack[frame_base + slot as usize]);
                }
                Op::SetLocal(slot) => {
                    let val = *stack.last().unwrap();
                    let old_val = stack[frame_base + slot as usize];
                    stack[frame_base + slot as usize] = val;
                    if (self.debug_flags & crate::DEBUG_FLAG_RECORD) != 0 {
                        self.record_bc_local_write(
                            cur_slot,
                            pc.saturating_sub(1) as u32,
                            slot,
                            old_val,
                            val,
                        )?;
                    }
                }
                Op::BoxLocal(slot) => {
                    let val = stack[frame_base + slot as usize];
                    let cell_id = self.lexical_cells.len();
                    self.lexical_cells.push(val);
                    stack[frame_base + slot as usize] = Value::from_fixnum(cell_id as i64);
                }
                Op::GetCellLocal(slot) => {
                    let cell_id =
                        stack[frame_base + slot as usize].as_fixnum().unwrap_or(0) as usize;
                    stack.push(self.lexical_cells[cell_id]);
                }
                Op::SetCellLocal(slot) => {
                    let val = *stack.last().unwrap();
                    let cell_id =
                        stack[frame_base + slot as usize].as_fixnum().unwrap_or(0) as usize;
                    let old_val = self.lexical_cells[cell_id];
                    self.lexical_cells[cell_id] = val;
                    if (self.debug_flags & crate::DEBUG_FLAG_RECORD) != 0 {
                        self.record_bc_local_write(
                            cur_slot,
                            pc.saturating_sub(1) as u32,
                            slot,
                            old_val,
                            val,
                        )?;
                    }
                }
                Op::GetUpval(up_idx) => {
                    let c_idx = cur_closure.expect("GetUpval requires active closure");
                    let cell_id = self.closures[c_idx as usize].upval_cells[up_idx as usize];
                    let val = if !self.env_cell_bridges.is_empty()
                        && let Some(rc) = self.env_cell_bridges.get(&cell_id)
                    {
                        *rc.borrow()
                    } else {
                        self.lexical_cells[cell_id as usize]
                    };
                    stack.push(val);
                }
                Op::SetUpval(up_idx) => {
                    let val = *stack.last().unwrap();
                    let c_idx = cur_closure.expect("SetUpval requires active closure");
                    let cell_id = self.closures[c_idx as usize].upval_cells[up_idx as usize];
                    let old_val = if !self.env_cell_bridges.is_empty()
                        && let Some(rc) = self.env_cell_bridges.get(&cell_id)
                    {
                        let ov = *rc.borrow();
                        *rc.borrow_mut() = val;
                        ov
                    } else {
                        let ov = self.lexical_cells[cell_id as usize];
                        self.lexical_cells[cell_id as usize] = val;
                        ov
                    };
                    if (self.debug_flags & crate::DEBUG_FLAG_RECORD) != 0 {
                        self.record_var_write(format!("UPVAL#{up_idx}"), old_val, val)?;
                    }
                }
                Op::PopSetLocal(slot) => {
                    self.clear_stale_mv();
                    let val = stack.pop().unwrap();
                    let old_val = stack[frame_base + slot as usize];
                    stack[frame_base + slot as usize] = val;
                    if (self.debug_flags & crate::DEBUG_FLAG_RECORD) != 0 {
                        self.record_bc_local_write(
                            cur_slot,
                            pc.saturating_sub(1) as u32,
                            slot,
                            old_val,
                            val,
                        )?;
                    }
                }
                Op::GetGlobal(sym) => {
                    let v = self.heap.symbols.val(sym);
                    if v == Value::UNBOUND {
                        return Err(self.make_error(
                            "UNBOUND-VARIABLE",
                            &format!("Unbound variable {}", self.heap.symbols.name(sym)),
                            Value::from_symbol_raw(sym.0),
                        ));
                    }
                    stack.push(v);
                }
                Op::SetGlobal(sym) => {
                    let val = *stack.last().unwrap();
                    let old_val = self.heap.symbols.val(sym);
                    self.heap.symbols.set_val(sym, val);
                    if (self.debug_flags & crate::DEBUG_FLAG_RECORD) != 0 {
                        let name = self.symbol_display_name(sym);
                        self.record_var_write(name, old_val, val)?;
                    }
                }
                Op::GetGlobalFn(sym) => {
                    let fn_val = self.resolve_global_fn_value(sym, Value::from_symbol_raw(sym.0))?;
                    stack.push(fn_val);
                }
                Op::MakeClosure(proto_idx) => {
                    let proto = match cur_slot {
                        None => &root_chunk.expect("root chunk").closure_protos[proto_idx as usize],
                        Some(bi) => {
                            &self.bytecode_chunks[bi as usize].closure_protos[proto_idx as usize]
                        }
                    };
                    if proto.captures.is_empty() && proto.name.is_none() {
                        stack.push(Value::from_function(2, proto.bc_idx));
                        continue;
                    }
                    let mut upval_cells = crate::UpvalCells::default();
                    for &cap in &proto.captures {
                        let cid = match cap {
                            CaptureSrc::LocalCell(slot) => {
                                stack[frame_base + slot as usize].as_fixnum().unwrap_or(0) as u32
                            }
                            CaptureSrc::OuterUpval(up_idx) => {
                                let active_c =
                                    cur_closure.expect("OuterUpval requires active closure");
                                self.closures[active_c as usize].upval_cells[up_idx as usize]
                            }
                        };
                        upval_cells.push(cid);
                    }
                    let new_closure = Closure {
                        name: proto.name,
                        params: proto.params.clone(),
                        body: Rc::new(Vec::new()),
                        env: LexicalEnv::new(),
                        docstring: None,
                        call_count: 0,
                        compiled_bc: Some(proto.bc_idx),
                        upval_cells,
                    };
                    let c_idx = self.closures.len() as u32;
                    self.closures.push(new_closure);
                    stack.push(Value::from_function(0, c_idx));
                }
                Op::Jump(target) => {
                    self.bc_jump_to(target, pc_ref)?;
                }
                Op::JumpIfNil(target) => {
                    self.clear_stale_mv();
                    let cond = stack.pop().unwrap_or(Value::NIL);
                    if cond.is_nil() {
                        self.bc_jump_to(target, pc_ref)?;
                    }
                }
                Op::JumpIfTruthy(target) => {
                    self.clear_stale_mv();
                    let cond = stack.pop().unwrap_or(Value::NIL);
                    if cond.is_truthy() {
                        self.bc_jump_to(target, pc_ref)?;
                    }
                }
                Op::JumpIfBound { slot, target } => {
                    if stack[frame_base + slot as usize] != Value::UNBOUND {
                        self.bc_jump_to(target, pc_ref)?;
                    }
                }
                Op::Add2 => {
                    let b = stack.pop().unwrap();
                    let a = stack.pop().unwrap();
                    let res = self.bc_add(a, b)?;
                    stack.push(res);
                }
                Op::AddLocalLocal { lhs, rhs } => {
                    let a = stack[frame_base + lhs as usize];
                    let b = stack[frame_base + rhs as usize];
                    let res = self.bc_add(a, b)?;
                    stack.push(res);
                }
                Op::AddLocalConst { slot, const_idx } => {
                    let a = stack[frame_base + slot as usize];
                    let b = chunk_const(&self.bytecode_chunks, root_chunk, cur_slot, const_idx);
                    let res = self.bc_add(a, b)?;
                    stack.push(res);
                }
                Op::AddAssignLocal { dst, rhs } => {
                    let a = stack[frame_base + dst as usize];
                    let b = stack[frame_base + rhs as usize];
                    let res = self.bc_add(a, b)?;
                    stack[frame_base + dst as usize] = res;
                }
                Op::AddConstAssignLocal { dst, const_idx } => {
                    let a = stack[frame_base + dst as usize];
                    let b = chunk_const(&self.bytecode_chunks, root_chunk, cur_slot, const_idx);
                    let res = self.bc_add(a, b)?;
                    stack[frame_base + dst as usize] = res;
                }
                Op::Sub2 => {
                    let b = stack.pop().unwrap();
                    let a = stack.pop().unwrap();
                    let res = self.bc_sub(a, b)?;
                    stack.push(res);
                }
                Op::SubLocalLocal { lhs, rhs } => {
                    let a = stack[frame_base + lhs as usize];
                    let b = stack[frame_base + rhs as usize];
                    let res = self.bc_sub(a, b)?;
                    stack.push(res);
                }
                Op::SubLocalConst { slot, const_idx } => {
                    let a = stack[frame_base + slot as usize];
                    let b = chunk_const(&self.bytecode_chunks, root_chunk, cur_slot, const_idx);
                    let res = self.bc_sub(a, b)?;
                    stack.push(res);
                }
                Op::SubConstAssignLocal { dst, const_idx } => {
                    let a = stack[frame_base + dst as usize];
                    let b = chunk_const(&self.bytecode_chunks, root_chunk, cur_slot, const_idx);
                    let res = self.bc_sub(a, b)?;
                    stack[frame_base + dst as usize] = res;
                }
                Op::Mul2 => {
                    self.clear_stale_mv();
                    let b = stack.pop().unwrap();
                    let a = stack.pop().unwrap();
                    if let (Some(fa), Some(fb)) = (a.as_fixnum(), b.as_fixnum())
                        && let Some(prod) = fa.checked_mul(fb)
                        && (-(1_i64 << 59)..(1_i64 << 59)).contains(&prod)
                    {
                        stack.push(Value::from_fixnum(prod));
                    } else {
                        let res = self.num_mul(a, b)?;
                        stack.push(res);
                    }
                }
                Op::Div2 => {
                    self.clear_stale_mv();
                    let b = stack.pop().unwrap();
                    let a = stack.pop().unwrap();
                    if let (Some(fa), Some(fb)) = (a.as_fixnum(), b.as_fixnum())
                        && fb != 0
                        && fa % fb == 0
                        && let Some(q) = fa.checked_div(fb)
                        && (Value::MOST_NEGATIVE_FIXNUM..=Value::MOST_POSITIVE_FIXNUM).contains(&q)
                    {
                        stack.push(Value::from_fixnum(q));
                    } else {
                        let res = self.num_div(a, b)?;
                        stack.push(res);
                    }
                }
                Op::NumEq2 => {
                    self.clear_stale_mv();
                    let b = stack.pop().unwrap();
                    let a = stack.pop().unwrap();
                    let eq = if a == b && a.as_fixnum().is_some() {
                        true
                    } else {
                        self.numbers_equal_checked(a, b)?
                    };
                    stack.push(if eq { Value::T } else { Value::NIL });
                }
                Op::Lt2 => {
                    let b = stack.pop().unwrap();
                    let a = stack.pop().unwrap();
                    let lt = self.bc_cmp(a, b, CmpKind::Lt)?;
                    stack.push(if lt { Value::T } else { Value::NIL });
                }
                Op::Gt2 => {
                    let b = stack.pop().unwrap();
                    let a = stack.pop().unwrap();
                    let gt = self.bc_cmp(a, b, CmpKind::Gt)?;
                    stack.push(if gt { Value::T } else { Value::NIL });
                }
                Op::Le2 => {
                    let b = stack.pop().unwrap();
                    let a = stack.pop().unwrap();
                    let le = self.bc_cmp(a, b, CmpKind::Le)?;
                    stack.push(if le { Value::T } else { Value::NIL });
                }
                Op::Ge2 => {
                    let b = stack.pop().unwrap();
                    let a = stack.pop().unwrap();
                    let ge = self.bc_cmp(a, b, CmpKind::Ge)?;
                    stack.push(if ge { Value::T } else { Value::NIL });
                }
                Op::JumpIfNotLeLocal { lhs, rhs, target } => {
                    let a = stack[frame_base + lhs as usize];
                    let b = stack[frame_base + rhs as usize];
                    if !self.bc_cmp(a, b, CmpKind::Le)? {
                        self.bc_jump_to(target, pc_ref)?;
                    }
                }
                Op::JumpIfNotLtLocal { lhs, rhs, target } => {
                    let a = stack[frame_base + lhs as usize];
                    let b = stack[frame_base + rhs as usize];
                    if !self.bc_cmp(a, b, CmpKind::Lt)? {
                        self.bc_jump_to(target, pc_ref)?;
                    }
                }
                Op::JumpIfNotGeLocal { lhs, rhs, target } => {
                    let a = stack[frame_base + lhs as usize];
                    let b = stack[frame_base + rhs as usize];
                    if !self.bc_cmp(a, b, CmpKind::Ge)? {
                        self.bc_jump_to(target, pc_ref)?;
                    }
                }
                Op::JumpIfNotGtLocal { lhs, rhs, target } => {
                    let a = stack[frame_base + lhs as usize];
                    let b = stack[frame_base + rhs as usize];
                    if !self.bc_cmp(a, b, CmpKind::Gt)? {
                        self.bc_jump_to(target, pc_ref)?;
                    }
                }
                Op::JumpIfNotLeLocalConst {
                    lhs,
                    const_idx,
                    target,
                } => {
                    let a = stack[frame_base + lhs as usize];
                    let b = chunk_const(&self.bytecode_chunks, root_chunk, cur_slot, const_idx);
                    if !self.bc_cmp(a, b, CmpKind::Le)? {
                        self.bc_jump_to(target, pc_ref)?;
                    }
                }
                Op::JumpIfNotLtLocalConst {
                    lhs,
                    const_idx,
                    target,
                } => {
                    let a = stack[frame_base + lhs as usize];
                    let b = chunk_const(&self.bytecode_chunks, root_chunk, cur_slot, const_idx);
                    if !self.bc_cmp(a, b, CmpKind::Lt)? {
                        self.bc_jump_to(target, pc_ref)?;
                    }
                }
                Op::JumpIfNotGeLocalConst {
                    lhs,
                    const_idx,
                    target,
                } => {
                    let a = stack[frame_base + lhs as usize];
                    let b = chunk_const(&self.bytecode_chunks, root_chunk, cur_slot, const_idx);
                    if !self.bc_cmp(a, b, CmpKind::Ge)? {
                        self.bc_jump_to(target, pc_ref)?;
                    }
                }
                Op::JumpIfNotGtLocalConst {
                    lhs,
                    const_idx,
                    target,
                } => {
                    let a = stack[frame_base + lhs as usize];
                    let b = chunk_const(&self.bytecode_chunks, root_chunk, cur_slot, const_idx);
                    if !self.bc_cmp(a, b, CmpKind::Gt)? {
                        self.bc_jump_to(target, pc_ref)?;
                    }
                }
                Op::Eq2 => {
                    self.clear_stale_mv();
                    let b = stack.pop().unwrap();
                    let a = stack.pop().unwrap();
                    stack.push(if a == b { Value::T } else { Value::NIL });
                }
                Op::Eql2 => {
                    self.clear_stale_mv();
                    let b = stack.pop().unwrap();
                    let a = stack.pop().unwrap();
                    stack.push(if self.values_eql(a, b) {
                        Value::T
                    } else {
                        Value::NIL
                    });
                }
                Op::Not => {
                    self.clear_stale_mv();
                    let a = stack.pop().unwrap();
                    stack.push(if a.is_nil() { Value::T } else { Value::NIL });
                }
                Op::Cons => {
                    self.clear_stale_mv();
                    let b = stack.pop().unwrap();
                    let a = stack.pop().unwrap();
                    stack.push(self.heap.cons(a, b));
                }
                Op::Car => {
                    self.clear_stale_mv();
                    let a = stack.pop().unwrap();
                    let v = self
                        .heap
                        .car(a)
                        .map_err(|m| self.make_error("TYPE-ERROR", &m, a))?;
                    stack.push(v);
                }
                Op::Cdr => {
                    self.clear_stale_mv();
                    let a = stack.pop().unwrap();
                    let v = self
                        .heap
                        .cdr(a)
                        .map_err(|m| self.make_error("TYPE-ERROR", &m, a))?;
                    stack.push(v);
                }
                Op::Cadr => {
                    self.clear_stale_mv();
                    let a = stack.pop().unwrap();
                    let d = self
                        .heap
                        .cdr(a)
                        .map_err(|m| self.make_error("TYPE-ERROR", &m, a))?;
                    let v = self
                        .heap
                        .car(d)
                        .map_err(|m| self.make_error("TYPE-ERROR", &m, d))?;
                    stack.push(v);
                }
                Op::Caddr => {
                    self.clear_stale_mv();
                    let a = stack.pop().unwrap();
                    let d1 = self
                        .heap
                        .cdr(a)
                        .map_err(|m| self.make_error("TYPE-ERROR", &m, a))?;
                    let d2 = self
                        .heap
                        .cdr(d1)
                        .map_err(|m| self.make_error("TYPE-ERROR", &m, d1))?;
                    let v = self
                        .heap
                        .car(d2)
                        .map_err(|m| self.make_error("TYPE-ERROR", &m, d2))?;
                    stack.push(v);
                }
                Op::Consp => {
                    self.clear_stale_mv();
                    let a = stack.pop().unwrap();
                    stack.push(if a.as_cons().is_some() {
                        Value::T
                    } else {
                        Value::NIL
                    });
                }
                Op::Listp => {
                    self.clear_stale_mv();
                    let a = stack.pop().unwrap();
                    stack.push(if a.is_nil() || a.as_cons().is_some() {
                        Value::T
                    } else {
                        Value::NIL
                    });
                }
                Op::ClearMV => {
                    self.clear_stale_mv();
                }
                Op::BindMultipleValues(n_vars) => {
                    let primary = stack.pop().unwrap_or(Value::NIL);
                    if self.multiple_values.is_empty() {
                        if n_vars > 0 {
                            stack.push(primary);
                            for _ in 1..n_vars {
                                stack.push(Value::NIL);
                            }
                        }
                    } else {
                        let mvs = std::mem::take(&mut self.multiple_values);
                        for i in 0..n_vars as usize {
                            stack.push(mvs.get(i).copied().unwrap_or(Value::NIL));
                        }
                    }
                }
                Op::TailCallSelf(argc) => {
                    if self.fuel_remaining.is_some() {
                        self.tick_fuel(Value::NIL)?;
                    }
                    let argc = argc as usize;
                    if let Some(bi) = cur_slot
                        && let Some(sym) = self.bytecode_chunks[bi as usize].name
                        && self.is_traced_or_breakpointed(sym)
                    {
                        let start = stack.len() - argc;
                        let call_args: Vec<Value> = stack.drain(start..).collect();
                        let sym_val = Value::from_symbol_raw(sym.0);
                        let mut env = LexicalEnv::new();
                        let res = bc_stash_call!(self.apply_function(sym_val, &call_args, &mut env));
                        let cur_depth = frames.len();
                        while dyn_saves.last().is_some_and(|e| e.2 >= cur_depth) {
                            let (ds, old_val, _) = dyn_saves.pop().unwrap();
                            self.heap.symbols.set_val(ds, old_val);
                        }
                        stack.truncate(*frame_base_ref);
                        if let Some((ret_slot, ret_pc, caller_base, caller_closure)) = frames.pop()
                        {
                            stack.push(res);
                            *cur_slot_ref = ret_slot;
                            *cur_closure_ref = caller_closure;
                            *pc_ref = ret_pc;
                            *frame_base_ref = caller_base;
                            if let Some((fid, fargs)) = dbg_frames.pop() {
                                *cur_frame_id_ref = fid;
                                *cur_args_ref = fargs;
                            }
                            continue;
                        }
                        return Ok(res);
                    }
                    let src_start = stack.len() - argc;
                    stack.copy_within(src_start.., frame_base);
                    stack.truncate(frame_base + argc);
                    if self.debug_flags != 0 {
                        *cur_args_ref = stack[frame_base..frame_base + argc].to_vec();
                    }
                    if (self.debug_flags & crate::DEBUG_FLAG_PROFILE) != 0
                        && let Some(bi) = cur_slot
                    {
                        let sym = self.bytecode_chunks[bi as usize].name;
                        self.profile_record_tail_tick(sym);
                    }
                    if (self.debug_flags & crate::DEBUG_FLAG_RECORD) != 0
                        && let Some(bi) = cur_slot
                    {
                        let sym = self.bytecode_chunks[bi as usize].name;
                        let tail_args = stack[frame_base..frame_base + argc].to_vec();
                        let _ = self.record_call_enter(sym, "#<TAIL-SELF>", &tail_args)?;
                    }
                    *pc_ref = 0;
                }
                Op::CallSelf(argc) => {
                    if self.fuel_remaining.is_some() {
                        self.tick_fuel(Value::NIL)?;
                    }
                    let argc = argc as usize;
                    let start = stack.len() - argc;
                    if let Some(bi) = cur_slot {
                        if let Some(sym) = self.bytecode_chunks[bi as usize].name
                            && (self.is_traced_or_breakpointed(sym)
                                || (self.debug_flags
                                    & (crate::DEBUG_FLAG_RECORD | crate::DEBUG_FLAG_PROFILE))
                                    != 0)
                        {
                            let call_args: Vec<Value> = stack.drain(start..).collect();
                            let sym_val = Value::from_symbol_raw(sym.0);
                            let mut env = LexicalEnv::new();
                            let res =
                                bc_stash_call!(self.apply_function(sym_val, &call_args, &mut env));
                            stack.push(res);
                            continue;
                        }
                        if let Some(res) = self.maybe_try_jit_idx(bi, cur_closure, &stack[start..])
                        {
                            let val = bc_try_call!(res);
                            stack.truncate(start);
                            stack.push(val);
                            continue;
                        }
                        if self.debug_flags != 0 {
                            dbg_frames.push((*cur_frame_id_ref, std::mem::take(cur_args_ref)));
                            *cur_frame_id_ref = self.next_frame_id();
                            *cur_args_ref = stack[start..].to_vec();
                        }
                        frames.push((cur_slot, pc, frame_base, cur_closure));
                        self.enter_chunk_frame(stack, start, argc, bi, Value::NIL)?;
                        *frame_base_ref = start;
                        *pc_ref = 0;
                    } else {
                        return Err(self.make_error(
                            "CONTROL-ERROR",
                            "CallSelf outside compiled chunk",
                            Value::NIL,
                        ));
                    }
                }
                Op::CallIndirect(argc) => {
                    if self.fuel_remaining.is_some() {
                        self.tick_fuel(Value::NIL)?;
                    }
                    let argc = argc as usize;
                    let fn_pos = stack.len() - argc - 1;
                    let raw_fn = stack[fn_pos];
                    let fn_val = if raw_fn.is_symbol() {
                        self.resolve_callable(raw_fn)?
                    } else {
                        raw_fn
                    };
                    let bypass_dbg = (self.debug_flags
                        & (crate::DEBUG_FLAG_TRACE | crate::DEBUG_FLAG_BREAKPOINTS)
                        != 0
                        && raw_fn
                            .as_symbol_raw()
                            .is_some_and(|sr| self.is_traced_or_breakpointed(SymbolId(sr))))
                        || ((self.debug_flags
                            & (crate::DEBUG_FLAG_RECORD | crate::DEBUG_FLAG_PROFILE))
                            != 0
                            && !matches!(fn_val.as_function(), Some((1, _))));
                    if !bypass_dbg && let Some((kind, idx)) = fn_val.as_function() {
                        match kind {
                            1 => {
                                self.clear_stale_mv();
                                let arg_start = fn_pos + 1;
                                let res = bc_try_call!(if self.debug_flags != 0 || idx == self.gc_builtin_idx {
                                    let args_copy = stack[arg_start..].to_vec();
                                    if self.debug_flags != 0 {
                                        let stashed = crate::DebugBcStack {
                                            stack: std::mem::take(stack),
                                            frames: std::mem::take(frames),
                                            dbg_frames: std::mem::take(dbg_frames),
                                            cur_slot: *cur_slot_ref,
                                            cur_closure: *cur_closure_ref,
                                            frame_base: *frame_base_ref,
                                            pc: *pc_ref,
                                            cur_frame_id: *cur_frame_id_ref,
                                            cur_args: std::mem::take(cur_args_ref),
                                        };
                                        self.push_live_bc_stack(stashed);
                                        let sym_opt = raw_fn.as_symbol_raw().map(SymbolId);
                                        let tent = self.debug_call_enter(sym_opt, &args_copy);
                                        let r = match tent {
                                            Ok(t) => {
                                                let out = self.invoke_builtin(idx, &args_copy);
                                                self.debug_call_exit(sym_opt, t, &out);
                                                out
                                            }
                                            Err(e) => Err(e),
                                        };
                                        let restored = self.pop_live_bc_stack();
                                        *stack = restored.stack;
                                        *frames = restored.frames;
                                        *dbg_frames = restored.dbg_frames;
                                        *cur_slot_ref = restored.cur_slot;
                                        *cur_closure_ref = restored.cur_closure;
                                        *frame_base_ref = restored.frame_base;
                                        *pc_ref = restored.pc;
                                        *cur_frame_id_ref = restored.cur_frame_id;
                                        *cur_args_ref = restored.cur_args;
                                        if r.is_ok()
                                            && (self.debug_flags & crate::DEBUG_FLAG_RECORD) != 0
                                        {
                                            self.check_record_pause()?;
                                        }
                                        r
                                    } else {
                                        let dyn_vals: Vec<Value> =
                                            dyn_saves.iter().map(|(_, v, _)| *v).collect();
                                        self.active_bc_stacks.push(std::mem::take(stack));
                                        self.active_bc_stacks.push(dyn_vals);
                                        let r = self.invoke_builtin(idx, &args_copy);
                                        if let Some(updated_dyn) = self.active_bc_stacks.pop() {
                                            for (slot, nv) in dyn_saves.iter_mut().zip(updated_dyn) {
                                                slot.1 = nv;
                                            }
                                        }
                                        *stack = self.active_bc_stacks.pop().unwrap_or_default();
                                        r
                                    }
                                } else {
                                    self.invoke_builtin(idx, &stack[arg_start..])
                                });
                                stack.truncate(fn_pos);
                                stack.push(res);
                                continue;
                            }
                            2 => {
                                if argc > 0 {
                                    stack.copy_within(fn_pos + 1.., fn_pos);
                                }
                                stack.pop();
                                if let Some(res) =
                                    self.maybe_try_jit_idx(idx, None, &stack[fn_pos..])
                                {
                                    let val = bc_try_call!(res);
                                    stack.truncate(fn_pos);
                                    stack.push(val);
                                    continue;
                                }
                                if self.debug_flags != 0 {
                                    dbg_frames
                                        .push((*cur_frame_id_ref, std::mem::take(cur_args_ref)));
                                    *cur_frame_id_ref = self.next_frame_id();
                                    *cur_args_ref = stack[fn_pos..].to_vec();
                                }
                                frames.push((cur_slot, pc, frame_base, cur_closure));
                                self.enter_chunk_frame(stack, fn_pos, argc, idx, raw_fn)?;
                                *cur_slot_ref = Some(idx);
                                *cur_closure_ref = None;
                                *frame_base_ref = fn_pos;
                                *pc_ref = 0;
                                continue;
                            }
                            0 => {
                                let c_idx = idx as usize;
                                let compiled_bc = if (self.debug_flags & crate::DEBUG_FLAG_STEP) != 0 {
                                    None
                                } else if let Some(bc_idx) =
                                    self.closures[c_idx].compiled_bc
                                {
                                    Some(bc_idx)
                                } else if self.evaluator_mode() != crate::EvaluatorMode::Interpret {
                                    self.closures[c_idx].call_count += 1;
                                    if self.closures[c_idx].call_count == 1
                                        && let Ok(Some(bc_idx)) = self.compile_closure_idx(c_idx)
                                    {
                                        Some(bc_idx)
                                    } else {
                                        None
                                    }
                                } else {
                                    None
                                };
                                if let Some(bc_idx) = compiled_bc {
                                    if argc > 0 {
                                        stack.copy_within(fn_pos + 1.., fn_pos);
                                    }
                                    stack.pop();
                                    if let Some(res) =
                                        self.maybe_try_jit_idx(bc_idx, Some(idx), &stack[fn_pos..])
                                    {
                                        let val = bc_try_call!(res);
                                        stack.truncate(fn_pos);
                                        stack.push(val);
                                        continue;
                                    }
                                    if self.debug_flags != 0 {
                                        dbg_frames.push((
                                            *cur_frame_id_ref,
                                            std::mem::take(cur_args_ref),
                                        ));
                                        *cur_frame_id_ref = self.next_frame_id();
                                        *cur_args_ref = stack[fn_pos..].to_vec();
                                    }
                                    frames.push((cur_slot, pc, frame_base, cur_closure));
                                    self.enter_chunk_frame(stack, fn_pos, argc, bc_idx, raw_fn)?;
                                    *cur_slot_ref = Some(bc_idx);
                                    *cur_closure_ref = Some(idx);
                                    *frame_base_ref = fn_pos;
                                    *pc_ref = 0;
                                    continue;
                                }
                            }
                            3 => {
                                let arg_start = fn_pos + 1;
                                let plan = bc_try_call!(self.resolve_gf_dispatch(
                                    idx,
                                    &stack[arg_start..],
                                    fn_val
                                ));
                                match plan {
                                    crate::CachedDispatch::SinglePrimary(m_fn) => {
                                        if let Some((mk, midx)) = m_fn.as_function() {
                                            let (bc_idx, m_closure) = match mk {
                                                2 => (Some(midx), None),
                                                0 => {
                                                    let ci = midx as usize;
                                                    let bc = if (self.debug_flags & crate::DEBUG_FLAG_STEP) != 0 {
                                                        None
                                                    } else if let Some(b) =
                                                        self.closures[ci].compiled_bc
                                                    {
                                                        Some(b)
                                                    } else if self.evaluator_mode()
                                                        != crate::EvaluatorMode::Interpret
                                                    {
                                                        self.compile_closure_idx(ci).ok().flatten()
                                                    } else {
                                                        None
                                                    };
                                                    (bc, Some(midx))
                                                }
                                                _ => (None, None),
                                            };
                                            if let Some(bc_idx) = bc_idx {
                                                if argc > 0 {
                                                    stack.copy_within(fn_pos + 1.., fn_pos);
                                                }
                                                stack.pop();
                                                if let Some(res) = self.maybe_try_jit_idx(
                                                    bc_idx,
                                                    m_closure,
                                                    &stack[fn_pos..],
                                                ) {
                                                    let val = bc_try_call!(res);
                                                    stack.truncate(fn_pos);
                                                    stack.push(val);
                                                    continue;
                                                }
                                                if self.debug_flags != 0 {
                                                    dbg_frames.push((
                                                        *cur_frame_id_ref,
                                                        std::mem::take(cur_args_ref),
                                                    ));
                                                    *cur_frame_id_ref = self.next_frame_id();
                                                    *cur_args_ref = stack[fn_pos..].to_vec();
                                                }
                                                frames.push((
                                                    cur_slot,
                                                    pc,
                                                    frame_base,
                                                    cur_closure,
                                                ));
                                                self.enter_chunk_frame(
                                                    stack, fn_pos, argc, bc_idx, raw_fn,
                                                )?;
                                                *cur_slot_ref = Some(bc_idx);
                                                *cur_closure_ref = m_closure;
                                                *frame_base_ref = fn_pos;
                                                *pc_ref = 0;
                                                continue;
                                            }
                                        }
                                    }
                                    crate::CachedDispatch::Steps(steps) => {
                                        let res = if argc <= 8 {
                                            let mut buf = [Value::NIL; 8];
                                            buf[..argc].copy_from_slice(&stack[fn_pos + 1..]);
                                            stack.truncate(fn_pos);
                                            let mut env = LexicalEnv::new();
                                            bc_stash_call!(self.exec_next_method_chain(
                                                &buf[..argc],
                                                &steps,
                                                &mut env,
                                                fn_val
                                            ))
                                        } else {
                                            let call_args: Vec<Value> =
                                                stack.drain(fn_pos + 1..).collect();
                                            stack.truncate(fn_pos);
                                            let mut env = LexicalEnv::new();
                                            bc_stash_call!(self.exec_next_method_chain(
                                                &call_args, &steps, &mut env, fn_val
                                            ))
                                        };
                                        stack.push(res);
                                        continue;
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                    if argc <= 8 {
                        let mut buf = [Value::NIL; 8];
                        buf[..argc].copy_from_slice(&stack[fn_pos + 1..]);
                        stack.truncate(fn_pos);
                        let mut env = LexicalEnv::new();
                        let res = bc_stash_call!(self.apply_function(fn_val, &buf[..argc], &mut env));
                        stack.push(res);
                    } else {
                        let call_args: Vec<Value> = stack.drain(fn_pos + 1..).collect();
                        stack.truncate(fn_pos);
                        let mut env = LexicalEnv::new();
                        let res = bc_stash_call!(self.apply_function(fn_val, &call_args, &mut env));
                        stack.push(res);
                    }
                }
                Op::CallGlobal { sym, argc } => {
                    if self.fuel_remaining.is_some() {
                        self.tick_fuel(Value::NIL)?;
                    }
                    let (self_sym, allow_self_shortcut) = match cur_slot {
                        None => {
                            let rc = root_chunk.expect("root chunk");
                            (rc.name, rc.allow_self_call)
                        }
                        Some(idx) => {
                            let chunk = &self.bytecode_chunks[idx as usize];
                            (chunk.name, chunk.allow_self_call)
                        }
                    };
                    if allow_self_shortcut
                        && self_sym == Some(sym)
                        && !self.is_traced_or_breakpointed(sym)
                        && (self.debug_flags
                            & (crate::DEBUG_FLAG_RECORD | crate::DEBUG_FLAG_PROFILE))
                            == 0
                        && !matches!(
                            self.heap.symbols.get(sym).function.as_function(),
                            Some((3, _))
                        )
                    {
                        let start = stack.len() - argc as usize;
                        if let Some(bi) = cur_slot {
                            if let Some(res) =
                                self.maybe_try_jit_idx(bi, cur_closure, &stack[start..])
                            {
                                let val = bc_try_call!(res);
                                stack.truncate(start);
                                stack.push(val);
                                continue;
                            }
                            if self.debug_flags != 0 {
                                dbg_frames.push((*cur_frame_id_ref, std::mem::take(cur_args_ref)));
                                *cur_frame_id_ref = self.next_frame_id();
                                *cur_args_ref = stack[start..].to_vec();
                            }
                            frames.push((cur_slot, pc, frame_base, cur_closure));
                            self.enter_chunk_frame(
                                stack,
                                start,
                                argc as usize,
                                bi,
                                Value::from_symbol_raw(sym.0),
                            )?;
                        } else {
                            if self.debug_flags != 0 {
                                dbg_frames.push((*cur_frame_id_ref, std::mem::take(cur_args_ref)));
                                *cur_frame_id_ref = self.next_frame_id();
                                *cur_args_ref = stack[start..].to_vec();
                            }
                            frames.push((cur_slot, pc, frame_base, cur_closure));
                        }
                        *frame_base_ref = start;
                        *pc_ref = 0;
                    } else {
                        let start = stack.len() - argc as usize;
                        let fn_val = self.heap.symbols.get(sym).function;
                        if fn_val == Value::UNBOUND {
                            return Err(self.make_error(
                                "UNDEFINED-FUNCTION",
                                &format!(
                                    "The function {} is undefined.",
                                    self.heap.symbols.name(sym)
                                ),
                                Value::from_symbol_raw(sym.0),
                            ));
                        }
                        if !self.is_traced_or_breakpointed(sym)
                            && let Some((kind, idx)) = fn_val.as_function()
                            && ((self.debug_flags
                                & (crate::DEBUG_FLAG_RECORD | crate::DEBUG_FLAG_PROFILE))
                                == 0
                                || kind == 1)
                        {
                            match kind {
                                1 => {
                                    // Zero-allocation native builtin call via stack slice!
                                    self.clear_stale_mv();
                                    let res = bc_try_call!(if self.debug_flags != 0 || idx == self.gc_builtin_idx {
                                        let args_copy = stack[start..].to_vec();
                                        if self.debug_flags != 0 {
                                            let stashed = crate::DebugBcStack {
                                                stack: std::mem::take(stack),
                                                frames: std::mem::take(frames),
                                                dbg_frames: std::mem::take(dbg_frames),
                                                cur_slot: *cur_slot_ref,
                                                cur_closure: *cur_closure_ref,
                                                frame_base: *frame_base_ref,
                                                pc: *pc_ref,
                                                cur_frame_id: *cur_frame_id_ref,
                                                cur_args: std::mem::take(cur_args_ref),
                                            };
                                            self.push_live_bc_stack(stashed);
                                            let tent = self.debug_call_enter(Some(sym), &args_copy);
                                            let r = match tent {
                                                Ok(t) => {
                                                    let out = self.invoke_builtin(idx, &args_copy);
                                                    self.debug_call_exit(Some(sym), t, &out);
                                                    out
                                                }
                                                Err(e) => Err(e),
                                            };
                                            let restored = self.pop_live_bc_stack();
                                            *stack = restored.stack;
                                            *frames = restored.frames;
                                            *dbg_frames = restored.dbg_frames;
                                            *cur_slot_ref = restored.cur_slot;
                                            *cur_closure_ref = restored.cur_closure;
                                            *frame_base_ref = restored.frame_base;
                                            *pc_ref = restored.pc;
                                            *cur_frame_id_ref = restored.cur_frame_id;
                                            *cur_args_ref = restored.cur_args;
                                            if r.is_ok()
                                                && (self.debug_flags & crate::DEBUG_FLAG_RECORD)
                                                    != 0
                                            {
                                                self.check_record_pause()?;
                                            }
                                            r
                                        } else {
                                            let dyn_vals: Vec<Value> =
                                                dyn_saves.iter().map(|(_, v, _)| *v).collect();
                                            self.active_bc_stacks.push(std::mem::take(stack));
                                            self.active_bc_stacks.push(dyn_vals);
                                            let r = self.invoke_builtin(idx, &args_copy);
                                            if let Some(updated_dyn) = self.active_bc_stacks.pop() {
                                                for (slot, nv) in dyn_saves.iter_mut().zip(updated_dyn)
                                                {
                                                    slot.1 = nv;
                                                }
                                            }
                                            *stack = self.active_bc_stacks.pop().unwrap_or_default();
                                            r
                                        }
                                    } else {
                                        self.invoke_builtin(idx, &stack[start..])
                                    });
                                    stack.truncate(start);
                                    stack.push(res);
                                    continue;
                                }
                                2 => {
                                    // Zero-allocation cross-function bytecode call!
                                    if let Some(res) =
                                        self.maybe_try_jit_idx(idx, None, &stack[start..])
                                    {
                                        let val = bc_try_call!(res);
                                        stack.truncate(start);
                                        stack.push(val);
                                        continue;
                                    }
                                    if self.debug_flags != 0 {
                                        dbg_frames.push((
                                            *cur_frame_id_ref,
                                            std::mem::take(cur_args_ref),
                                        ));
                                        *cur_frame_id_ref = self.next_frame_id();
                                        *cur_args_ref = stack[start..].to_vec();
                                    }
                                    frames.push((cur_slot, pc, frame_base, cur_closure));
                                    self.enter_chunk_frame(
                                        stack,
                                        start,
                                        argc as usize,
                                        idx,
                                        Value::from_symbol_raw(sym.0),
                                    )?;
                                    *cur_slot_ref = Some(idx);
                                    *cur_closure_ref = None;
                                    *frame_base_ref = start;
                                    *pc_ref = 0;
                                    continue;
                                }
                                0 => {
                                    let c_idx = idx as usize;
                                    let compiled_bc = if (self.debug_flags & crate::DEBUG_FLAG_STEP) != 0 {
                                        None
                                    } else if let Some(bc_idx) = self.closures[c_idx].compiled_bc {
                                        Some(bc_idx)
                                    } else if self.evaluator_mode() != crate::EvaluatorMode::Interpret
                                    {
                                        self.closures[c_idx].call_count += 1;
                                        if self.closures[c_idx].call_count == 1
                                            && let Ok(Some(bc_idx)) =
                                                self.compile_closure_idx(c_idx)
                                        {
                                            Some(bc_idx)
                                        } else {
                                            None
                                        }
                                    } else {
                                        None
                                    };
                                    if let Some(bc_idx) = compiled_bc {
                                        if let Some(res) = self.maybe_try_jit_idx(
                                            bc_idx,
                                            Some(idx),
                                            &stack[start..],
                                        ) {
                                            let val = bc_try_call!(res);
                                            stack.truncate(start);
                                            stack.push(val);
                                            continue;
                                        }
                                        if self.debug_flags != 0 {
                                            dbg_frames.push((
                                                *cur_frame_id_ref,
                                                std::mem::take(cur_args_ref),
                                            ));
                                            *cur_frame_id_ref = self.next_frame_id();
                                            *cur_args_ref = stack[start..].to_vec();
                                        }
                                        frames.push((cur_slot, pc, frame_base, cur_closure));
                                        self.enter_chunk_frame(
                                            stack,
                                            start,
                                            argc as usize,
                                            bc_idx,
                                            Value::from_symbol_raw(sym.0),
                                        )?;
                                        *cur_slot_ref = Some(bc_idx);
                                        *cur_closure_ref = Some(idx);
                                        *frame_base_ref = start;
                                        *pc_ref = 0;
                                        continue;
                                    }
                                }
                                3 => {
                                    let plan = bc_try_call!(self.resolve_gf_dispatch(
                                        idx,
                                        &stack[start..],
                                        fn_val
                                    ));
                                    match plan {
                                        crate::CachedDispatch::SinglePrimary(m_fn) => {
                                            if let Some((mk, midx)) = m_fn.as_function() {
                                                let (bc_idx, m_closure) = match mk {
                                                    2 => (Some(midx), None),
                                                    0 => {
                                                        let ci = midx as usize;
                                                        let bc = if (self.debug_flags & crate::DEBUG_FLAG_STEP) != 0 {
                                                            None
                                                        } else if let Some(b) =
                                                            self.closures[ci].compiled_bc
                                                        {
                                                            Some(b)
                                                        } else if self.evaluator_mode()
                                                            != crate::EvaluatorMode::Interpret
                                                        {
                                                            self.compile_closure_idx(ci)
                                                                .ok()
                                                                .flatten()
                                                        } else {
                                                            None
                                                        };
                                                        (bc, Some(midx))
                                                    }
                                                    _ => (None, None),
                                                };
                                                if let Some(bc_idx) = bc_idx {
                                                    if let Some(res) = self.maybe_try_jit_idx(
                                                        bc_idx,
                                                        m_closure,
                                                        &stack[start..],
                                                    ) {
                                                        let val = bc_try_call!(res);
                                                        stack.truncate(start);
                                                        stack.push(val);
                                                        continue;
                                                    }
                                                    if self.debug_flags != 0 {
                                                        dbg_frames.push((
                                                            *cur_frame_id_ref,
                                                            std::mem::take(cur_args_ref),
                                                        ));
                                                        *cur_frame_id_ref = self.next_frame_id();
                                                        *cur_args_ref = stack[start..].to_vec();
                                                    }
                                                    frames.push((
                                                        cur_slot,
                                                        pc,
                                                        frame_base,
                                                        cur_closure,
                                                    ));
                                                    self.enter_chunk_frame(
                                                        stack,
                                                        start,
                                                        argc as usize,
                                                        bc_idx,
                                                        Value::from_symbol_raw(sym.0),
                                                    )?;
                                                    *cur_slot_ref = Some(bc_idx);
                                                    *cur_closure_ref = m_closure;
                                                    *frame_base_ref = start;
                                                    *pc_ref = 0;
                                                    continue;
                                                }
                                            }
                                        }
                                        crate::CachedDispatch::Steps(steps) => {
                                            let res = if argc <= 8 {
                                                let mut buf = [Value::NIL; 8];
                                                buf[..argc as usize]
                                                    .copy_from_slice(&stack[start..]);
                                                stack.truncate(start);
                                                let mut env = LexicalEnv::new();
                                                bc_stash_call!(self.exec_next_method_chain(
                                                    &buf[..argc as usize],
                                                    &steps,
                                                    &mut env,
                                                    fn_val
                                                ))
                                            } else {
                                                let call_args: Vec<Value> =
                                                    stack.drain(start..).collect();
                                                let mut env = LexicalEnv::new();
                                                bc_stash_call!(self.exec_next_method_chain(
                                                    &call_args, &steps, &mut env, fn_val
                                                ))
                                            };
                                            stack.push(res);
                                            continue;
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                        if argc <= 8 {
                            let mut buf = [Value::NIL; 8];
                            buf[..argc as usize].copy_from_slice(&stack[start..]);
                            stack.truncate(start);
                            let mut env = LexicalEnv::new();
                            let sym_val = Value::from_symbol_raw(sym.0);
                            let res = bc_stash_call!(self.apply_function(
                                sym_val,
                                &buf[..argc as usize],
                                &mut env
                            ));
                            stack.push(res);
                        } else {
                            let call_args: Vec<Value> = stack.drain(start..).collect();
                            let mut env = LexicalEnv::new();
                            let sym_val = Value::from_symbol_raw(sym.0);
                            let res = bc_stash_call!(self.apply_function(
                                sym_val,
                                &call_args,
                                &mut env
                            ));
                            stack.push(res);
                        }
                    }
                }
                Op::RaiseTypeError => {
                    let val = stack.pop().unwrap_or(Value::NIL);
                    return Err(self.make_error(
                        "TYPE-ERROR",
                        &format!("{} fell through ECASE expression", self.heap.prin1(val)),
                        val,
                    ));
                }
                Op::Aref => {
                    self.clear_stale_mv();
                    let idx_val = stack.pop().unwrap_or(Value::NIL);
                    let arr = stack.pop().unwrap_or(Value::NIL);
                    let val = self.read_array_elem(arr, idx_val, idx_val)?;
                    stack.push(val);
                }
                Op::Nth => {
                    self.clear_stale_mv();
                    let list = stack.pop().unwrap_or(Value::NIL);
                    let n_val = stack.pop().unwrap_or(Value::NIL);
                    let val = self.list_nth(n_val, list)?;
                    stack.push(val);
                }
                Op::Last1 => {
                    self.clear_stale_mv();
                    let list = stack.pop().unwrap_or(Value::NIL);
                    stack.push(self.list_last1(list));
                }
                Op::Assoc => {
                    self.clear_stale_mv();
                    let alist = stack.pop().unwrap_or(Value::NIL);
                    let key = stack.pop().unwrap_or(Value::NIL);
                    let val = self.assoc_fast(key, alist)?;
                    stack.push(val);
                }
                Op::RassocEqP => {
                    self.clear_stale_mv();
                    let alist = stack.pop().unwrap_or(Value::NIL);
                    let key = stack.pop().unwrap_or(Value::NIL);
                    let val = self.rassoc_eq_p_fast(key, alist)?;
                    stack.push(val);
                }
                Op::Member2 => {
                    self.clear_stale_mv();
                    let list = stack.pop().unwrap_or(Value::NIL);
                    let item = stack.pop().unwrap_or(Value::NIL);
                    let val = self.member2_fast(item, list)?;
                    stack.push(val);
                }
                Op::Max2 | Op::Min2 => {
                    self.clear_stale_mv();
                    let b = stack.pop().unwrap_or(Value::NIL);
                    let a = stack.pop().unwrap_or(Value::NIL);
                    let cmp = if matches!(op, Op::Max2) {
                        CmpKind::Gt
                    } else {
                        CmpKind::Lt
                    };
                    stack.push(if self.bc_cmp(a, b, cmp)? { a } else { b });
                }
                Op::Length => {
                    self.clear_stale_mv();
                    let seq = stack.pop().unwrap_or(Value::NIL);
                    let val = self.seq_length(seq)?;
                    stack.push(val);
                }
                Op::Schar => {
                    self.clear_stale_mv();
                    let idx_val = stack.pop().unwrap_or(Value::NIL);
                    let str_val = stack.pop().unwrap_or(Value::NIL);
                    if !self.heap.is_str(str_val) {
                        return Err(self.make_error("TYPE-ERROR", "Expected STRING", str_val));
                    }
                    let idx = idx_val.as_fixnum().filter(|&n| n >= 0).ok_or_else(|| {
                        self.make_error("TYPE-ERROR", "Expected non-negative index", idx_val)
                    })? as usize;
                    let ch = self
                        .heap
                        .get_char_at(str_val, idx)
                        .map_err(|m| self.make_error("INDEX-ERROR", &m, idx_val))?;
                    stack.push(Value::from_char(ch));
                }
                Op::CharCode => {
                    self.clear_stale_mv();
                    let v = stack.pop().unwrap_or(Value::NIL);
                    let c = v.as_char().unwrap_or('\0') as i64;
                    stack.push(Value::from_fixnum(c));
                }
                Op::CodeChar => {
                    self.clear_stale_mv();
                    let v = stack.pop().unwrap_or(Value::NIL);
                    let code = v.as_fixnum().unwrap_or(0) as u32;
                    stack.push(char::from_u32(code).map_or(Value::NIL, Value::from_char));
                }
                Op::CharEq2 => {
                    self.clear_stale_mv();
                    let b = stack.pop().unwrap_or(Value::NIL);
                    let a = stack.pop().unwrap_or(Value::NIL);
                    stack.push(match (a.as_char(), b.as_char()) {
                        (Some(ca), Some(cb)) if ca == cb => Value::T,
                        (Some(_), Some(_)) => Value::NIL,
                        _ => {
                            let bad = if a.as_char().is_none() { a } else { b };
                            return Err(self.make_error("TYPE-ERROR", "Expected CHARACTER", bad));
                        }
                    });
                }
                Op::StrEq2 => {
                    self.clear_stale_mv();
                    let b = stack.pop().unwrap_or(Value::NIL);
                    let a = stack.pop().unwrap_or(Value::NIL);
                    let out = if let (Some(_), Some(_)) =
                        (a.as_short_str_bytes(), b.as_short_str_bytes())
                    {
                        if a == b { Value::T } else { Value::NIL }
                    } else {
                        crate::ansi_symbols::string_eq_values(self, a, b)?
                    };
                    stack.push(out);
                }
                Op::CharCase { up } => {
                    self.clear_stale_mv();
                    let v = stack.pop().unwrap_or(Value::NIL);
                    let c = v
                        .as_char()
                        .ok_or_else(|| self.make_error("TYPE-ERROR", "Expected CHARACTER", v))?;
                    let out = if up {
                        c.to_ascii_uppercase()
                    } else {
                        c.to_ascii_lowercase()
                    };
                    stack.push(Value::from_char(out));
                }
                Op::CharPred(pred) => {
                    self.clear_stale_mv();
                    let v = stack.pop().unwrap_or(Value::NIL);
                    let c = v
                        .as_char()
                        .ok_or_else(|| self.make_error("TYPE-ERROR", "Expected CHARACTER", v))?;
                    let out = match pred {
                        rucl_jit::CharPredKind::Digit => c
                            .to_digit(10)
                            .map_or(Value::NIL, |d| Value::from_fixnum(i64::from(d))),
                        rucl_jit::CharPredKind::Alpha => {
                            if c.is_alphabetic() { Value::T } else { Value::NIL }
                        }
                        rucl_jit::CharPredKind::Alphanumeric => {
                            if c.is_alphanumeric() { Value::T } else { Value::NIL }
                        }
                    };
                    stack.push(out);
                }
                Op::Position2 => {
                    self.clear_stale_mv();
                    let seq = stack.pop().unwrap_or(Value::NIL);
                    let item = stack.pop().unwrap_or(Value::NIL);
                    stack.push(bc_try_call!(self.fast_position2(item, seq)));
                }
                Op::FillPointer => {
                    self.clear_stale_mv();
                    let arr = stack.pop().unwrap_or(Value::NIL);
                    let fp = self.heap.vector_fill_pointer(arr).ok_or_else(|| {
                        self.make_error("TYPE-ERROR", "Vector does not have a fill pointer", arr)
                    })?;
                    stack.push(Value::from_fixnum(fp as i64));
                }
                Op::VectorPush2 => {
                    self.clear_stale_mv();
                    let arr = stack.pop().unwrap_or(Value::NIL);
                    let elt = stack.pop().unwrap_or(Value::NIL);
                    match self.heap.vector_push(elt, arr, None) {
                        Ok(Some(idx)) => stack.push(Value::from_fixnum(idx as i64)),
                        Ok(None) => stack.push(Value::NIL),
                        Err(m) => return Err(self.make_error("TYPE-ERROR", &m, arr)),
                    }
                }
                Op::VectorPushExtend(has_ext) => {
                    self.clear_stale_mv();
                    let ext_val = if has_ext {
                        Some(stack.pop().unwrap_or(Value::NIL))
                    } else {
                        None
                    };
                    let arr = stack.pop().unwrap_or(Value::NIL);
                    let elt = stack.pop().unwrap_or(Value::NIL);
                    stack.push(bc_try_call!(
                        self.fast_vector_push_extend(elt, arr, ext_val)
                    ));
                }
                Op::Gethash(has_default) => {
                    let default_val = if has_default {
                        stack.pop().unwrap_or(Value::NIL)
                    } else {
                        Value::NIL
                    };
                    let ht = stack.pop().unwrap_or(Value::NIL);
                    let key = stack.pop().unwrap_or(Value::NIL);
                    stack.push(bc_try_call!(self.fast_gethash(key, ht, default_val)));
                }
                Op::Values(argc) => {
                    let start = stack.len().saturating_sub(argc as usize);
                    self.multiple_values.clear();
                    self.multiple_values.extend_from_slice(&stack[start..]);
                    let res = stack.get(start).copied().unwrap_or(Value::NIL);
                    stack.truncate(start);
                    stack.push(res);
                }
                Op::ConcatStr(argc) => {
                    self.clear_stale_mv();
                    let start = stack.len().saturating_sub(argc as usize);
                    let res = bc_try_call!(crate::concat_str_values(self, &stack[start..]));
                    stack.truncate(start);
                    stack.push(res);
                }
                Op::Subseq(has_end) => {
                    self.clear_stale_mv();
                    let end = if has_end { stack.pop() } else { None };
                    let start = stack.pop().unwrap_or(Value::NIL);
                    let seq = stack.pop().unwrap_or(Value::NIL);
                    let res = bc_try_call!(self.subseq_value(seq, start, end));
                    stack.push(res);
                }
                Op::Nreverse => {
                    self.clear_stale_mv();
                    let seq = stack.pop().unwrap_or(Value::NIL);
                    let res = bc_try_call!(self.nreverse_value(seq));
                    stack.push(res);
                }
                Op::Reverse => {
                    self.clear_stale_mv();
                    let seq = stack.pop().unwrap_or(Value::NIL);
                    let res = bc_try_call!(self.reverse_value(seq));
                    stack.push(res);
                }
                Op::CopyList => {
                    self.clear_stale_mv();
                    let list = stack.pop().unwrap_or(Value::NIL);
                    let res = self.copy_list_value(list);
                    stack.push(res);
                }
                Op::Ash => {
                    self.clear_stale_mv();
                    let vb = stack.pop().unwrap_or(Value::NIL);
                    let va = stack.pop().unwrap_or(Value::NIL);
                    if let (Some(a), Some(shift)) = (va.as_fixnum(), vb.as_fixnum()) {
                        if shift <= 0 {
                            let s = (-shift) as u64;
                            let r = if s >= 64 {
                                if a < 0 { -1 } else { 0 }
                            } else {
                                a >> (s as u32)
                            };
                            stack.push(Value::from_fixnum(r));
                        } else if shift < 62 {
                            let shifted = (a as i128) << (shift as u32);
                            if (Value::MOST_NEGATIVE_FIXNUM as i128
                                ..=Value::MOST_POSITIVE_FIXNUM as i128)
                                .contains(&shifted)
                            {
                                stack.push(Value::from_fixnum(shifted as i64));
                            } else {
                                let res = BigInt::from_i64(a).shl_bits(shift as u32);
                                stack.push(self.heap.alloc_bigint(res));
                            }
                        } else {
                            let bits = u32::try_from(shift).map_err(|_| {
                                self.make_error("ARITHMETIC-ERROR", "ASH shift count too large", vb)
                            })?;
                            let res = BigInt::from_i64(a).shl_bits(bits);
                            stack.push(self.heap.alloc_bigint(res));
                        }
                    } else {
                        let n = self.heap.get_bigint(va).ok_or_else(|| {
                            self.make_error("TYPE-ERROR", "ASH expects INTEGER", va)
                        })?;
                        let shift = self.heap.get_int(vb).ok_or_else(|| {
                            self.make_error("TYPE-ERROR", "ASH shift expects INTEGER", vb)
                        })?;
                        let res = if shift >= 0 {
                            let bits = u32::try_from(shift).map_err(|_| {
                                self.make_error("ARITHMETIC-ERROR", "ASH shift count too large", vb)
                            })?;
                            n.shl_bits(bits)
                        } else {
                            let bits = u32::try_from(-shift).unwrap_or(u32::MAX);
                            n.shr_bits(bits)
                        };
                        stack.push(self.heap.alloc_bigint(res));
                    }
                }
                Op::Logand2 => {
                    self.clear_stale_mv();
                    let vb = stack.pop().unwrap_or(Value::NIL);
                    let va = stack.pop().unwrap_or(Value::NIL);
                    if let (Some(a), Some(b)) = (va.as_fixnum(), vb.as_fixnum()) {
                        stack.push(Value::from_fixnum(a & b));
                    } else {
                        let a = self.heap.get_bigint(va).ok_or_else(|| {
                            self.make_error("TYPE-ERROR", "LOGAND expects INTEGER", va)
                        })?;
                        let b = self.heap.get_bigint(vb).ok_or_else(|| {
                            self.make_error("TYPE-ERROR", "LOGAND expects INTEGER", vb)
                        })?;
                        stack.push(self.heap.alloc_bigint(a.bitand(&b)));
                    }
                }
                Op::Logior2 => {
                    self.clear_stale_mv();
                    let vb = stack.pop().unwrap_or(Value::NIL);
                    let va = stack.pop().unwrap_or(Value::NIL);
                    if let (Some(a), Some(b)) = (va.as_fixnum(), vb.as_fixnum()) {
                        stack.push(Value::from_fixnum(a | b));
                    } else {
                        let a = self.heap.get_bigint(va).ok_or_else(|| {
                            self.make_error("TYPE-ERROR", "LOGIOR expects INTEGER", va)
                        })?;
                        let b = self.heap.get_bigint(vb).ok_or_else(|| {
                            self.make_error("TYPE-ERROR", "LOGIOR expects INTEGER", vb)
                        })?;
                        stack.push(self.heap.alloc_bigint(a.bitor(&b)));
                    }
                }
                Op::Logxor2 => {
                    self.clear_stale_mv();
                    let vb = stack.pop().unwrap_or(Value::NIL);
                    let va = stack.pop().unwrap_or(Value::NIL);
                    if let (Some(a), Some(b)) = (va.as_fixnum(), vb.as_fixnum()) {
                        stack.push(Value::from_fixnum(a ^ b));
                    } else {
                        let a = self.heap.get_bigint(va).ok_or_else(|| {
                            self.make_error("TYPE-ERROR", "LOGXOR expects INTEGER", va)
                        })?;
                        let b = self.heap.get_bigint(vb).ok_or_else(|| {
                            self.make_error("TYPE-ERROR", "LOGXOR expects INTEGER", vb)
                        })?;
                        stack.push(self.heap.alloc_bigint(a.bitxor(&b)));
                    }
                }
                Op::Logbitp => {
                    self.clear_stale_mv();
                    let int_val = stack.pop().unwrap_or(Value::NIL);
                    let idx_val = stack.pop().unwrap_or(Value::NIL);
                    let val = self.logbitp_fast(idx_val, int_val)?;
                    stack.push(val);
                }
                Op::Mod2 => {
                    self.clear_stale_mv();
                    let vb = stack.pop().unwrap_or(Value::NIL);
                    let va = stack.pop().unwrap_or(Value::NIL);
                    if let (Some(a), Some(b)) = (va.as_fixnum(), vb.as_fixnum())
                        && b != 0
                        && !(a == i64::MIN && b == -1)
                    {
                        let rem = a % b;
                        let m = if rem != 0 && ((rem < 0) != (b < 0)) {
                            rem + b
                        } else {
                            rem
                        };
                        stack.push(Value::from_fixnum(m));
                    } else {
                        let (_, rv) = crate::real_div_rem::<0>(self, va, vb)?;
                        stack.push(rv);
                    }
                }
                Op::Rem2 => {
                    self.clear_stale_mv();
                    let vb = stack.pop().unwrap_or(Value::NIL);
                    let va = stack.pop().unwrap_or(Value::NIL);
                    if let (Some(a), Some(b)) = (va.as_fixnum(), vb.as_fixnum())
                        && b != 0
                        && !(a == i64::MIN && b == -1)
                    {
                        stack.push(Value::from_fixnum(a % b));
                    } else {
                        let (_, rv) = crate::real_div_rem::<1>(self, va, vb)?;
                        stack.push(rv);
                    }
                }
                Op::Truncate2 => {
                    let vb = stack.pop().unwrap_or(Value::NIL);
                    let va = stack.pop().unwrap_or(Value::NIL);
                    let (qv, rv) = crate::real_div_rem::<1>(self, va, vb)?;
                    self.multiple_values.clear();
                    self.multiple_values.extend_from_slice(&[qv, rv]);
                    stack.push(qv);
                }
                Op::Floor2 => {
                    let vb = stack.pop().unwrap_or(Value::NIL);
                    let va = stack.pop().unwrap_or(Value::NIL);
                    let (qv, rv) = crate::real_div_rem::<0>(self, va, vb)?;
                    self.multiple_values.clear();
                    self.multiple_values.extend_from_slice(&[qv, rv]);
                    stack.push(qv);
                }
                Op::Abs => {
                    self.clear_stale_mv();
                    let v = stack.pop().unwrap_or(Value::NIL);
                    let res = self.eval_abs(v)?;
                    stack.push(res);
                }
                Op::Atom => {
                    self.clear_stale_mv();
                    let v = stack.pop().unwrap_or(Value::NIL);
                    stack.push(if !v.is_cons() { Value::T } else { Value::NIL });
                }
                Op::Symbolp => {
                    self.clear_stale_mv();
                    let v = stack.pop().unwrap_or(Value::NIL);
                    stack.push(if v.is_symbol() { Value::T } else { Value::NIL });
                }
                Op::Integerp => {
                    self.clear_stale_mv();
                    let v = stack.pop().unwrap_or(Value::NIL);
                    stack.push(if v.is_fixnum() || self.heap.get_bigint(v).is_some() {
                        Value::T
                    } else {
                        Value::NIL
                    });
                }
                Op::Zerop => {
                    self.clear_stale_mv();
                    let v = stack.pop().unwrap_or(Value::NIL);
                    let is_z = if let Some(n) = v.as_fixnum() {
                        n == 0
                    } else {
                        self.num_partial_cmp(v, Value::from_fixnum(0))?
                            == Some(std::cmp::Ordering::Equal)
                    };
                    stack.push(if is_z { Value::T } else { Value::NIL });
                }
                Op::Minusp => {
                    self.clear_stale_mv();
                    let v = stack.pop().unwrap_or(Value::NIL);
                    let is_m = if let Some(n) = v.as_fixnum() {
                        n < 0
                    } else {
                        self.num_partial_cmp(v, Value::from_fixnum(0))?
                            == Some(std::cmp::Ordering::Less)
                    };
                    stack.push(if is_m { Value::T } else { Value::NIL });
                }
                Op::Plusp => {
                    self.clear_stale_mv();
                    let v = stack.pop().unwrap_or(Value::NIL);
                    let is_p = if let Some(n) = v.as_fixnum() {
                        n > 0
                    } else {
                        self.num_partial_cmp(v, Value::from_fixnum(0))?
                            == Some(std::cmp::Ordering::Greater)
                    };
                    stack.push(if is_p { Value::T } else { Value::NIL });
                }
                Op::SetCar => {
                    let new_val = stack.pop().unwrap_or(Value::NIL);
                    let target = stack.pop().unwrap_or(Value::NIL);
                    let Some(cid) = target.as_cons() else {
                        return Err(self.make_error("TYPE-ERROR", "SETF CAR expects CONS", target));
                    };
                    let old_val = self.heap.conses.car(cid);
                    self.heap.conses.set_car(cid, new_val);
                    if (self.debug_flags & crate::DEBUG_FLAG_RECORD) != 0 {
                        self.record_heap_write(format!("CONS#{}.CAR", cid.index), old_val, new_val)?;
                    }
                    stack.push(new_val);
                }
                Op::SetCdr => {
                    let new_val = stack.pop().unwrap_or(Value::NIL);
                    let target = stack.pop().unwrap_or(Value::NIL);
                    let Some(cid) = target.as_cons() else {
                        return Err(self.make_error("TYPE-ERROR", "SETF CDR expects CONS", target));
                    };
                    let old_val = self.heap.conses.cdr(cid);
                    self.heap.conses.set_cdr(cid, new_val);
                    if (self.debug_flags & crate::DEBUG_FLAG_RECORD) != 0 {
                        self.record_heap_write(format!("CONS#{}.CDR", cid.index), old_val, new_val)?;
                    }
                    stack.push(new_val);
                }
                Op::SetElem(kind) => {
                    self.clear_stale_mv();
                    let new_val = stack.pop().unwrap_or(Value::NIL);
                    let idx_val = stack.pop().unwrap_or(Value::NIL);
                    let seq = stack.pop().unwrap_or(Value::NIL);
                    let res = self.write_elem_place(seq, idx_val, new_val, kind, idx_val)?;
                    stack.push(res);
                }
                Op::SetGethash => {
                    let new_val = stack.pop().unwrap_or(Value::NIL);
                    let ht = stack.pop().unwrap_or(Value::NIL);
                    let key = stack.pop().unwrap_or(Value::NIL);
                    let Some(ht_id) = self.heap.hash_table_id(ht) else {
                        return Err(self.make_error("TYPE-ERROR", "Expected HASH-TABLE", ht));
                    };
                    let rec = (self.debug_flags & crate::DEBUG_FLAG_RECORD) != 0;
                    let old_val = if rec {
                        self.heap.hash_table_get(ht_id, key).unwrap_or(Value::UNBOUND)
                    } else {
                        Value::UNBOUND
                    };
                    self.heap.hash_table_set(ht_id, key, new_val);
                    if rec {
                        let target = format!("HASH[{}]", self.heap.prin1(key));
                        self.record_heap_write(target, old_val, new_val)?;
                    }
                    stack.push(new_val);
                }
                Op::SlotSet(slot_sym) => {
                    let new_val = stack.pop().unwrap_or(Value::NIL);
                    let inst = stack.pop().unwrap_or(Value::NIL);
                    self.write_instance_slot(inst, slot_sym, new_val, new_val)?;
                    stack.push(new_val);
                }
                Op::InstanceSlotGet(slot_idx) => {
                    let inst = stack.pop().unwrap_or(Value::NIL);
                    let val = self
                        .heap
                        .instance_slot(inst, slot_idx as usize)
                        .unwrap_or(Value::NIL);
                    stack.push(val);
                }
                Op::InstanceSlotSet {
                    cid,
                    slot_idx,
                    slot_sym,
                } => {
                    let new_val = stack.pop().unwrap_or(Value::NIL);
                    let inst = stack.pop().unwrap_or(Value::NIL);
                    if self.changed_instance_classes.is_empty()
                        && (self.debug_flags & crate::DEBUG_FLAG_RECORD) == 0
                        && let Some((actual_cid, inst_idx)) = inst.as_instance()
                        && actual_cid.0 == cid
                        && self
                            .classes
                            .get(actual_cid.0 as usize)
                            .is_none_or(|meta| {
                                meta.slot_class_owner
                                    .get(slot_idx as usize)
                                    .copied()
                                    .flatten()
                                    .is_none()
                                    && !meta
                                        .read_only_slots
                                        .get(slot_idx as usize)
                                        .copied()
                                        .unwrap_or(false)
                            })
                        && let Some(slots) = self.heap.instances.get_mut(inst_idx as usize)
                        && let Some(slot) = slots.get_mut(slot_idx as usize)
                    {
                        *slot = new_val;
                    } else {
                        self.write_instance_slot(inst, slot_sym, new_val, new_val)?;
                    }
                    stack.push(new_val);
                }
                Op::InstanceOfP(expected_cid) => {
                    let val = stack.pop().unwrap_or(Value::NIL);
                    let matched = self.instance_class_and_idx(val).is_some_and(|(cid, _)| {
                        cid.0 == expected_cid
                            || self.classes.get(cid.0 as usize).is_some_and(|meta| {
                                meta.cpl.contains(&rucl_core::ClassId(expected_cid))
                            })
                    });
                    stack.push(if matched { Value::T } else { Value::NIL });
                }
                Op::CallSetfFn { sym, argc } => {
                    let total = argc as usize + 1;
                    let start = stack.len() - total;
                    let Some(&fn_val) = self.setf_functions.get(&sym) else {
                        return Err(self.make_error(
                            "UNDEFINED-FUNCTION",
                            &format!("Undefined (SETF {}) function", self.heap.symbols.name(sym)),
                            Value::from_symbol_raw(sym.0),
                        ));
                    };
                    let call_args: Vec<Value> = stack.drain(start..).collect();
                    let mut env = LexicalEnv::new();
                    let res = bc_stash_call!(self.apply_setf_traced(sym, fn_val, &call_args, &mut env));
                    stack.push(res);
                }
                Op::CollectMV => {
                    let primary = stack.pop().unwrap_or(Value::NIL);
                    let list_val = if !self.multiple_values.is_empty() {
                        let mvs = std::mem::take(&mut self.multiple_values);
                        self.heap.list(&mvs)
                    } else if self.multiple_values_zero {
                        self.multiple_values_zero = false;
                        Value::NIL
                    } else {
                        self.heap.list(&[primary])
                    };
                    stack.push(list_val);
                }
                Op::NthValueConst(idx) => {
                    let primary = stack.pop().unwrap_or(Value::NIL);
                    let val = if !self.multiple_values.is_empty() {
                        let mvs = std::mem::take(&mut self.multiple_values);
                        mvs.get(idx as usize).copied().unwrap_or(Value::NIL)
                    } else if self.multiple_values_zero {
                        self.multiple_values_zero = false;
                        Value::NIL
                    } else if idx == 0 {
                        primary
                    } else {
                        Value::NIL
                    };
                    stack.push(val);
                }
                Op::TypepConst(type_const_idx) => {
                    self.clear_stale_mv();
                    let val = stack.pop().unwrap_or(Value::NIL);
                    let ty =
                        chunk_const(&self.bytecode_chunks, root_chunk, cur_slot, type_const_idx);
                    let matched = self.check_typep(val, ty)?;
                    stack.push(if matched { Value::T } else { Value::NIL });
                }
                Op::AssertFail(form_const_idx) => {
                    let expr =
                        chunk_const(&self.bytecode_chunks, root_chunk, cur_slot, form_const_idx);
                    let retry = bc_stash_call!(self.assert_signal_with_continue(expr, Err(expr)));
                    stack.push(if retry { Value::T } else { Value::NIL });
                }
                Op::SignalCondition(argc) => {
                    let start = stack.len() - argc as usize;
                    let datum_args: Vec<Value> = stack.drain(start..).collect();
                    let retry = bc_stash_call!(
                        self.assert_signal_with_continue(Value::NIL, Ok(&datum_args))
                    );
                    self.clear_stale_mv();
                    stack.push(if retry { Value::T } else { Value::NIL });
                }
                Op::BindDynamic(sym) => {
                    let val = stack.pop().unwrap_or(Value::NIL);
                    let old_val = self.heap.symbols.val(sym);
                    dyn_saves.push((sym, old_val, frames.len()));
                    self.heap.symbols.set_val(sym, val);
                }
                Op::UnbindDynamic(n) => {
                    for _ in 0..n {
                        if let Some((sym, old_val, _)) = dyn_saves.pop() {
                            self.heap.symbols.set_val(sym, old_val);
                        }
                    }
                }
                Op::ReturnFromNonLocal(sym) => {
                    let val = stack.pop().unwrap_or(Value::NIL);
                    if !self.unwind_block_exit(
                        sym,
                        val,
                        root_chunk,
                        cur_slot_ref,
                        cur_closure_ref,
                        frame_base_ref,
                        pc_ref,
                        stack,
                        frames,
                        dyn_saves,
                    ) {
                        return Err(ControlSignal::ReturnFrom {
                            name: sym,
                            value: val,
                        });
                    }
                }
                Op::GetSetfFn(sym) => {
                    self.clear_stale_mv();
                    let Some(&fn_val) = self.setf_functions.get(&sym) else {
                        return Err(self.make_error(
                            "UNDEFINED-FUNCTION",
                            &format!(
                                "The function (SETF {}) is undefined.",
                                self.heap.symbols.name(sym)
                            ),
                            Value::from_symbol_raw(sym.0),
                        ));
                    };
                    stack.push(fn_val);
                }
                Op::PushMV => {
                    let primary = stack.pop().unwrap_or(Value::NIL);
                    let mv_list = if self.multiple_values_zero {
                        self.multiple_values_zero = false;
                        Value::T
                    } else if self.multiple_values.is_empty() {
                        Value::NIL
                    } else {
                        let mvs = std::mem::take(&mut self.multiple_values);
                        self.heap.list(&mvs)
                    };
                    stack.push(mv_list);
                    stack.push(primary);
                }
                Op::PopMV => {
                    let primary = stack.pop().unwrap_or(Value::NIL);
                    let mv_list = stack.pop().unwrap_or(Value::NIL);
                    if mv_list == Value::T {
                        self.multiple_values.clear();
                        self.multiple_values_zero = true;
                    } else if mv_list.is_nil() {
                        self.multiple_values.clear();
                        self.multiple_values_zero = false;
                    } else {
                        self.multiple_values = self.heap.list_to_vec(mv_list).unwrap_or_default();
                        self.multiple_values_zero = false;
                    }
                    stack.push(primary);
                }
                Op::ApplyCollectedMV(n_forms) => {
                    let n = n_forms as usize;
                    let fn_pos = stack.len() - n - 1;
                    let raw_fn = stack[fn_pos];
                    let fn_val = if raw_fn.is_symbol() {
                        self.resolve_callable(raw_fn)?
                    } else {
                        raw_fn
                    };
                    let mut all_args = Vec::new();
                    for &mv_list in &stack[fn_pos + 1..] {
                        if let Ok(mut part) = self.heap.list_to_vec(mv_list) {
                            all_args.append(&mut part);
                        }
                    }
                    stack.truncate(fn_pos);
                    let mut env = LexicalEnv::new();
                    let res = bc_stash_call!(self.apply_function(fn_val, &all_args, &mut env));
                    stack.push(res);
                }
                Op::SetSlotDynamic => {
                    let new_val = stack.pop().unwrap_or(Value::NIL);
                    let slot_val = stack.pop().unwrap_or(Value::NIL);
                    let inst = stack.pop().unwrap_or(Value::NIL);
                    let slot_sym = SymbolId(slot_val.as_symbol_raw().unwrap_or(0));
                    bc_try_call!(self.write_instance_slot(inst, slot_sym, new_val, slot_val));
                    stack.push(new_val);
                }
                Op::SetSubseq(has_end) => {
                    let new_val = stack.pop().unwrap_or(Value::NIL);
                    let end_val = if has_end {
                        stack.pop().unwrap_or(Value::NIL)
                    } else {
                        Value::NIL
                    };
                    let start_val = stack.pop().unwrap_or(Value::NIL);
                    let seq = stack.pop().unwrap_or(Value::NIL);
                    let updated_opt = bc_try_call!(
                        self.write_subseq_place(seq, start_val, end_val, new_val, seq)
                    );
                    stack.push(new_val);
                    stack.push(updated_opt.unwrap_or(Value::NIL));
                }
                Op::SetFillPointer => {
                    let fp_val = stack.pop().unwrap_or(Value::NIL);
                    let arr = stack.pop().unwrap_or(Value::NIL);
                    let fp = fp_val.as_fixnum().filter(|&n| n >= 0).ok_or_else(|| {
                        self.make_error(
                            "TYPE-ERROR",
                            "FILL-POINTER must be a non-negative integer",
                            fp_val,
                        )
                    })? as usize;
                    self.heap
                        .set_vector_fill_pointer(arr, fp)
                        .map_err(|m| self.make_error("TYPE-ERROR", &m, arr))?;
                    stack.push(fp_val);
                }
                Op::SetSymbolValue => {
                    let new_val = stack.pop().unwrap_or(Value::NIL);
                    let sym_val = stack.pop().unwrap_or(Value::NIL);
                    let Some(sr) = sym_val.as_symbol_raw() else {
                        return Err(self.make_error("TYPE-ERROR", "Expected SYMBOL", sym_val));
                    };
                    let sym = SymbolId(sr);
                    let old_val = self.heap.symbols.val(sym);
                    self.heap.symbols.set_val(sym, new_val);
                    if (self.debug_flags & crate::DEBUG_FLAG_RECORD) != 0 {
                        let name = self.symbol_display_name(sym);
                        self.record_var_write(name, old_val, new_val)?;
                    }
                    stack.push(new_val);
                }
                Op::TrimLocals(keep) => {
                    let top_val = stack.pop().unwrap_or(Value::NIL);
                    stack.truncate(frame_base + keep as usize);
                    stack.push(top_val);
                }
                Op::Truncate(keep) => {
                    stack.truncate(frame_base + keep as usize);
                }
                Op::Return => {
                    let cur_depth = frames.len();
                    while dyn_saves.last().is_some_and(|e| e.2 >= cur_depth) {
                        let (sym, old_val, _) = dyn_saves.pop().unwrap();
                        self.heap.symbols.set_val(sym, old_val);
                    }
                    let ret_val = stack.pop().unwrap_or(Value::NIL);
                    stack.truncate(frame_base);
                    if let Some((ret_slot, ret_pc, caller_base, caller_closure)) = frames.pop() {
                        stack.push(ret_val);
                        *cur_slot_ref = ret_slot;
                        *cur_closure_ref = caller_closure;
                        *pc_ref = ret_pc;
                        *frame_base_ref = caller_base;
                        if self.debug_flags != 0
                            && let Some((fid, fargs)) = dbg_frames.pop()
                        {
                            *cur_frame_id_ref = fid;
                            *cur_args_ref = fargs;
                        }
                    } else {
                        return Ok(ret_val);
                    }
                }
            }
        }
    }

    /// Compile an interpreted `Closure` (at `closures[c_idx]`) into a Tier-1 `BytecodeChunk`.
    /// Returns `Some(bc_idx)` if compilation succeeded.
    pub fn compile_closure_idx(&mut self, c_idx: usize) -> Result<Option<u32>, ControlSignal> {
        let closure = self.closures[c_idx].clone();
        if let Some(existing) = closure.compiled_bc {
            return Ok(Some(existing));
        }
        if closure.env.has_funcs_or_symbol_macros()
            || !closure.upval_cells.is_empty()
            || Self::body_has_optimize_safety_static(&self.heap, &closure.body)
        {
            return Ok(None);
        }
        let mut seeded_syms: Vec<SymbolId> = Vec::new();
        let mut seeded_cids: Vec<u32> = Vec::new();
        for &(sym, ref rc) in closure.env.var_entries().iter().rev() {
            if seeded_syms.contains(&sym)
                || self.heap.symbols.get(sym).is_special
                || closure.env.is_locally_special(sym)
            {
                continue;
            }
            let ptr = Rc::as_ptr(rc) as usize;
            let cid = if let Some(&existing_cid) = self.rc_to_cell_id.get(&ptr) {
                self.lexical_cells[existing_cid as usize] = *rc.borrow();
                existing_cid
            } else {
                let new_cid = self.lexical_cells.len() as u32;
                self.lexical_cells.push(*rc.borrow());
                self.rc_to_cell_id.insert(ptr, new_cid);
                self.env_cell_bridges.insert(new_cid, Rc::clone(rc));
                new_cid
            };
            seeded_syms.push(sym);
            seeded_cids.push(cid);
        }
        let env_vars = closure.env.var_syms();
        let mut macro_env = closure.env.clone();
        let allow_self = closure.name.is_some_and(|fn_sym| {
            closure.upval_cells.is_empty()
                && closure.env.is_empty()
                && !matches!(
                    self.heap.symbols.get(fn_sym).function.as_function(),
                    Some((3, _))
                )
        });
        match self.compile_lambda_chunk(
            closure.name,
            &closure.params,
            &closure.body,
            &mut macro_env,
            None,
            &env_vars,
            &seeded_syms,
            allow_self,
        ) {
            Ok(compiled) => {
                let bc_idx = compiled.bc_idx;
                if let Some(&sp) = self.source_table.closure_spans.get(&(c_idx as u32))
                    && let Some(ref mut info) = self.bytecode_chunks[bc_idx as usize].debug_info
                {
                    info.source_span = Some(sp);
                }
                self.closures[c_idx].upval_cells = seeded_cids.into();
                self.closures[c_idx].compiled_bc = Some(bc_idx);
                if c_idx < self.jit_closure_bcs.len() {
                    self.jit_closure_bcs[c_idx] = bc_idx;
                }
                if c_idx < self.jit_closure_upval_meta.len() {
                    let off = self.jit_closure_upval_data.len() as u64;
                    let len = self.closures[c_idx].upval_cells.len() as u64;
                    self.jit_closure_upval_data
                        .extend_from_slice(&self.closures[c_idx].upval_cells);
                    self.jit_closure_upval_meta[c_idx] = (off << 32) | len;
                }
                if let Some(fn_sym) = closure.name
                    && closure.upval_cells.is_empty()
                    && closure.env.is_empty()
                    && self.heap.symbols.get(fn_sym).function
                        == Value::from_function(0, c_idx as u32)
                {
                    self.heap.symbols.get_mut(fn_sym).function = Value::from_function(2, bc_idx);
                }
                Ok(Some(bc_idx))
            }
            Err(ControlSignal::Condition(ref rep)) if rep.condition_type == "COMPILE-BAILOUT" => {
                Ok(None)
            }
            Err(other) => Err(other),
        }
    }

    /// Format a human- & agent-readable disassembly of a `BytecodeChunk`.
    pub fn disassemble_chunk(&self, chunk: &BytecodeChunk) -> String {
        use std::fmt::Write as _;
        let mut out = String::new();
        let title = chunk.name.map_or_else(
            || "ANONYMOUS-LAMBDA".to_string(),
            |s| self.heap.symbols.name(s).to_string(),
        );
        let _ = writeln!(
            out,
            "; Disassembly for {} (arity {}, {} ops)",
            title,
            chunk.arity,
            chunk.code.len()
        );
        for (pc, op) in chunk.code.iter().enumerate() {
            let _ = writeln!(out, "  {pc:04}: {op:?}");
        }
        for (idx, proto) in chunk.closure_protos.iter().enumerate() {
            let sub = &self.bytecode_chunks[proto.bc_idx as usize];
            let _ = writeln!(
                out,
                "\n--- closure proto #{idx} (bc #{}, jit={}) ---",
                proto.bc_idx,
                sub.jit_code.is_some()
            );
            out.push_str(&self.disassemble_chunk(sub));
        }
        out
    }

    #[inline(always)]
    fn bc_add(&mut self, a: Value, b: Value) -> Result<Value, ControlSignal> {
        self.clear_stale_mv();
        if let Some(fast) = a.add_fixnum_fast(b) {
            Ok(fast)
        } else {
            self.num_add(a, b)
        }
    }

    #[inline(always)]
    fn bc_sub(&mut self, a: Value, b: Value) -> Result<Value, ControlSignal> {
        self.clear_stale_mv();
        if let Some(fast) = a.sub_fixnum_fast(b) {
            Ok(fast)
        } else {
            self.num_sub(a, b)
        }
    }

    #[inline(always)]
    fn bc_cmp(&mut self, a: Value, b: Value, kind: CmpKind) -> Result<bool, ControlSignal> {
        self.clear_stale_mv();
        let ord_opt = if let (Some(fa), Some(fb)) = (a.as_fixnum(), b.as_fixnum()) {
            Some(fa.cmp(&fb))
        } else {
            self.num_partial_cmp(a, b)?
        };
        let Some(ord) = ord_opt else {
            return Ok(false);
        };
        Ok(match kind {
            CmpKind::Le => ord <= std::cmp::Ordering::Equal,
            CmpKind::Lt => ord < std::cmp::Ordering::Equal,
            CmpKind::Ge => ord >= std::cmp::Ordering::Equal,
            CmpKind::Gt => ord > std::cmp::Ordering::Equal,
        })
    }

    #[inline(always)]
    fn bc_jump_to(&mut self, target: u32, pc: &mut usize) -> Result<(), ControlSignal> {
        if (target as usize) < *pc && self.fuel_remaining.is_some() {
            self.tick_fuel(Value::NIL)?;
        }
        *pc = target as usize;
        Ok(())
    }
}

impl BytecodeChunk {
    /// Returns `true` if any instruction in this chunk forms a loop (backward branch or self-tail loop).
    #[must_use]
    pub fn has_backward_jump(&self) -> bool {
        self.code.iter().enumerate().any(|(pc, op)| {
            op.branch_target().is_some_and(|t| (t as usize) <= pc)
                || matches!(op, Op::TailCallSelf(_) | Op::CallSelf(_))
                || matches!(op, Op::CallGlobal { sym, .. } if self.allow_self_call && self.name == Some(*sym))
        })
    }
}

const fn is_inline_jit_const(_v: Value) -> bool {
    true
}

#[derive(Copy, Clone)]
struct JitChunkAbi {
    min_arity: u16,
    max_call_arity: u16,
    frame_param_slots: u16,
    needs_prep: bool,
    has_register_entry: bool,
    has_keys: bool,
}

fn jit_chunk_abi(chunk: &BytecodeChunk) -> Option<JitChunkAbi> {
    if let Some(ref spec) = chunk.param_spec {
        if !spec.has_rest && !spec.has_keys && spec.total_param_slots <= 8 {
            return Some(JitChunkAbi {
                min_arity: spec.min_arity,
                max_call_arity: spec.max_arity?,
                frame_param_slots: spec.total_param_slots,
                needs_prep: false,
                has_register_entry: true,
                has_keys: false,
            });
        }
        if !spec.has_rest && spec.has_keys && spec.total_param_slots <= 8 {
            return Some(JitChunkAbi {
                min_arity: spec.min_arity,
                max_call_arity: spec.max_arity.unwrap_or(u16::MAX),
                frame_param_slots: spec.total_param_slots,
                needs_prep: true,
                has_register_entry: true,
                has_keys: true,
            });
        }
        if spec.total_param_slots <= 64
            && !chunk
                .code
                .iter()
                .any(|op| matches!(op, Op::CallSelf(_) | Op::TailCallSelf(_)))
        {
            return Some(JitChunkAbi {
                min_arity: spec.total_param_slots,
                max_call_arity: spec.total_param_slots,
                frame_param_slots: spec.total_param_slots,
                needs_prep: true,
                has_register_entry: false,
                has_keys: spec.has_keys,
            });
        }
        None
    } else if chunk.arity <= 8 {
        Some(JitChunkAbi {
            min_arity: chunk.arity,
            max_call_arity: chunk.arity,
            frame_param_slots: chunk.arity,
            needs_prep: false,
            has_register_entry: true,
            has_keys: false,
        })
    } else if chunk.arity <= 64
        && !chunk
            .code
            .iter()
            .any(|op| matches!(op, Op::CallSelf(_) | Op::TailCallSelf(_)))
    {
        Some(JitChunkAbi {
            min_arity: chunk.arity,
            max_call_arity: chunk.arity,
            frame_param_slots: chunk.arity,
            needs_prep: true,
            has_register_entry: false,
            has_keys: false,
        })
    } else {
        None
    }
}

/// Direct register-ABI arity bounds (`!needs_prepared_entry`) for inlining.
fn jit_min_max_arity(chunk: &BytecodeChunk) -> Option<(u16, u16)> {
    let abi = jit_chunk_abi(chunk)?;
    (!abi.needs_prep).then_some((abi.min_arity, abi.max_call_arity))
}

fn map_simple_jit_op(chunk: &BytecodeChunk, op: Op) -> Option<JitOp> {
    let abi = jit_chunk_abi(chunk)?;
    let (min_a, max_a) = (abi.min_arity, abi.max_call_arity);
    let const_inline = |idx: u32| -> Option<Value> {
        let v = *chunk.consts.get(idx as usize)?;
        is_inline_jit_const(v).then_some(v)
    };
    Some(match op {
        Op::Const(idx) => JitOp::Const(const_inline(idx)?),
        Op::Nil => JitOp::Nil,
        Op::True => JitOp::True,
        Op::Dup => JitOp::Dup,
        Op::Pop => JitOp::Pop,
        Op::GetLocal(s) => JitOp::GetLocal(s),
        Op::SetLocal(s) => JitOp::SetLocal(s),
        Op::PopSetLocal(s) => JitOp::PopSetLocal(s),
        Op::Jump(t) => JitOp::Jump(t),
        Op::JumpIfNil(t) => JitOp::JumpIfNil(t),
        Op::JumpIfTruthy(t) => JitOp::JumpIfTruthy(t),
        Op::JumpIfBound { slot, target } => JitOp::JumpIfBound { slot, target },
        Op::Add2 => JitOp::Add2,
        Op::Sub2 => JitOp::Sub2,
        Op::Mul2 => JitOp::Mul2,
        Op::Div2 => JitOp::Div2,
        Op::NumEq2 => JitOp::Cmp2(JitCmp::NumEq),
        Op::Lt2 => JitOp::Cmp2(JitCmp::Lt),
        Op::Gt2 => JitOp::Cmp2(JitCmp::Gt),
        Op::Le2 => JitOp::Cmp2(JitCmp::Le),
        Op::Ge2 => JitOp::Cmp2(JitCmp::Ge),
        Op::Eq2 => JitOp::Eq2,
        Op::Eql2 => JitOp::Eql2,
        Op::Not => JitOp::Not,
        Op::Cons => JitOp::Cons,
        Op::Car => JitOp::Car,
        Op::Cdr => JitOp::Cdr,
        Op::Cadr => JitOp::Cadr,
        Op::Caddr => JitOp::Caddr,
        Op::Consp => JitOp::Consp,
        Op::Listp => JitOp::Listp,
        Op::Schar => JitOp::Schar,
        Op::Aref => JitOp::Aref,
        Op::SetElem(k) => JitOp::SetElem(k),
        Op::Nth => JitOp::Nth,
        Op::Last1 => JitOp::Last1,
        Op::Assoc => JitOp::Assoc,
        Op::RassocEqP => JitOp::RassocEqP,
        Op::Member2 => JitOp::Member2,
        Op::Max2 => JitOp::Max2,
        Op::Min2 => JitOp::Min2,
        Op::Length => JitOp::Length,
        Op::CharCode => JitOp::CharCode,
        Op::CodeChar => JitOp::CodeChar,
        Op::CharEq2 => JitOp::CharEq2,
        Op::StrEq2 => JitOp::StrEq2,
        Op::CharCase { up } => JitOp::CharCase { up },
        Op::CharPred(pred) => JitOp::CharPred(pred),
        Op::Position2 => JitOp::Position2,
        Op::Ash => JitOp::Ash,
        Op::Logand2 => JitOp::Logand2,
        Op::Logior2 => JitOp::Logior2,
        Op::Logxor2 => JitOp::Logxor2,
        Op::Logbitp => JitOp::Logbitp,
        Op::Mod2 => JitOp::Mod2,
        Op::Rem2 => JitOp::Rem2,
        Op::Truncate2 => JitOp::Truncate2,
        Op::Floor2 => JitOp::Floor2,
        Op::Abs => JitOp::Abs,
        Op::Atom => JitOp::Atom,
        Op::Symbolp => JitOp::Symbolp,
        Op::Integerp => JitOp::Integerp,
        Op::Zerop => JitOp::Zerop,
        Op::Minusp => JitOp::Minusp,
        Op::Plusp => JitOp::Plusp,
        Op::AddLocalLocal { lhs, rhs } => JitOp::AddLocalLocal { lhs, rhs },
        Op::SubLocalLocal { lhs, rhs } => JitOp::SubLocalLocal { lhs, rhs },
        Op::AddLocalConst { slot, const_idx } => JitOp::AddLocalConst {
            slot,
            imm: const_inline(const_idx)?,
        },
        Op::SubLocalConst { slot, const_idx } => JitOp::SubLocalConst {
            slot,
            imm: const_inline(const_idx)?,
        },
        Op::AddAssignLocal { dst, rhs } => JitOp::AddAssignLocal { dst, rhs },
        Op::AddConstAssignLocal { dst, const_idx } => JitOp::AddConstAssignLocal {
            dst,
            imm: const_inline(const_idx)?,
        },
        Op::SubConstAssignLocal { dst, const_idx } => JitOp::SubConstAssignLocal {
            dst,
            imm: const_inline(const_idx)?,
        },
        Op::JumpIfNotLeLocal { lhs, rhs, target } => JitOp::JumpIfNotCmpLocal {
            cmp: JitCmp::Le,
            lhs,
            rhs,
            target,
        },
        Op::JumpIfNotLtLocal { lhs, rhs, target } => JitOp::JumpIfNotCmpLocal {
            cmp: JitCmp::Lt,
            lhs,
            rhs,
            target,
        },
        Op::JumpIfNotGeLocal { lhs, rhs, target } => JitOp::JumpIfNotCmpLocal {
            cmp: JitCmp::Ge,
            lhs,
            rhs,
            target,
        },
        Op::JumpIfNotGtLocal { lhs, rhs, target } => JitOp::JumpIfNotCmpLocal {
            cmp: JitCmp::Gt,
            lhs,
            rhs,
            target,
        },
        Op::JumpIfNotLeLocalConst {
            lhs,
            const_idx,
            target,
        } => JitOp::JumpIfNotCmpLocalConst {
            cmp: JitCmp::Le,
            lhs,
            imm: const_inline(const_idx)?,
            target,
        },
        Op::JumpIfNotLtLocalConst {
            lhs,
            const_idx,
            target,
        } => JitOp::JumpIfNotCmpLocalConst {
            cmp: JitCmp::Lt,
            lhs,
            imm: const_inline(const_idx)?,
            target,
        },
        Op::JumpIfNotGeLocalConst {
            lhs,
            const_idx,
            target,
        } => JitOp::JumpIfNotCmpLocalConst {
            cmp: JitCmp::Ge,
            lhs,
            imm: const_inline(const_idx)?,
            target,
        },
        Op::JumpIfNotGtLocalConst {
            lhs,
            const_idx,
            target,
        } => JitOp::JumpIfNotCmpLocalConst {
            cmp: JitCmp::Gt,
            lhs,
            imm: const_inline(const_idx)?,
            target,
        },
        Op::CallGlobal { sym, argc }
            if !abi.needs_prep
                && chunk.allow_self_call
                && chunk.name == Some(sym)
                && u16::from(argc) >= min_a
                && u16::from(argc) <= max_a =>
        {
            JitOp::CallSelf(argc)
        }
        Op::CallSelf(argc)
            if !abi.needs_prep && u16::from(argc) >= min_a && u16::from(argc) <= max_a =>
        {
            JitOp::CallSelf(argc)
        }
        Op::TailCallSelf(argc) => JitOp::TailCallSelf(argc),
        Op::TrimLocals(k) => JitOp::TrimLocals(k),
        Op::Truncate(k) => JitOp::Truncate(k),
        Op::Return => JitOp::Return,
        _ => return None,
    })
}

fn compute_chunk_depths(code: &[Op], arity: u16) -> Option<Vec<Option<u16>>> {
    if code.is_empty() || arity > 64 {
        return None;
    }
    let mut depths = vec![None; code.len()];
    let mut work = Vec::with_capacity(16);
    depths[0] = Some(arity);
    work.push((0_usize, arity));

    let visit =
        |target: usize, d: u16, depths: &mut [Option<u16>], work: &mut Vec<(usize, u16)>| {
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
        match code[pc] {
            Op::Const(_)
            | Op::Nil
            | Op::True
            | Op::Dup
            | Op::GetLocal(_)
            | Op::AddLocalLocal { .. }
            | Op::SubLocalLocal { .. }
            | Op::AddLocalConst { .. }
            | Op::SubLocalConst { .. }
            | Op::GetGlobal(_)
            | Op::GetGlobalFn(_)
            | Op::GetSetfFn(_)
            | Op::GetUpval(_)
            | Op::MakeClosure(_)
            | Op::AssertFail(_) => {
                visit(pc + 1, d + 1, &mut depths, &mut work)?;
            }
            Op::Pop | Op::PopSetLocal(_) | Op::BindDynamic(_) => {
                visit(pc + 1, d.checked_sub(1)?, &mut depths, &mut work)?;
            }
            Op::ClearMV | Op::UnbindDynamic(_) => {
                visit(pc + 1, d, &mut depths, &mut work)?;
            }
            Op::SetLocal(_)
            | Op::Not
            | Op::Car
            | Op::Cdr
            | Op::Cadr
            | Op::Caddr
            | Op::Consp
            | Op::Listp
            | Op::Atom
            | Op::Symbolp
            | Op::Integerp
            | Op::Abs
            | Op::CharCode
            | Op::CodeChar
            | Op::CharCase { .. }
            | Op::CharPred(_)
            | Op::Zerop
            | Op::Minusp
            | Op::Plusp
            | Op::AddAssignLocal { .. }
            | Op::AddConstAssignLocal { .. }
            | Op::SubConstAssignLocal { .. }
            | Op::SetGlobal(_)
            | Op::SetUpval(_)
            | Op::TypepConst(_)
            | Op::Last1
            | Op::Length
            | Op::FillPointer
            | Op::Nreverse
            | Op::Reverse
            | Op::CopyList
            | Op::InstanceSlotGet(_)
            | Op::InstanceOfP(_)
            | Op::CollectMV
            | Op::NthValueConst(_) => {
                if d == 0 {
                    return None;
                }
                visit(pc + 1, d, &mut depths, &mut work)?;
            }
            Op::Add2
            | Op::Sub2
            | Op::Mul2
            | Op::Div2
            | Op::Nth
            | Op::Assoc
            | Op::RassocEqP
            | Op::Member2
            | Op::Max2
            | Op::Min2
            | Op::Ash
            | Op::Logand2
            | Op::Logior2
            | Op::Logxor2
            | Op::Logbitp
            | Op::Mod2
            | Op::Rem2
            | Op::Truncate2
            | Op::Floor2
            | Op::CharEq2
            | Op::StrEq2
            | Op::Position2
            | Op::VectorPush2
            | Op::VectorPushExtend(false)
            | Op::Gethash(false)
            | Op::Subseq(false)
            | Op::NumEq2
            | Op::Lt2
            | Op::Gt2
            | Op::Le2
            | Op::Ge2
            | Op::Eq2
            | Op::Cons
            | Op::Eql2
            | Op::Aref
            | Op::Schar
            | Op::SetCar
            | Op::SetCdr
            | Op::SlotSet(_)
            | Op::InstanceSlotSet { .. }
            | Op::SetFillPointer
            | Op::SetSymbolValue
            | Op::PopMV => {
                if d < 2 {
                    return None;
                }
                visit(pc + 1, d - 1, &mut depths, &mut work)?;
            }
            Op::Jump(t) => visit(t as usize, d, &mut depths, &mut work)?,
            Op::JumpIfNil(t) | Op::JumpIfTruthy(t) => {
                let nd = d.checked_sub(1)?;
                visit(pc + 1, nd, &mut depths, &mut work)?;
                visit(t as usize, nd, &mut depths, &mut work)?;
            }
            Op::JumpIfBound { target, .. }
            | Op::JumpIfNotLeLocal { target, .. }
            | Op::JumpIfNotLtLocal { target, .. }
            | Op::JumpIfNotGeLocal { target, .. }
            | Op::JumpIfNotGtLocal { target, .. }
            | Op::JumpIfNotLeLocalConst { target, .. }
            | Op::JumpIfNotLtLocalConst { target, .. }
            | Op::JumpIfNotGeLocalConst { target, .. }
            | Op::JumpIfNotGtLocalConst { target, .. } => {
                visit(pc + 1, d, &mut depths, &mut work)?;
                visit(target as usize, d, &mut depths, &mut work)?;
            }
            Op::CallGlobal { argc, .. }
            | Op::CallSelf(argc)
            | Op::Values(argc)
            | Op::ConcatStr(argc) => {
                let nd = d.checked_sub(u16::from(argc))? + 1;
                visit(pc + 1, nd, &mut depths, &mut work)?;
            }
            Op::TailCallSelf(argc) | Op::SignalCondition(argc) => {
                if d < u16::from(argc) {
                    return None;
                }
            }
            Op::TrimLocals(k) => {
                if d < k + 1 {
                    return None;
                }
                visit(pc + 1, k + 1, &mut depths, &mut work)?;
            }
            Op::Truncate(k) => {
                if d < k {
                    return None;
                }
                visit(pc + 1, k, &mut depths, &mut work)?;
            }
            Op::Return | Op::RaiseTypeError | Op::ReturnFromNonLocal(_) => {
                if d == 0 {
                    return None;
                }
            }
            Op::BoxLocal(slot) => {
                if slot >= d {
                    return None;
                }
                visit(pc + 1, d, &mut depths, &mut work)?;
            }
            Op::GetCellLocal(slot) => {
                if slot >= d {
                    return None;
                }
                visit(pc + 1, d + 1, &mut depths, &mut work)?;
            }
            Op::SetCellLocal(slot) => {
                if slot >= d || d == 0 {
                    return None;
                }
                visit(pc + 1, d, &mut depths, &mut work)?;
            }
            Op::BindMultipleValues(n_vars) => {
                let nd = d.checked_sub(1)? + n_vars;
                visit(pc + 1, nd, &mut depths, &mut work)?;
            }
            Op::PushMV => {
                if d == 0 {
                    return None;
                }
                visit(pc + 1, d + 1, &mut depths, &mut work)?;
            }
            Op::SetElem(_)
            | Op::SetGethash
            | Op::SetSlotDynamic
            | Op::VectorPushExtend(true)
            | Op::Gethash(true)
            | Op::Subseq(true) => {
                if d < 3 {
                    return None;
                }
                visit(pc + 1, d - 2, &mut depths, &mut work)?;
            }
            Op::SetSubseq(has_end) => {
                let pops = if has_end { 4 } else { 3 };
                let nd = d.checked_sub(pops)? + 2;
                visit(pc + 1, nd, &mut depths, &mut work)?;
            }
            Op::CallIndirect(argc) | Op::CallSetfFn { argc, .. } | Op::ApplyCollectedMV(argc) => {
                let pops = u16::from(argc) + 1;
                let nd = d.checked_sub(pops)? + 1;
                visit(pc + 1, nd, &mut depths, &mut work)?;
            }
        }
    }
    Some(depths)
}

const fn relocate_jit_op_slots(op: JitOp, base: u16) -> JitOp {
    match op {
        JitOp::GetLocal(s) => JitOp::GetLocal(s + base),
        JitOp::SetLocal(s) => JitOp::SetLocal(s + base),
        JitOp::PopSetLocal(s) => JitOp::PopSetLocal(s + base),
        JitOp::AddLocalLocal { lhs, rhs } => JitOp::AddLocalLocal {
            lhs: lhs + base,
            rhs: rhs + base,
        },
        JitOp::SubLocalLocal { lhs, rhs } => JitOp::SubLocalLocal {
            lhs: lhs + base,
            rhs: rhs + base,
        },
        JitOp::AddLocalConst { slot, imm } => JitOp::AddLocalConst {
            slot: slot + base,
            imm,
        },
        JitOp::SubLocalConst { slot, imm } => JitOp::SubLocalConst {
            slot: slot + base,
            imm,
        },
        JitOp::AddAssignLocal { dst, rhs } => JitOp::AddAssignLocal {
            dst: dst + base,
            rhs: rhs + base,
        },
        JitOp::AddConstAssignLocal { dst, imm } => JitOp::AddConstAssignLocal {
            dst: dst + base,
            imm,
        },
        JitOp::SubConstAssignLocal { dst, imm } => JitOp::SubConstAssignLocal {
            dst: dst + base,
            imm,
        },
        JitOp::JumpIfNotCmpLocal {
            cmp,
            lhs,
            rhs,
            target,
        } => JitOp::JumpIfNotCmpLocal {
            cmp,
            lhs: lhs + base,
            rhs: rhs + base,
            target,
        },
        JitOp::JumpIfNotCmpLocalConst {
            cmp,
            lhs,
            imm,
            target,
        } => JitOp::JumpIfNotCmpLocalConst {
            cmp,
            lhs: lhs + base,
            imm,
            target,
        },
        JitOp::JumpIfBound { slot, target } => JitOp::JumpIfBound {
            slot: slot + base,
            target,
        },
        JitOp::TrimLocals(k) => JitOp::TrimLocals(k + base),
        JitOp::Truncate(k) => JitOp::Truncate(k + base),
        other => other,
    }
}

fn remap_jit_branch_target(op: &mut JitOp, new_target: u32) {
    let (JitOp::Jump(t)
    | JitOp::JumpIfNil(t)
    | JitOp::JumpIfTruthy(t)
    | JitOp::JumpIfBound { target: t, .. }
    | JitOp::JumpIfNotCmpLocal { target: t, .. }
    | JitOp::JumpIfNotCmpLocalConst { target: t, .. }
    | JitOp::ConsStep { target: t, .. }) = op
    else {
        return;
    };
    *t = new_target;
}

fn compute_chunk_const_stack(
    chunk: &BytecodeChunk,
    depths: &[Option<u16>],
) -> Vec<Vec<Option<Value>>> {
    fn merge_const_state(
        target: usize,
        src: &[Option<Value>],
        states: &mut [Option<Vec<Option<Value>>>],
        work: &mut Vec<usize>,
    ) {
        if target >= states.len() {
            return;
        }
        match &mut states[target] {
            None => {
                states[target] = Some(src.to_vec());
                work.push(target);
            }
            Some(prev) => {
                let mut changed = false;
                for (a, &b) in prev.iter_mut().zip(src.iter()) {
                    if *a != b && a.is_some() {
                        *a = None;
                        changed = true;
                    }
                }
                if changed {
                    work.push(target);
                }
            }
        }
    }

    let len = chunk.code.len();
    let mut states: Vec<Option<Vec<Option<Value>>>> = vec![None; len];
    let Some(init_d) = depths.first().copied().flatten() else {
        return vec![Vec::new(); len];
    };
    states[0] = Some(vec![None; usize::from(init_d)]);
    let mut work = vec![0_usize];

    while let Some(pc) = work.pop() {
        let Some(mut st) = states[pc].clone() else {
            continue;
        };
        match chunk.code[pc] {
            Op::Const(idx) => {
                st.push(chunk.consts.get(idx as usize).copied());
                merge_const_state(pc + 1, &st, &mut states, &mut work);
            }
            Op::Nil => {
                st.push(Some(Value::NIL));
                merge_const_state(pc + 1, &st, &mut states, &mut work);
            }
            Op::True => {
                st.push(Some(Value::T));
                merge_const_state(pc + 1, &st, &mut states, &mut work);
            }
            Op::Dup => {
                let v = st.last().copied().flatten();
                st.push(v);
                merge_const_state(pc + 1, &st, &mut states, &mut work);
            }
            Op::GetLocal(slot) => {
                let v = st.get(slot as usize).copied().flatten();
                st.push(v);
                merge_const_state(pc + 1, &st, &mut states, &mut work);
            }
            Op::SetLocal(slot) => {
                let v = st.last().copied().flatten();
                if let Some(cell) = st.get_mut(slot as usize) {
                    *cell = v;
                }
                merge_const_state(pc + 1, &st, &mut states, &mut work);
            }
            Op::PopSetLocal(slot) => {
                let v = st.pop().flatten();
                if let Some(cell) = st.get_mut(slot as usize) {
                    *cell = v;
                }
                merge_const_state(pc + 1, &st, &mut states, &mut work);
            }
            Op::AddAssignLocal { dst, .. }
            | Op::AddConstAssignLocal { dst, .. }
            | Op::SubConstAssignLocal { dst, .. }
            | Op::BoxLocal(dst) => {
                if let Some(cell) = st.get_mut(dst as usize) {
                    *cell = None;
                }
                if matches!(chunk.code[pc], Op::AddAssignLocal { .. })
                    && let Some(top) = st.last_mut()
                {
                    *top = None;
                }
                merge_const_state(pc + 1, &st, &mut states, &mut work);
            }
            Op::TrimLocals(k) => {
                let v = st.pop().flatten();
                st.truncate(k as usize);
                st.push(v);
                merge_const_state(pc + 1, &st, &mut states, &mut work);
            }
            Op::Truncate(k) => {
                st.truncate(k as usize);
                merge_const_state(pc + 1, &st, &mut states, &mut work);
            }
            Op::Jump(t) => merge_const_state(t as usize, &st, &mut states, &mut work),
            Op::JumpIfNil(t) | Op::JumpIfTruthy(t) => {
                st.pop();
                merge_const_state(pc + 1, &st, &mut states, &mut work);
                merge_const_state(t as usize, &st, &mut states, &mut work);
            }
            Op::JumpIfBound { target, .. }
            | Op::JumpIfNotLeLocal { target, .. }
            | Op::JumpIfNotLtLocal { target, .. }
            | Op::JumpIfNotGeLocal { target, .. }
            | Op::JumpIfNotGtLocal { target, .. }
            | Op::JumpIfNotLeLocalConst { target, .. }
            | Op::JumpIfNotLtLocalConst { target, .. }
            | Op::JumpIfNotGeLocalConst { target, .. }
            | Op::JumpIfNotGtLocalConst { target, .. } => {
                merge_const_state(pc + 1, &st, &mut states, &mut work);
                merge_const_state(target as usize, &st, &mut states, &mut work);
            }
            Op::TailCallSelf(_)
            | Op::Return
            | Op::RaiseTypeError
            | Op::AssertFail(_)
            | Op::SignalCondition(_)
            | Op::ReturnFromNonLocal(_) => {}
            Op::Pop | Op::BindDynamic(_) => {
                st.pop();
                merge_const_state(pc + 1, &st, &mut states, &mut work);
            }
            Op::ClearMV | Op::UnbindDynamic(_) => {
                merge_const_state(pc + 1, &st, &mut states, &mut work);
            }
            Op::BindMultipleValues(n_vars) => {
                st.pop();
                st.resize(st.len() + usize::from(n_vars), None);
                merge_const_state(pc + 1, &st, &mut states, &mut work);
            }
            Op::PushMV => {
                st.push(None);
                merge_const_state(pc + 1, &st, &mut states, &mut work);
            }
            _ => {
                if let Some(nd) = depths.get(pc + 1).copied().flatten() {
                    let nd = usize::from(nd);
                    st.truncate(nd.saturating_sub(1));
                    st.resize(nd, None);
                    merge_const_state(pc + 1, &st, &mut states, &mut work);
                }
            }
        }
    }

    states.into_iter().map(Option::unwrap_or_default).collect()
}

struct LoweredJitOps {
    ops: Vec<JitOp>,
    callees: Vec<(SymbolId, Value)>,
    gfs: Vec<(u32, u64)>,
    uses_cons: bool,
    uses_floats: bool,
}

fn merge_callees(dst: &mut Vec<(SymbolId, Value)>, items: &[(SymbolId, Value)]) {
    for &entry in items {
        if !dst.contains(&entry) {
            dst.push(entry);
        }
    }
}

fn merge_gfs(dst: &mut Vec<(u32, u64)>, items: &[(u32, u64)]) {
    for &entry in items {
        if !dst.contains(&entry) {
            dst.push(entry);
        }
    }
}

/// Try to inline a pure single-block callee expression by substituting the caller's
/// simple argument pushes (`GetLocal(s < base)` / `Const` / `Nil`) directly, avoiding
/// parameter copies and `TrimLocals(base)` so predicate ops fuse with caller branches.
fn try_splice_pure_expr_inline(
    sub_ops: &[JitOp],
    argc: u8,
    base: u16,
    pc: usize,
    is_chunk_target: &[bool],
    pc_to_out: &mut [u32],
    out_ops: &mut Vec<JitOp>,
) -> bool {
    let argc_u = usize::from(argc);
    let argc_u16 = u16::from(argc);
    if sub_ops.is_empty()
        || sub_ops.last() != Some(&JitOp::Return)
        || pc < argc_u
        || out_ops.len() < argc_u
    {
        return false;
    }
    for k in 1..=argc_u {
        if is_chunk_target[pc - argc_u + k] {
            return false;
        }
    }
    let arg_start_out = out_ops.len() - argc_u;
    for k in 0..argc_u {
        if pc_to_out[pc - argc_u + k] as usize != arg_start_out + k {
            return false;
        }
        let aop = out_ops[arg_start_out + k];
        if !(matches!(aop, JitOp::GetLocal(s) if s < base)
            || matches!(aop, JitOp::Const(_) | JitOp::Nil))
        {
            return false;
        }
    }
    let body = &sub_ops[..sub_ops.len() - 1];
    let can_map_slot = |s: u16| -> bool {
        if s < argc_u16 {
            matches!(out_ops[arg_start_out + s as usize], JitOp::GetLocal(_))
        } else {
            true
        }
    };
    let mut has_sub_locals = false;
    for &sop in body {
        if let Some(t) = sop.branch_target()
            && (!matches!(
                sop,
                JitOp::Jump(_) | JitOp::JumpIfNil(_) | JitOp::JumpIfTruthy(_)
            ) || (t as usize) > body.len())
        {
            return false;
        }
        match sop {
            JitOp::Return
            | JitOp::GetCellLocal(_)
            | JitOp::SetCellLocal(_)
            | JitOp::GetUpval(_)
            | JitOp::SetUpval(_)
            | JitOp::AddConstUpval { .. }
            | JitOp::JumpIfBound { .. }
            | JitOp::CallSelf(_)
            | JitOp::TailCallSelf(_) => return false,
            JitOp::TrimLocals(keep) => {
                if keep < argc_u16 {
                    return false;
                }
                has_sub_locals = true;
            }
            JitOp::SetLocal(s)
            | JitOp::PopSetLocal(s)
            | JitOp::AddConstAssignLocal { dst: s, .. }
            | JitOp::SubConstAssignLocal { dst: s, .. } => {
                if s < argc_u16 {
                    return false;
                }
                has_sub_locals = true;
            }
            JitOp::AddAssignLocal { dst, rhs } => {
                if dst < argc_u16 || !can_map_slot(rhs) {
                    return false;
                }
                has_sub_locals = true;
            }
            JitOp::GetLocal(p) => {
                if p >= argc_u16 {
                    has_sub_locals = true;
                }
            }
            JitOp::AddLocalLocal { lhs, rhs } | JitOp::SubLocalLocal { lhs, rhs } => {
                if !can_map_slot(lhs) || !can_map_slot(rhs) {
                    return false;
                }
                if lhs >= argc_u16 || rhs >= argc_u16 {
                    has_sub_locals = true;
                }
            }
            JitOp::AddLocalConst { slot, .. } | JitOp::SubLocalConst { slot, .. } => {
                if !can_map_slot(slot) {
                    return false;
                }
                if slot >= argc_u16 {
                    has_sub_locals = true;
                }
            }
            _ => {}
        }
    }
    if has_sub_locals
        && body
            .iter()
            .any(|sop| sop.branch_target().is_some_and(|t| t as usize == body.len()))
    {
        return false;
    }
    let arg_ops: Vec<JitOp> = out_ops.drain(arg_start_out..).collect();
    let map_slot = |s: u16| -> u16 {
        if s < argc_u16 {
            match arg_ops[s as usize] {
                JitOp::GetLocal(l) => l,
                _ => unreachable!(),
            }
        } else {
            base + (s - argc_u16)
        }
    };
    for k in 1..=argc_u {
        pc_to_out[pc - argc_u + k] = arg_start_out as u32;
    }
    for &sop in body {
        match sop {
            JitOp::Jump(t) => out_ops.push(JitOp::Jump(arg_start_out as u32 + t)),
            JitOp::JumpIfNil(t) => out_ops.push(JitOp::JumpIfNil(arg_start_out as u32 + t)),
            JitOp::JumpIfTruthy(t) => out_ops.push(JitOp::JumpIfTruthy(arg_start_out as u32 + t)),
            JitOp::GetLocal(p) => {
                if p < argc_u16 {
                    out_ops.push(arg_ops[p as usize]);
                } else {
                    out_ops.push(JitOp::GetLocal(base + (p - argc_u16)));
                }
            }
            JitOp::SetLocal(s) => out_ops.push(JitOp::SetLocal(base + (s - argc_u16))),
            JitOp::PopSetLocal(s) => out_ops.push(JitOp::PopSetLocal(base + (s - argc_u16))),
            JitOp::TrimLocals(keep) => out_ops.push(JitOp::TrimLocals(base + (keep - argc_u16))),
            JitOp::AddAssignLocal { dst, rhs } => out_ops.push(JitOp::AddAssignLocal {
                dst: base + (dst - argc_u16),
                rhs: map_slot(rhs),
            }),
            JitOp::AddConstAssignLocal { dst, imm } => out_ops.push(JitOp::AddConstAssignLocal {
                dst: base + (dst - argc_u16),
                imm,
            }),
            JitOp::SubConstAssignLocal { dst, imm } => out_ops.push(JitOp::SubConstAssignLocal {
                dst: base + (dst - argc_u16),
                imm,
            }),
            JitOp::AddLocalLocal { lhs, rhs } => out_ops.push(JitOp::AddLocalLocal {
                lhs: map_slot(lhs),
                rhs: map_slot(rhs),
            }),
            JitOp::SubLocalLocal { lhs, rhs } => out_ops.push(JitOp::SubLocalLocal {
                lhs: map_slot(lhs),
                rhs: map_slot(rhs),
            }),
            JitOp::AddLocalConst { slot, imm } => out_ops.push(JitOp::AddLocalConst {
                slot: map_slot(slot),
                imm,
            }),
            JitOp::SubLocalConst { slot, imm } => out_ops.push(JitOp::SubLocalConst {
                slot: map_slot(slot),
                imm,
            }),
            other => out_ops.push(other),
        }
    }
    true
}

struct GfTargets {
    pairs: [(u32, u32); 2],
    count: usize,
    epoch: u64,
}

/// Splice lowered acyclic callee ops inline into `out_ops`, shifting locals by `base`,
/// rewriting `Return` to `TrimLocals(base)` + exit branch, and relocating internal branches.
fn splice_inlined_jit_ops(sub_ops: &[JitOp], base: u16, out_ops: &mut Vec<JitOp>) -> Option<()> {
    let mut sub_pc_to_out = vec![0_u32; sub_ops.len() + 1];
    let mut sub_internal_jumps = Vec::new();
    let mut sub_exit_jumps = Vec::new();
    for (spc, &sop) in sub_ops.iter().enumerate() {
        sub_pc_to_out[spc] = out_ops.len() as u32;
        match sop {
            JitOp::Return => {
                out_ops.push(JitOp::TrimLocals(base));
                if spc + 1 != sub_ops.len() {
                    sub_exit_jumps.push(out_ops.len());
                    out_ops.push(JitOp::Jump(0));
                }
            }
            other => {
                if other.branch_target().is_some() {
                    sub_internal_jumps.push(out_ops.len());
                }
                out_ops.push(relocate_jit_op_slots(other, base));
            }
        }
    }
    let after_inline = out_ops.len() as u32;
    sub_pc_to_out[sub_ops.len()] = after_inline;
    for j in sub_internal_jumps {
        let old_t = out_ops[j].branch_target()? as usize;
        let new_t = *sub_pc_to_out.get(old_t)?;
        remap_jit_branch_target(&mut out_ops[j], new_t);
    }
    for j in sub_exit_jumps {
        out_ops[j] = JitOp::Jump(after_inline);
    }
    Some(())
}

impl crate::Vm {
    fn build_fast_builtin_ids(&self) -> FastBuiltinIds {
        let cl_pkg = self.heap.symbols.find_package("COMMON-LISP");
        let cl_builtin_idx = |name: &str| -> u32 {
            cl_pkg
                .and_then(|pkg| self.heap.symbols.find_in(pkg, name))
                .and_then(|s| self.heap.symbols.get(s).function.as_function())
                .and_then(|(kind, idx)| if kind == 1 { Some(idx) } else { None })
                .unwrap_or(u32::MAX)
        };
        FastBuiltinIds {
            evenp: cl_builtin_idx("EVENP"),
            oddp: cl_builtin_idx("ODDP"),
            plusp: cl_builtin_idx("PLUSP"),
            minusp: cl_builtin_idx("MINUSP"),
            zerop: cl_builtin_idx("ZEROP"),
            null_id: cl_builtin_idx("NULL"),
            not_id: cl_builtin_idx("NOT"),
            inc1: cl_builtin_idx("1+"),
            dec1: cl_builtin_idx("1-"),
            add_id: cl_builtin_idx("+"),
            sub_id: cl_builtin_idx("-"),
            mul_id: cl_builtin_idx("*"),
            identity_id: cl_builtin_idx("IDENTITY"),
            consp_id: cl_builtin_idx("CONSP"),
            atom_id: cl_builtin_idx("ATOM"),
            listp_id: cl_builtin_idx("LISTP"),
            symbolp_id: cl_builtin_idx("SYMBOLP"),
            abs_id: cl_builtin_idx("ABS"),
            car_id: cl_builtin_idx("CAR"),
            cdr_id: cl_builtin_idx("CDR"),
            eq_id: cl_builtin_idx("EQ"),
            eql_id: cl_builtin_idx("EQL"),
            subseq_id: cl_builtin_idx("SUBSEQ"),
            simple_string_p_id: cl_builtin_idx("SIMPLE-STRING-P"),
            equalp_id: cl_builtin_idx("EQUALP"),
            parse_integer_id: cl_builtin_idx("PARSE-INTEGER"),
            make_array_id: self.make_array_builtin_idx,
            kw_init_elem_id: self.make_array_syms[0],
            char_equal_id: cl_builtin_idx("CHAR-EQUAL"),
            equal_id: cl_builtin_idx("EQUAL"),
            find_id: cl_builtin_idx("FIND"),
        }
    }

    /// Hot-gated per-closure direct-call specialization: walks up to 64 reachable flat
    /// closures from `root_c`, clones their lowered `JitOp`s, and replaces captured
    /// `GetFlatUpval(u); ...; CallIndirect(1)` hops with `CallDirectClosure { argc: 1, c_idx }`
    /// without mutating shared `jit_entries[bc_idx]` or slowing down `create-scanner`.
    fn specialize_hot_closure_chain(&mut self, root_c: u32, ctx: &mut JitRuntimeCtx) {
        if self.jit_closure_descs_dirty {
            return;
        }
        let mut queue = std::collections::VecDeque::new();
        let mut visited = std::collections::HashSet::new();
        queue.push_back(root_c);
        visited.insert(root_c);
        let fast_builtins = self.build_fast_builtin_ids();
        let mut specialized_any = false;
        let mut budget = 64usize;

        while let Some(c_idx) = queue.pop_front() {
            if budget == 0 {
                break;
            }
            let ci = c_idx as usize;
            let Some(&bc_idx) = self.jit_closure_bcs.get(ci) else {
                continue;
            };
            if bc_idx == u32::MAX || ci >= self.jit_closure_descs.len() {
                continue;
            }
            let Some(&flat_off) = self.jit_closure_flat_offs.get(ci) else {
                continue;
            };
            if flat_off == u32::MAX {
                continue;
            }
            let meta = self.jit_closure_upval_meta.get(ci).copied().unwrap_or(0);
            let upval_len = (meta & 0xFFFF_FFFF) as usize;
            let fo = flat_off as usize;
            if fo + upval_len > self.jit_closure_flat_data.len() {
                continue;
            }
            // Enqueue reachable flat closures first.
            let mut has_callable_target = false;
            for u in 0..upval_len {
                let val = self.jit_closure_flat_data[fo + u];
                if let Some((0, target_c)) = val.as_function() {
                    let ti = target_c as usize;
                    if ti < self.jit_closure_descs.len()
                        && self.jit_closure_descs[ti].entry_addr != 0
                        && self.jit_closure_descs[ti].arity_packed == 0x0001_0001
                    {
                        has_callable_target = true;
                        if visited.insert(target_c) {
                            queue.push_back(target_c);
                        }
                    }
                }
            }
            if !has_callable_target || !self.jit_specialized_closures.insert(c_idx) {
                continue;
            }
            let Some(chunk) = self.bytecode_chunks.get(bc_idx as usize).cloned() else {
                continue;
            };
            let Some(abi) = jit_chunk_abi(&chunk) else {
                continue;
            };
            if !abi.has_register_entry || abi.needs_prep || abi.frame_param_slots > 8 {
                continue;
            }
            let mut visiting = vec![bc_idx];
            let Some(mut lowered) = self.lower_chunk_to_jit_ops(bc_idx, &chunk, 0, &mut visiting)
            else {
                continue;
            };
            let ops_len = lowered.ops.len();
            let mut is_branch_target = vec![false; ops_len];
            for &op in &lowered.ops {
                if let Some(t) = op.branch_target()
                    && (t as usize) < ops_len
                {
                    is_branch_target[t as usize] = true;
                }
            }
            let mut patched = false;
            for pc in 0..ops_len {
                if !matches!(lowered.ops[pc], JitOp::CallIndirect(1)) || is_branch_target[pc] {
                    continue;
                }
                let fn_pc = if pc >= 2
                    && matches!(lowered.ops[pc - 1], JitOp::GetLocal(_) | JitOp::Const(_))
                    && matches!(lowered.ops[pc - 2], JitOp::GetFlatUpval(_))
                    && !is_branch_target[pc - 1]
                {
                    Some(pc - 2)
                } else if pc >= 4
                    && matches!(lowered.ops[pc - 1], JitOp::Add2 | JitOp::Schar)
                    && matches!(lowered.ops[pc - 2], JitOp::Const(_) | JitOp::GetLocal(_))
                    && matches!(lowered.ops[pc - 3], JitOp::GetLocal(_) | JitOp::GetGlobal(_))
                    && matches!(lowered.ops[pc - 4], JitOp::GetFlatUpval(_))
                    && !is_branch_target[pc - 1]
                    && !is_branch_target[pc - 2]
                    && !is_branch_target[pc - 3]
                {
                    Some(pc - 4)
                } else {
                    None
                };
                let Some(fpc) = fn_pc else {
                    continue;
                };
                let JitOp::GetFlatUpval(up_idx) = lowered.ops[fpc] else {
                    continue;
                };
                if usize::from(up_idx) >= upval_len {
                    continue;
                }
                let val = self.jit_closure_flat_data[fo + usize::from(up_idx)];
                if let Some((0, target_c)) = val.as_function() {
                    let ti = target_c as usize;
                    if ti < self.jit_closure_descs.len()
                        && self.jit_closure_descs[ti].entry_addr != 0
                        && self.jit_closure_descs[ti].arity_packed == 0x0001_0001
                    {
                        lowered.ops[fpc] = JitOp::Const(Value::from_function(0, target_c));
                        lowered.ops[pc] = JitOp::CallDirectClosure {
                            argc: 1,
                            c_idx: target_c,
                        };
                        patched = true;
                    }
                }
            }
            if !patched {
                continue;
            }
            if let Some(jit) = rucl_jit::compile_jit_with_declared_and_floats(
                &JitProgram {
                    arity: abi.frame_param_slots,
                    ops: lowered.ops,
                },
                abi.min_arity,
                chunk.safety_zero,
                &fast_builtins,
                chunk.declared_fixnum_params,
                &self.heap.floats,
            ) {
                self.jit_closure_descs[ci].entry_addr = jit.internal_entry_addr();
                self.jit_specialized_code.push(jit);
                specialized_any = true;
                budget = budget.saturating_sub(1);
            }
        }
        if specialized_any {
            ctx.set_closure_descs(&self.jit_closure_descs);
        }
    }

    fn try_compile_chunk_jit_idx(&mut self, bc_idx: u32, visiting: &mut Vec<u32>) -> bool {
        if self.jit_entries.len() < self.bytecode_chunks.len() {
            self.jit_entries.resize(self.bytecode_chunks.len(), 0);
        }
        if self.jit_arities.len() < self.bytecode_chunks.len() {
            self.jit_arities.resize(self.bytecode_chunks.len(), 0);
        }
        if self.bytecode_chunks[bc_idx as usize].jit_code.is_some() {
            if self.is_jit_valid(bc_idx) {
                return true;
            }
            self.invalidate_jit_idx(bc_idx);
        }
        if self.bytecode_chunks[bc_idx as usize].jit_attempted || visiting.contains(&bc_idx) {
            return false;
        }
        self.bytecode_chunks[bc_idx as usize].jit_attempted = true;
        let chunk = self.bytecode_chunks[bc_idx as usize].clone();
        let Some(abi) = jit_chunk_abi(&chunk) else {
            return false;
        };
        visiting.push(bc_idx);
        let lowered = self.lower_chunk_to_jit_ops(bc_idx, &chunk, 0, visiting);
        visiting.pop();

        let Some(lowered) = lowered else {
            return false;
        };
        let fast_builtins = self.build_fast_builtin_ids();
        let Some(jit) = rucl_jit::compile_jit_with_declared_and_floats(
            &JitProgram {
                arity: abi.frame_param_slots,
                ops: lowered.ops,
            },
            abi.min_arity,
            chunk.safety_zero,
            &fast_builtins,
            chunk.declared_fixnum_params,
            &self.heap.floats,
        ) else {
            return false;
        };
        if self.jit_entries.len() < self.bytecode_chunks.len() {
            self.jit_entries.resize(self.bytecode_chunks.len(), 0);
        }
        if self.jit_arities.len() < self.bytecode_chunks.len() {
            self.jit_arities.resize(self.bytecode_chunks.len(), 0);
        }
        let entry_addr = if abi.has_register_entry {
            jit.internal_entry_addr()
        } else {
            0
        };
        let packed_arity = if entry_addr != 0 && !abi.needs_prep && abi.frame_param_slots <= 8 {
            u32::from(abi.min_arity) | (u32::from(abi.max_call_arity) << 16)
        } else {
            0
        };
        self.jit_entries[bc_idx as usize] = entry_addr;
        self.jit_arities[bc_idx as usize] = packed_arity;
        self.jit_closure_descs_dirty = true;
        let slot = &mut self.bytecode_chunks[bc_idx as usize];
        slot.jit_callees = lowered.callees;
        slot.jit_gfs = lowered.gfs;
        slot.jit_uses_cons = lowered.uses_cons;
        slot.jit_uses_floats = lowered.uses_floats;
        slot.jit_code = Some(jit);
        true
    }

    fn resolve_direct_bc_idx(&mut self, fn_val: Value) -> Option<u32> {
        match fn_val.as_function() {
            Some((2, bc_idx)) => Some(bc_idx),
            Some((0, c_idx)) => {
                if !self.closures[c_idx as usize].upval_cells.is_empty() {
                    return None;
                }
                if let Some(bc) = self.closures[c_idx as usize].compiled_bc {
                    Some(bc)
                } else {
                    self.compile_closure_idx(c_idx as usize).ok().flatten()
                }
            }
            _ => None,
        }
    }

    fn detect_clos_reader_slot(&self, gf_tgt: &GfTargets) -> Option<u16> {
        if !self.changed_instance_classes.is_empty() || gf_tgt.count == 0 {
            return None;
        }
        let cl_pkg = self.heap.symbols.cl_pkg;
        let mut common_slot: Option<u16> = None;
        for &(cid, callee_bc) in &gf_tgt.pairs[..gf_tgt.count] {
            let chunk = self.bytecode_chunks.get(callee_bc as usize)?;
            if chunk.arity != 1 || chunk.param_spec.is_some() || chunk.code.len() != 4 {
                return None;
            }
            let Op::GetLocal(0) = chunk.code[0] else {
                return None;
            };
            let Op::Const(c_idx) = chunk.code[1] else {
                return None;
            };
            let Op::CallGlobal {
                sym: sv_sym,
                argc: 2,
            } = chunk.code[2]
            else {
                return None;
            };
            if !matches!(chunk.code[3], Op::Return) {
                return None;
            }
            let sv_info = self.heap.symbols.get(sv_sym);
            if sv_info.package != cl_pkg || sv_info.name != "SLOT-VALUE" {
                return None;
            }
            let slot_sym_raw = chunk.consts.get(c_idx as usize)?.as_symbol_raw()?;
            let slot_sym = SymbolId(slot_sym_raw);
            let cls = self.classes.get(cid as usize)?;
            let slot_idx = cls.slots.iter().position(|(sn, _, _)| *sn == slot_sym)?;
            if cls
                .slot_class_owner
                .get(slot_idx)
                .copied()
                .flatten()
                .is_some()
            {
                return None;
            }
            let idx_u16 = u16::try_from(slot_idx).ok()?;
            match common_slot {
                None => common_slot = Some(idx_u16),
                Some(prev) if prev == idx_u16 => {}
                Some(_) => return None,
            }
        }
        common_slot
    }

    fn pick_gf_targets(&mut self, gf_idx: u32, argc: u8) -> Option<GfTargets> {
        let fn_cid = self
            .heap
            .symbols
            .find_in(self.heap.symbols.cl_pkg, "FUNCTION")
            .and_then(|sym| self.class_by_name.get(&sym).copied())
            .map(|c| c.0);
        let mut raw_targets: Vec<(u32, Value)> = Vec::with_capacity(2);
        let gf_epoch = {
            let gf = &self.generics[gf_idx as usize];
            let only_arg0_specialized = !gf.methods.is_empty()
                && gf.methods.iter().all(|m| {
                    m.specializers.len() <= usize::from(argc)
                        && m.specializers
                            .get(1..)
                            .is_none_or(|rest| rest.iter().all(Option::is_none))
                });
            if gf.has_eql_specializers || !only_arg0_specialized || gf.method_combination.is_some() {
                return None;
            }
            for entry in gf.dispatch_cache.iter().rev() {
                if entry.key_len >= 1
                    && entry.key[0] != u32::MAX
                    && let crate::CachedDispatch::SinglePrimary(m_fn) = entry.plan
                    && !raw_targets.iter().any(|&(c, _)| c == entry.key[0])
                {
                    raw_targets.push((entry.key[0], m_fn));
                    if raw_targets.len() == 2 {
                        break;
                    }
                }
            }
            if raw_targets.len() < 2
                && gf.methods.iter().all(|m| {
                    m.qualifier == crate::MethodQualifier::Primary
                        && m.specializers.first().copied().flatten().is_some()
                })
            {
                for m in &gf.methods {
                    if let Some(req_cid) = m.specializers.first().copied().flatten()
                        && !raw_targets.iter().any(|&(c, _)| c == req_cid.0)
                    {
                        raw_targets.push((req_cid.0, m.closure));
                        if raw_targets.len() == 2 {
                            break;
                        }
                    }
                }
                if raw_targets.len() == 1
                    && gf.methods.len() == 1
                    && Some(raw_targets[0].0) != fn_cid
                {
                    let base_cid = rucl_core::ClassId(raw_targets[0].0);
                    let m_fn = raw_targets[0].1;
                    for cls in &self.classes {
                        if cls.id != base_cid && cls.cpl.contains(&base_cid) {
                            raw_targets.push((cls.id.0, m_fn));
                            break;
                        }
                    }
                }
            }
            gf.gf_epoch
        };
        if raw_targets.is_empty() {
            return None;
        }
        let mut resolved = [(u32::MAX, 0_u32); 2];
        let mut count = 0usize;
        for &(cid, m_fn) in raw_targets.iter().take(2) {
            let callee_bc = self.resolve_direct_bc_idx(m_fn)?;
            if u16::try_from(callee_bc).is_err() {
                continue;
            }
            let (c_min, c_max) = jit_min_max_arity(&self.bytecode_chunks[callee_bc as usize])?;
            if c_min <= u16::from(argc) && u16::from(argc) <= c_max {
                resolved[count] = (cid, callee_bc);
                count += 1;
            }
        }
        if count == 0 {
            None
        } else {
            // Map built-in FUNCTION class specializer to the ARM64 Tag::Function sentinel
            // (`0x8000_0005`) so `JitOp::CallGeneric` uses a 2-instruction tag check instead of
            // falling back to `host_op::CALL_GLOBAL`.
            if cfg!(target_arch = "aarch64")
                && let Some(fc) = fn_cid
                && resolved[0].0 == fc
            {
                resolved[0].0 = 0x8000_0005;
                count = 1;
            }
            Some(GfTargets {
                pairs: resolved,
                count,
                epoch: gf_epoch,
            })
        }
    }

    fn chunk_has_nested_non_local_return(&self, chunk: &BytecodeChunk) -> bool {
        let mut stack: Vec<u32> = Vec::new();
        let push_from_chunk = |c: &BytecodeChunk, dst: &mut Vec<u32>| {
            for p in &c.closure_protos {
                dst.push(p.bc_idx);
            }
            for &cv in &c.consts {
                match cv.as_function() {
                    Some((2, bc)) => dst.push(bc),
                    Some((0, ci)) => {
                        if let Some(bc) = self.closures[ci as usize].compiled_bc {
                            dst.push(bc);
                        }
                    }
                    _ => {}
                }
            }
        };
        push_from_chunk(chunk, &mut stack);
        let mut seen: Vec<u32> = Vec::new();
        while let Some(p_bc) = stack.pop() {
            if seen.contains(&p_bc) {
                continue;
            }
            seen.push(p_bc);
            let p_chunk = &self.bytecode_chunks[p_bc as usize];
            if p_chunk
                .code
                .iter()
                .any(|op| matches!(op, Op::ReturnFromNonLocal(_)))
            {
                return true;
            }
            push_from_chunk(p_chunk, &mut stack);
        }
        false
    }

    fn compile_and_merge_jit_callee(
        &mut self,
        callee_bc: u32,
        visiting: &mut Vec<u32>,
        callees: &mut Vec<(SymbolId, Value)>,
        gfs: &mut Vec<(u32, u64)>,
        uses_cons: &mut bool,
        uses_floats: &mut bool,
    ) -> bool {
        let compiled = if visiting.contains(&callee_bc) {
            self.bytecode_chunks[callee_bc as usize].jit_code.is_some()
        } else {
            self.try_compile_chunk_jit_idx(callee_bc, visiting)
        };
        let callee_slot = &self.bytecode_chunks[callee_bc as usize];
        let extra_callees = callee_slot.jit_callees.clone();
        let extra_gfs = callee_slot.jit_gfs.clone();
        let extra_cons = callee_slot.jit_uses_cons;
        let extra_floats = callee_slot.jit_uses_floats;
        merge_callees(callees, &extra_callees);
        merge_gfs(gfs, &extra_gfs);
        *uses_cons |= extra_cons;
        *uses_floats |= extra_floats;
        compiled
    }

    fn try_resolve_static_key_slots(
        &self,
        callee_bc: u32,
        argc: u8,
        base: u16,
        stack_consts: &[Option<Value>],
    ) -> Option<Vec<Option<u16>>> {
        let spec = self.bytecode_chunks[callee_bc as usize]
            .param_spec
            .as_ref()?;
        if spec.has_rest || !spec.has_keys || spec.total_param_slots > 8 {
            return None;
        }
        let argc_u = usize::from(argc);
        let min_u = usize::from(spec.min_arity);
        if argc_u < min_u {
            return None;
        }
        let mut slot_src = vec![None; usize::from(spec.total_param_slots)];
        let mut slot_cursor = 0_usize;
        for i in 0..min_u {
            slot_src[slot_cursor] = Some(base + i as u16);
            slot_cursor += 1;
        }
        let mut arg_idx = min_u;
        let mut opt_sp_count = 0_usize;
        for &has_sp in &spec.opt_supplied_p {
            if arg_idx < argc_u {
                slot_src[slot_cursor] = Some(base + arg_idx as u16);
                arg_idx += 1;
            }
            slot_cursor += 1;
            if has_sp {
                opt_sp_count += 1;
            }
        }
        slot_cursor += opt_sp_count;
        let mut pairs: Vec<(Value, u16)> = Vec::new();
        if arg_idx < argc_u {
            if !(argc_u - arg_idx).is_multiple_of(2) {
                return None;
            }
            let aok_val = self.kw_allow_other_keys;
            let mut aok_pair: Option<Value> = None;
            let mut p = arg_idx;
            while p < argc_u {
                let kw = stack_consts.get(usize::from(base) + p).copied().flatten()?;
                if !kw.is_symbol() {
                    return None;
                }
                if kw == aok_val && aok_pair.is_none() {
                    aok_pair = stack_consts
                        .get(usize::from(base) + p + 1)
                        .copied()
                        .flatten();
                }
                pairs.push((kw, base + p as u16 + 1));
                p += 2;
            }
            let aok_allowed = spec.allow_other_keys || aok_pair.is_some_and(Value::is_truthy);
            if !aok_allowed {
                for &(k, _) in &pairs {
                    if k == aok_val {
                        continue;
                    }
                    if !spec
                        .keys
                        .iter()
                        .any(|&ks| Value::from_symbol_raw(ks.0) == k)
                    {
                        return None;
                    }
                }
            }
        }
        for (i, &kw_sym) in spec.keys.iter().enumerate() {
            let kw_val = Value::from_symbol_raw(kw_sym.0);
            if let Some(&(_, val_slot)) = pairs.iter().find(|&&(k, _)| k == kw_val) {
                slot_src[slot_cursor] = Some(val_slot);
            }
            slot_cursor += 1;
            if spec.key_supplied_p[i] {
                slot_cursor += 1;
            }
        }
        Some(slot_src)
    }

    fn lower_chunk_to_jit_ops(
        &mut self,
        bc_idx: u32,
        chunk: &BytecodeChunk,
        inline_depth: u8,
        visiting: &mut Vec<u32>,
    ) -> Option<LoweredJitOps> {
        let abi = jit_chunk_abi(chunk)?;
        let (min_arity, max_arity, needs_prep) =
            (abi.min_arity, abi.frame_param_slots, abi.needs_prep);
        if self.chunk_has_nested_non_local_return(chunk) {
            return None;
        }
        let gc_fn_val = Value::from_function(1, self.gc_builtin_idx);
        if chunk.code.iter().any(|op| {
            matches!(op, Op::CallGlobal { sym, .. } if self.heap.symbols.get(*sym).function == gc_fn_val)
        }) {
            return None;
        }
        let depths = compute_chunk_depths(&chunk.code, max_arity)?;
        let has_call_global = chunk
            .code
            .iter()
            .any(|op| matches!(op, Op::CallGlobal { .. }));
        let const_states = has_call_global.then(|| compute_chunk_const_stack(chunk, &depths));
        let mut is_chunk_target = vec![false; chunk.code.len() + 1];
        for &cop in &chunk.code {
            if let Some(t) = cop.branch_target()
                && (t as usize) < is_chunk_target.len()
            {
                is_chunk_target[t as usize] = true;
            }
        }
        let mut out_ops = Vec::with_capacity(chunk.code.len());
        let mut pc_to_out = vec![0_u32; chunk.code.len() + 1];
        let mut caller_jumps = Vec::new();
        let mut direct_out_jumps: Vec<(usize, usize)> = Vec::new();
        let mut callees: Vec<(SymbolId, Value)> = Vec::new();
        let mut gfs: Vec<(u32, u64)> = Vec::new();
        let mut uses_cons = false;
        let mut uses_floats = false;
        let mut last_inlined_pure_not = false;
        let mut skip_bc: usize = 0;

        for (pc, &op) in chunk.code.iter().enumerate() {
            pc_to_out[pc] = out_ops.len() as u32;
            if skip_bc > 0 {
                skip_bc -= 1;
                continue;
            }
            let prev_inlined_pure_not = std::mem::replace(&mut last_inlined_pure_not, false);
            let Some(d) = depths[pc] else {
                continue;
            };
            if let Op::CallGlobal { sym, argc } = op
                && !(!needs_prep
                    && chunk.allow_self_call
                    && chunk.name == Some(sym)
                    && u16::from(argc) >= min_arity
                    && u16::from(argc) <= abi.max_call_arity)
            {
                let fn_val = self.heap.symbols.get(sym).function;
                if let Some(callee_bc) = self.resolve_direct_bc_idx(fn_val)
                    && u16::try_from(callee_bc).is_ok()
                    && let Some(c_abi) = jit_chunk_abi(&self.bytecode_chunks[callee_bc as usize])
                    && c_abi.has_register_entry
                {
                    if !c_abi.needs_prep
                        && u16::from(argc) >= c_abi.min_arity
                        && u16::from(argc) <= c_abi.max_call_arity
                    {
                        merge_callees(&mut callees, &[(sym, fn_val)]);

                        let callee_name = self.bytecode_chunks[callee_bc as usize].name;
                        let callee_len = self.bytecode_chunks[callee_bc as usize].code.len();
                        let callee_has_non_inlinable = self.bytecode_chunks[callee_bc as usize]
                            .code
                            .iter()
                            .any(|co| {
                                matches!(
                                    co,
                                    Op::CallSelf(_)
                                        | Op::TailCallSelf(_)
                                        | Op::GetUpval(_)
                                        | Op::SetUpval(_)
                                        | Op::MakeClosure(_)
                                ) || matches!(co, Op::CallGlobal { sym: s, .. } if callee_name == Some(*s))
                            });
                        let max_inline_depth = if callee_len <= 8 { 4 } else { 2 };
                        let max_callee_len = if inline_depth == 0 { 64 } else { 32 };
                        let can_inline = inline_depth < max_inline_depth
                            && self.inline_hints.get(&sym) != Some(&false)
                            && u16::from(argc) == c_abi.frame_param_slots
                            && !visiting.contains(&callee_bc)
                            && callee_len <= max_callee_len
                            && !callee_has_non_inlinable
                            && !self.bytecode_chunks[callee_bc as usize].has_backward_jump();
                        if can_inline {
                            visiting.push(callee_bc);
                            let callee_chunk = self.bytecode_chunks[callee_bc as usize].clone();
                            let inlined = self.lower_chunk_to_jit_ops(
                                callee_bc,
                                &callee_chunk,
                                inline_depth + 1,
                                visiting,
                            );
                            visiting.pop();
                            if let Some(sub) = inlined {
                                merge_callees(&mut callees, &sub.callees);
                                merge_gfs(&mut gfs, &sub.gfs);
                                uses_cons |= sub.uses_cons;
                                uses_floats |= sub.uses_floats;
                                let base = d - u16::from(argc);
                                if try_splice_pure_expr_inline(
                                    &sub.ops,
                                    argc,
                                    base,
                                    pc,
                                    &is_chunk_target,
                                    &mut pc_to_out,
                                    &mut out_ops,
                                ) {
                                    last_inlined_pure_not = out_ops.last() == Some(&JitOp::Not);
                                } else {
                                    splice_inlined_jit_ops(&sub.ops, base, &mut out_ops)?;
                                }
                                continue;
                            }
                        }

                        // Direct cross-chunk BLR (`CallExtern` / `CallExternPadded`): eagerly JIT callee!
                        let _ = self.compile_and_merge_jit_callee(
                            callee_bc,
                            visiting,
                            &mut callees,
                            &mut gfs,
                            &mut uses_cons,
                            &mut uses_floats,
                        );
                        if u16::from(argc) == c_abi.frame_param_slots {
                            out_ops.push(JitOp::CallExtern {
                                callee_idx: callee_bc as u16,
                                argc,
                            });
                        } else {
                            out_ops.push(JitOp::CallExternPadded {
                                callee_idx: callee_bc as u16,
                                argc,
                                pad_to: c_abi.frame_param_slots as u8,
                            });
                        }
                        continue;
                    }
                    if c_abi.has_keys
                        && usize::from(d) + usize::from(c_abi.frame_param_slots) <= 64
                        && let Some(c_states) = const_states.as_ref()
                        && let base = d - u16::from(argc)
                        && let Some(slot_src) =
                            self.try_resolve_static_key_slots(callee_bc, argc, base, &c_states[pc])
                        && self.compile_and_merge_jit_callee(
                            callee_bc,
                            visiting,
                            &mut callees,
                            &mut gfs,
                            &mut uses_cons,
                            &mut uses_floats,
                        )
                    {
                        merge_callees(&mut callees, &[(sym, fn_val)]);
                        for src in slot_src {
                            match src {
                                Some(s) => out_ops.push(JitOp::GetLocal(s)),
                                None => out_ops.push(JitOp::Const(Value::UNBOUND)),
                            }
                        }
                        out_ops.push(JitOp::CallExtern {
                            callee_idx: callee_bc as u16,
                            argc: c_abi.frame_param_slots as u8,
                        });
                        if argc > 0 {
                            out_ops.push(JitOp::TrimLocals(base));
                        }
                        continue;
                    }
                }
                if (1..=8).contains(&argc)
                    && let Some((3, gf_idx)) = fn_val.as_function()
                    && let Some(gf_tgt) = self.pick_gf_targets(gf_idx, argc)
                {
                    if cfg!(target_arch = "aarch64")
                        && argc == 1
                        && let Some(slot_idx) = self.detect_clos_reader_slot(&gf_tgt)
                    {
                        merge_callees(&mut callees, &[(sym, fn_val)]);
                        merge_gfs(&mut gfs, &[(gf_idx, gf_tgt.epoch)]);
                        out_ops.push(JitOp::ClosSlotRead {
                            slot_idx,
                            expected_cid0: gf_tgt.pairs[0].0,
                            expected_cid1: if gf_tgt.count > 1 {
                                gf_tgt.pairs[1].0
                            } else {
                                u32::MAX
                            },
                            sym_raw: sym.0,
                        });
                        continue;
                    }
                    let mut all_ok = true;
                    for &(_, callee_bc) in &gf_tgt.pairs[..gf_tgt.count] {
                        if !self.compile_and_merge_jit_callee(
                            callee_bc,
                            visiting,
                            &mut callees,
                            &mut gfs,
                            &mut uses_cons,
                            &mut uses_floats,
                        ) {
                            all_ok = false;
                            break;
                        }
                    }
                    if all_ok {
                        merge_callees(&mut callees, &[(sym, fn_val)]);
                        merge_gfs(&mut gfs, &[(gf_idx, gf_tgt.epoch)]);
                        uses_cons = true;
                        uses_floats = true;
                        out_ops.push(JitOp::CallGeneric {
                            argc,
                            expected_cid0: gf_tgt.pairs[0].0,
                            callee_bc0: gf_tgt.pairs[0].1 as u16,
                            expected_cid1: if gf_tgt.count > 1 {
                                gf_tgt.pairs[1].0
                            } else {
                                u32::MAX
                            },
                            callee_bc1: if gf_tgt.count > 1 {
                                gf_tgt.pairs[1].1 as u16
                            } else {
                                0
                            },
                            sym_raw: sym.0,
                        });
                        continue;
                    }
                }
                // Static-&key single-dispatch fast path for `FUNCTION`-specialized CLOS methods
                // (e.g., `cl-ppcre:scan`, `defmethod gf ((f function) ... &key ...)`).
                if (1..=8).contains(&argc)
                    && let Some((3, gf_idx)) = fn_val.as_function()
                    && let Some(c_states) = const_states.as_ref()
                    && let Some(fn_cid) = self
                        .heap
                        .symbols
                        .find_in(self.heap.symbols.cl_pkg, "FUNCTION")
                        .and_then(|s| self.class_by_name.get(&s).copied())
                {
                    let gf_key_info = {
                        let gf = &self.generics[gf_idx as usize];
                        let only_arg0_specialized = !gf.methods.is_empty()
                            && gf.methods.iter().all(|m| {
                                m.specializers.len() <= usize::from(argc)
                                    && m.specializers
                                        .get(1..)
                                        .is_none_or(|rest| rest.iter().all(Option::is_none))
                            });
                        if !gf.has_eql_specializers
                            && only_arg0_specialized
                            && gf.method_combination.is_none()
                        {
                            let m_fn = gf
                                .methods
                                .iter()
                                .find(|m| {
                                    m.qualifier == crate::MethodQualifier::Primary
                                        && m.specializers.first().copied().flatten() == Some(fn_cid)
                                })
                                .map(|m| m.closure);
                            m_fn.map(|f| (f, gf.gf_epoch))
                        } else {
                            None
                        }
                    };
                    if let Some((m_fn, gf_epoch)) = gf_key_info
                        && let Some(callee_bc) = self.resolve_direct_bc_idx(m_fn)
                        && u16::try_from(callee_bc).is_ok()
                        && let Some(c_abi) = jit_chunk_abi(&self.bytecode_chunks[callee_bc as usize])
                        && c_abi.has_keys
                        && c_abi.has_register_entry
                        && usize::from(d) + usize::from(c_abi.frame_param_slots) <= 64
                        && let base = d - u16::from(argc)
                        && let Some(slot_src) =
                            self.try_resolve_static_key_slots(callee_bc, argc, base, &c_states[pc])
                        && self.compile_and_merge_jit_callee(
                            callee_bc,
                            visiting,
                            &mut callees,
                            &mut gfs,
                            &mut uses_cons,
                            &mut uses_floats,
                        )
                    {
                        merge_callees(&mut callees, &[(sym, fn_val)]);
                        merge_gfs(&mut gfs, &[(gf_idx, gf_epoch)]);
                        uses_cons = true;
                        uses_floats = true;
                        out_ops.push(JitOp::GetLocal(base));
                        out_ops.push(JitOp::Functionp);
                        let j_miss = out_ops.len();
                        out_ops.push(JitOp::JumpIfNil(0));
                        for src in slot_src {
                            match src {
                                Some(s) => out_ops.push(JitOp::GetLocal(s)),
                                None => out_ops.push(JitOp::Const(Value::UNBOUND)),
                            }
                        }
                        out_ops.push(JitOp::CallExtern {
                            callee_idx: callee_bc as u16,
                            argc: c_abi.frame_param_slots as u8,
                        });
                        out_ops.push(JitOp::TrimLocals(base));
                        let j_done = out_ops.len();
                        out_ops.push(JitOp::Jump(0));
                        let miss_out = out_ops.len();
                        out_ops.push(JitOp::HostCall {
                            kind: host_op::CALL_GLOBAL as u16,
                            argc,
                            pushes: 1,
                            arg: u64::from(sym.0),
                        });
                        let done_out = out_ops.len();
                        direct_out_jumps.push((j_miss, miss_out));
                        direct_out_jumps.push((j_done, done_out));
                        continue;
                    }
                }
                if argc <= 16
                    && let Some((1, b_idx)) = fn_val.as_function()
                {
                    merge_callees(&mut callees, &[(sym, fn_val)]);
                    if argc == 1 && self.heap.symbols.name(sym) == "CHARACTERP" {
                        out_ops.push(JitOp::Characterp);
                        continue;
                    }
                    out_ops.push(JitOp::HostCall {
                        kind: host_op::CALL_BUILTIN as u16,
                        argc,
                        pushes: 1,
                        arg: u64::from(b_idx),
                    });
                    continue;
                }
                if argc > 16 {
                    return None;
                }
                out_ops.push(JitOp::HostCall {
                    kind: host_op::CALL_GLOBAL as u16,
                    argc,
                    pushes: 1,
                    arg: u64::from(sym.0),
                });
                continue;
            }

            match op {
                Op::GetLocal(cur_slot)
                    if pc + 8 < chunk.code.len()
                        && (1..=8).all(|k| !is_chunk_target[pc + k])
                        && matches!(chunk.code[pc + 1], Op::Consp)
                        && matches!(chunk.code[pc + 2], Op::JumpIfNil(_))
                        && matches!(chunk.code[pc + 3], Op::GetLocal(c2) if c2 == cur_slot)
                        && matches!(chunk.code[pc + 4], Op::Car)
                        && matches!(chunk.code[pc + 5], Op::PopSetLocal(vs) if vs != cur_slot)
                        && matches!(chunk.code[pc + 6], Op::GetLocal(c3) if c3 == cur_slot)
                        && matches!(chunk.code[pc + 7], Op::Cdr)
                        && matches!(chunk.code[pc + 8], Op::PopSetLocal(c4) if c4 == cur_slot) =>
                {
                    let (Op::JumpIfNil(end_pc), Op::PopSetLocal(var_slot)) =
                        (chunk.code[pc + 2], chunk.code[pc + 5])
                    else {
                        unreachable!();
                    };
                    let out_idx = out_ops.len();
                    out_ops.push(JitOp::ConsStep {
                        cur_slot,
                        var_slot,
                        target: end_pc,
                    });
                    caller_jumps.push(out_idx);
                    uses_cons = true;
                    skip_bc = 8;
                }
                Op::GetLocal(acc)
                    if pc + 9 < chunk.code.len()
                        && (1..=9).all(|k| !is_chunk_target[pc + k])
                        && matches!(chunk.code[pc + 1], Op::GetLocal(_))
                        && matches!(chunk.code[pc + 2], Op::GetLocal(_))
                        && matches!(chunk.code[pc + 3], Op::Aref)
                        && matches!(chunk.code[pc + 4], Op::GetLocal(_))
                        && matches!(chunk.code[pc + 5], Op::GetLocal(_))
                        && matches!(chunk.code[pc + 6], Op::Aref)
                        && matches!(chunk.code[pc + 7], Op::Mul2)
                        && matches!(chunk.code[pc + 8], Op::Add2)
                        && matches!(chunk.code[pc + 9], Op::PopSetLocal(a2) if a2 == acc)
                        && {
                            matches!(
                                (chunk.code[pc + 2], chunk.code[pc + 5]),
                                (Op::GetLocal(i1), Op::GetLocal(i2)) if i1 == i2
                            )
                        } =>
                {
                    let (Op::GetLocal(vec_a), Op::GetLocal(idx), Op::GetLocal(vec_b)) = (
                        chunk.code[pc + 1],
                        chunk.code[pc + 2],
                        chunk.code[pc + 4],
                    ) else {
                        unreachable!();
                    };
                    out_ops.push(JitOp::FusedArefMulAddLocal {
                        acc,
                        vec_a,
                        vec_b,
                        idx,
                    });
                    skip_bc = 9;
                }
                Op::Const(idx) if !is_inline_jit_const(*chunk.consts.get(idx as usize)?) => {
                    out_ops.push(JitOp::HostCall {
                        kind: host_op::GET_CONST as u16,
                        argc: 0,
                        pushes: 1,
                        arg: (u64::from(bc_idx) << 32) | u64::from(idx),
                    });
                }
                Op::GetGlobal(sym) => {
                    out_ops.push(JitOp::GetGlobal(sym.0));
                }
                Op::SetGlobal(sym) => out_ops.push(JitOp::SetGlobal(sym.0)),
                Op::GetGlobalFn(sym) => out_ops.push(JitOp::HostCall {
                    kind: host_op::GET_GLOBAL_FN as u16,
                    argc: 0,
                    pushes: 1,
                    arg: u64::from(sym.0),
                }),
                Op::GetSetfFn(sym) => out_ops.push(JitOp::HostCall {
                    kind: host_op::GET_SETF_FN as u16,
                    argc: 0,
                    pushes: 1,
                    arg: u64::from(sym.0),
                }),
                Op::BindMultipleValues(n_vars) => {
                    if n_vars == 0 {
                        out_ops.push(JitOp::ClearMV);
                        out_ops.push(JitOp::Pop);
                    } else if n_vars == 1 {
                        out_ops.push(JitOp::BindMV1);
                    } else {
                        out_ops.push(JitOp::HostCall {
                            kind: host_op::BIND_MV_STASH as u16,
                            argc: 1,
                            pushes: 1,
                            arg: 0,
                        });
                        for i in 1..n_vars {
                            out_ops.push(JitOp::HostCall {
                                kind: host_op::BIND_MV_SLOT as u16,
                                argc: 0,
                                pushes: 1,
                                arg: u64::from(i),
                            });
                        }
                    }
                }
                Op::BoxLocal(slot) => {
                    out_ops.push(JitOp::GetLocal(slot));
                    out_ops.push(JitOp::HostCall {
                        kind: host_op::BOX_LOCAL as u16,
                        argc: 1,
                        pushes: 1,
                        arg: 0,
                    });
                    out_ops.push(JitOp::PopSetLocal(slot));
                }
                Op::GetCellLocal(slot) => out_ops.push(JitOp::GetCellLocal(slot)),
                Op::SetCellLocal(slot) => out_ops.push(JitOp::SetCellLocal(slot)),
                Op::GetUpval(u) => {
                    if pc + 3 < chunk.code.len()
                        && !is_chunk_target[pc + 1]
                        && !is_chunk_target[pc + 2]
                        && !is_chunk_target[pc + 3]
                        && let Op::Const(c_idx) = chunk.code[pc + 1]
                        && matches!(chunk.code[pc + 2], Op::Add2)
                        && chunk.code[pc + 3] == Op::SetUpval(u)
                        && let Some(&imm) = chunk.consts.get(c_idx as usize)
                        && imm.as_fixnum().is_some()
                    {
                        out_ops.push(JitOp::AddConstUpval { up_idx: u, imm });
                        skip_bc = 3;
                    } else if chunk.flat_upvals {
                        out_ops.push(JitOp::GetFlatUpval(u));
                    } else {
                        out_ops.push(JitOp::GetUpval(u));
                    }
                }
                Op::SetUpval(u) => out_ops.push(JitOp::SetUpval(u)),
                Op::MakeClosure(p_idx) => {
                    let proto = chunk.closure_protos.get(p_idx as usize)?;
                    let p_bc = proto.bc_idx;
                    let _ = self.compile_and_merge_jit_callee(
                        p_bc,
                        visiting,
                        &mut callees,
                        &mut gfs,
                        &mut uses_cons,
                        &mut uses_floats,
                    );
                    if proto.captures.is_empty() && proto.name.is_none() {
                        out_ops.push(JitOp::Const(Value::from_function(2, p_bc)));
                        continue;
                    }
                    let mut local_argc = 0_u8;
                    for &cap in &proto.captures {
                        if let CaptureSrc::LocalCell(s) = cap {
                            if local_argc >= 16 {
                                return None;
                            }
                            out_ops.push(JitOp::GetLocal(s));
                            local_argc += 1;
                        }
                    }
                    out_ops.push(JitOp::HostCall {
                        kind: host_op::MAKE_CLOSURE as u16,
                        argc: local_argc,
                        pushes: 1,
                        arg: (u64::from(bc_idx) << 32) | u64::from(p_idx),
                    });
                }
                Op::ClearMV => out_ops.push(JitOp::ClearMV),
                Op::CallIndirect(argc) => {
                    if argc <= 8 {
                        uses_cons = true;
                        uses_floats = true;
                        out_ops.push(JitOp::CallIndirect(argc));
                    } else if argc < 16 {
                        out_ops.push(JitOp::HostCall {
                            kind: host_op::CALL_INDIRECT as u16,
                            argc: argc + 1,
                            pushes: 1,
                            arg: 0,
                        });
                    } else {
                        return None;
                    }
                }
                Op::RaiseTypeError => {
                    out_ops.push(JitOp::HostCall {
                        kind: host_op::RAISE_TYPE_ERROR as u16,
                        argc: 1,
                        pushes: 0,
                        arg: 0,
                    });
                    out_ops.push(JitOp::Nil);
                    out_ops.push(JitOp::Return);
                }
                Op::SetCar => {
                    uses_cons = true;
                    out_ops.push(JitOp::SetCar);
                }
                Op::SetCdr => {
                    uses_cons = true;
                    out_ops.push(JitOp::SetCdr);
                }
                Op::SetGethash => out_ops.push(JitOp::HostCall {
                    kind: host_op::SET_GETHASH as u16,
                    argc: 3,
                    pushes: 1,
                    arg: 0,
                }),
                Op::SlotSet(sym) => out_ops.push(JitOp::HostCall {
                    kind: host_op::SLOT_SET as u16,
                    argc: 2,
                    pushes: 1,
                    arg: u64::from(sym.0),
                }),
                Op::InstanceSlotGet(slot_idx) => out_ops.push(JitOp::InstanceSlotGet(slot_idx)),
                Op::InstanceSlotSet {
                    cid,
                    slot_idx,
                    slot_sym,
                } => out_ops.push(JitOp::InstanceSlotSet {
                    slot_idx,
                    expected_cid: cid,
                    slot_sym_raw: slot_sym.0,
                }),
                Op::InstanceOfP(cid) => out_ops.push(JitOp::InstanceOfP(cid)),
                Op::CallSetfFn { sym, argc } => {
                    if argc >= 16 {
                        return None;
                    }
                    out_ops.push(JitOp::HostCall {
                        kind: host_op::CALL_SETF_FN as u16,
                        argc: argc + 1,
                        pushes: 1,
                        arg: u64::from(sym.0),
                    });
                }
                Op::CollectMV => out_ops.push(JitOp::HostCall {
                    kind: host_op::COLLECT_MV as u16,
                    argc: 1,
                    pushes: 1,
                    arg: 0,
                }),
                Op::NthValueConst(idx) => out_ops.push(JitOp::HostCall {
                    kind: host_op::NTH_VALUE_CONST as u16,
                    argc: 1,
                    pushes: 1,
                    arg: u64::from(idx),
                }),
                Op::TypepConst(idx) => {
                    let ty_val = chunk.consts.get(idx as usize).copied();
                    let cl_pkg = self.heap.symbols.find_package("COMMON-LISP");
                    let inline_op = ty_val
                        .and_then(rucl_core::Value::as_symbol_raw)
                        .and_then(|s| {
                            let sym = SymbolId(s);
                            match self.heap.symbols.name(sym) {
                                "FUNCTION" => Some(JitOp::Functionp),
                                "CHARACTER" => Some(JitOp::Characterp),
                                "STRING" => Some(JitOp::Stringp),
                                "SYMBOL" => Some(JitOp::Symbolp),
                                "CONS" => Some(JitOp::Consp),
                                "LIST" => Some(JitOp::Listp),
                                "ATOM" => Some(JitOp::Atom),
                                "NULL" => Some(JitOp::Not),
                                _ => {
                                    if cl_pkg.is_some_and(|p| self.heap.symbols.get(sym).package == p)
                                    {
                                        None
                                    } else {
                                        self.class_by_name
                                            .get(&sym)
                                            .map(|cid| JitOp::InstanceOfP(cid.0))
                                    }
                                }
                            }
                        });
                    if let Some(op) = inline_op {
                        out_ops.push(op);
                    } else if let Some(ty) = ty_val
                        && let Ok(items) = self.heap.list_to_vec(ty)
                        && items.len() >= 2
                        && let Some(head_raw) = items[0].as_symbol_raw()
                        && cl_pkg.is_some_and(|p| self.heap.symbols.get(SymbolId(head_raw)).package == p)
                        && self.heap.symbols.name(SymbolId(head_raw)) == "OR"
                        && let Some(cids) = items[1..]
                            .iter()
                            .map(|v| {
                                let sr = v.as_symbol_raw()?;
                                let sym = SymbolId(sr);
                                if cl_pkg.is_some_and(|p| self.heap.symbols.get(sym).package == p) {
                                    return None;
                                }
                                self.class_by_name.get(&sym).map(|cid| cid.0)
                            })
                            .collect::<Option<Vec<u32>>>()
                    {
                        let mut true_jumps = Vec::with_capacity(cids.len());
                        for (i, cid) in cids.iter().enumerate() {
                            if i + 1 < cids.len() {
                                out_ops.push(JitOp::Dup);
                                out_ops.push(JitOp::InstanceOfP(*cid));
                                true_jumps.push(out_ops.len());
                                out_ops.push(JitOp::JumpIfTruthy(0));
                            } else {
                                out_ops.push(JitOp::InstanceOfP(*cid));
                            }
                        }
                        let j_done = out_ops.len();
                        out_ops.push(JitOp::Jump(0));
                        let lbl_true = out_ops.len();
                        out_ops.push(JitOp::Pop);
                        out_ops.push(JitOp::True);
                        let lbl_done = out_ops.len();
                        for j in true_jumps {
                            direct_out_jumps.push((j, lbl_true));
                        }
                        direct_out_jumps.push((j_done, lbl_done));
                    } else {
                        out_ops.push(JitOp::HostCall {
                            kind: host_op::TYPEP_CONST as u16,
                            argc: 1,
                            pushes: 1,
                            arg: (u64::from(bc_idx) << 32) | u64::from(idx),
                        });
                    }
                }
                Op::AssertFail(idx) => {
                    out_ops.push(JitOp::HostCall {
                        kind: host_op::ASSERT_FAIL as u16,
                        argc: 0,
                        pushes: 1,
                        arg: (u64::from(bc_idx) << 32) | u64::from(idx),
                    });
                }
                Op::SignalCondition(argc) => {
                    if argc > 16 {
                        return None;
                    }
                    out_ops.push(JitOp::HostCall {
                        kind: host_op::SIGNAL_CONDITION as u16,
                        argc,
                        pushes: 1,
                        arg: 0,
                    });
                }
                Op::BindDynamic(sym) => out_ops.push(JitOp::BindDynamic(sym.0)),
                Op::UnbindDynamic(n) => out_ops.push(JitOp::UnbindDynamic(n)),
                Op::ReturnFromNonLocal(sym) => {
                    out_ops.push(JitOp::HostCall {
                        kind: host_op::RETURN_FROM_NON_LOCAL as u16,
                        argc: 1,
                        pushes: 0,
                        arg: u64::from(sym.0),
                    });
                    out_ops.push(JitOp::Nil);
                    out_ops.push(JitOp::Return);
                }
                Op::PushMV => {
                    out_ops.push(JitOp::HostCall {
                        kind: host_op::PUSH_MV as u16,
                        argc: 1,
                        pushes: 1,
                        arg: 0,
                    });
                    out_ops.push(JitOp::HostCall {
                        kind: host_op::TAKE_MV_PAIR as u16,
                        argc: 0,
                        pushes: 1,
                        arg: 0,
                    });
                }
                Op::PopMV => out_ops.push(JitOp::HostCall {
                    kind: host_op::POP_MV as u16,
                    argc: 2,
                    pushes: 1,
                    arg: 0,
                }),
                Op::ApplyCollectedMV(argc) => {
                    if argc >= 16 {
                        return None;
                    }
                    out_ops.push(JitOp::HostCall {
                        kind: host_op::APPLY_COLLECTED_MV as u16,
                        argc: argc + 1,
                        pushes: 1,
                        arg: 0,
                    });
                }
                Op::SetSlotDynamic => out_ops.push(JitOp::HostCall {
                    kind: host_op::SET_SLOT_DYN as u16,
                    argc: 3,
                    pushes: 1,
                    arg: 0,
                }),
                Op::SetSubseq(has_end) => {
                    let pops = if has_end { 4 } else { 3 };
                    out_ops.push(JitOp::HostCall {
                        kind: host_op::SET_SUBSEQ as u16,
                        argc: pops,
                        pushes: 1,
                        arg: u64::from(has_end),
                    });
                    out_ops.push(JitOp::HostCall {
                        kind: host_op::TAKE_MV_PAIR as u16,
                        argc: 0,
                        pushes: 1,
                        arg: 0,
                    });
                }
                Op::SetFillPointer => out_ops.push(JitOp::HostCall {
                    kind: host_op::SET_FILL_POINTER as u16,
                    argc: 2,
                    pushes: 1,
                    arg: 0,
                }),
                Op::FillPointer => out_ops.push(JitOp::FillPointer),
                Op::VectorPush2 => out_ops.push(JitOp::HostCall {
                    kind: host_op::VECTOR_PUSH2 as u16,
                    argc: 2,
                    pushes: 1,
                    arg: 0,
                }),
                Op::VectorPushExtend(has_ext) => out_ops.push(JitOp::HostCall {
                    kind: host_op::VECTOR_PUSH_EXTEND as u16,
                    argc: if has_ext { 3 } else { 2 },
                    pushes: 1,
                    arg: 0,
                }),
                Op::Gethash(has_default) => out_ops.push(JitOp::HostCall {
                    kind: host_op::GETHASH as u16,
                    argc: if has_default { 3 } else { 2 },
                    pushes: 1,
                    arg: 0,
                }),
                Op::Values(argc) => {
                    if argc > 16 {
                        return None;
                    }
                    out_ops.push(JitOp::HostCall {
                        kind: host_op::VALUES as u16,
                        argc,
                        pushes: 1,
                        arg: 0,
                    });
                }
                Op::ConcatStr(argc) => {
                    if argc > 16 {
                        return None;
                    }
                    out_ops.push(JitOp::HostCall {
                        kind: host_op::CONCAT_STR as u16,
                        argc,
                        pushes: 1,
                        arg: 0,
                    });
                }
                Op::Subseq(has_end) => out_ops.push(JitOp::Subseq { has_end }),
                Op::Nreverse => out_ops.push(JitOp::Nreverse),
                Op::Reverse => out_ops.push(JitOp::HostCall {
                    kind: host_op::REVERSE as u16,
                    argc: 1,
                    pushes: 1,
                    arg: 0,
                }),
                Op::CopyList => out_ops.push(JitOp::HostCall {
                    kind: host_op::COPY_LIST as u16,
                    argc: 1,
                    pushes: 1,
                    arg: 0,
                }),
                Op::SetSymbolValue => out_ops.push(JitOp::HostCall {
                    kind: host_op::SET_SYMBOL_VALUE as u16,
                    argc: 2,
                    pushes: 1,
                    arg: 0,
                }),
                other => {
                    let jit_op = map_simple_jit_op(chunk, other)?;
                    if matches!(
                        jit_op,
                        JitOp::Cons
                            | JitOp::Member2
                            | JitOp::Assoc
                            | JitOp::RassocEqP
                            | JitOp::Cadr
                            | JitOp::Caddr
                    ) || matches!(jit_op, JitOp::Const(v) if v.is_cons())
                    {
                        uses_cons = true;
                    }
                    if matches!(
                        jit_op,
                        JitOp::Add2
                            | JitOp::Sub2
                            | JitOp::Mul2
                            | JitOp::Div2
                            | JitOp::AddLocalLocal { .. }
                            | JitOp::SubLocalLocal { .. }
                            | JitOp::AddLocalConst { .. }
                            | JitOp::SubLocalConst { .. }
                            | JitOp::AddAssignLocal { .. }
                            | JitOp::AddConstAssignLocal { .. }
                            | JitOp::SubConstAssignLocal { .. }
                            | JitOp::Const(_)
                    ) {
                        uses_floats = true;
                    }
                    if prev_inlined_pure_not
                        && !is_chunk_target[pc]
                        && matches!(jit_op, JitOp::JumpIfNil(_) | JitOp::JumpIfTruthy(_))
                        && out_ops.last() == Some(&JitOp::Not)
                    {
                        out_ops.pop();
                        pc_to_out[pc] = out_ops.len() as u32;
                        let inverted = match jit_op {
                            JitOp::JumpIfNil(t) => JitOp::JumpIfTruthy(t),
                            JitOp::JumpIfTruthy(t) => JitOp::JumpIfNil(t),
                            _ => unreachable!(),
                        };
                        caller_jumps.push(out_ops.len());
                        out_ops.push(inverted);
                        continue;
                    }
                    if jit_op.branch_target().is_some() {
                        caller_jumps.push(out_ops.len());
                    }
                    out_ops.push(jit_op);
                }
            }
        }

        pc_to_out[chunk.code.len()] = out_ops.len() as u32;
        for j in caller_jumps {
            let old_t = out_ops[j].branch_target()? as usize;
            let new_t = *pc_to_out.get(old_t)?;
            remap_jit_branch_target(&mut out_ops[j], new_t);
        }
        for (j, target_out) in direct_out_jumps {
            remap_jit_branch_target(&mut out_ops[j], target_out as u32);
        }
        Some(LoweredJitOps {
            ops: out_ops,
            callees,
            gfs,
            uses_cons,
            uses_floats,
        })
    }
}

/// Lower a pure Tier-1 `BytecodeChunk` into native executable machine code via `rucl-jit`.
///
/// Returns `None` cleanly whenever an opcode or constant requires Tier-1 runtime/heap support.
#[must_use]
pub fn compile_chunk_to_jit(chunk: &BytecodeChunk) -> Option<Arc<JitCode>> {
    let (min_arity, max_arity) = jit_min_max_arity(chunk)?;
    if chunk.code.is_empty()
        || chunk.has_prologue_box
        || chunk.has_dyn_prologue
        || !chunk.closure_protos.is_empty()
    {
        return None;
    }
    let mut ops = Vec::with_capacity(chunk.code.len());
    for &op in &chunk.code {
        ops.push(map_simple_jit_op(chunk, op)?);
    }
    compile_jit_with_opts(
        &JitProgram {
            arity: max_arity,
            ops,
        },
        min_arity,
        chunk.safety_zero,
    )
}

#[inline(always)]
fn chunk_const(
    chunks: &[BytecodeChunk],
    root_chunk: Option<&BytecodeChunk>,
    cur_slot: Option<u32>,
    idx: u32,
) -> Value {
    match cur_slot {
        None => root_chunk.expect("root chunk").consts[idx as usize],
        Some(bi) => chunks[bi as usize].consts[idx as usize],
    }
}

fn leads_directly_to_return(code: &[Op], mut pc: usize) -> bool {
    for _ in 0..8 {
        match code.get(pc) {
            Some(Op::Return) => return true,
            Some(Op::TrimLocals(_)) => pc += 1,
            Some(Op::Jump(target)) => pc = *target as usize,
            _ => return false,
        }
    }
    false
}

fn no_mid_targets(is_target: &[bool], start: usize, len: usize) -> bool {
    ((start + 1)..(start + len)).all(|idx| !is_target[idx])
}

fn remap_block_exits(exits: &mut [BlockExit], old_to_new: &[u32]) {
    let max_pc = old_to_new.len().saturating_sub(1);
    for exit in exits {
        exit.start_pc = old_to_new[(exit.start_pc as usize).min(max_pc)];
        exit.end_pc = old_to_new[(exit.end_pc as usize).min(max_pc)];
        exit.exit_pc = old_to_new[(exit.exit_pc as usize).min(max_pc)];
    }
}

fn strip_unreachable(
    code: &mut Vec<Op>,
    block_exits: &mut [BlockExit],
    debug_info: Option<&mut DebugInfo>,
) -> bool {
    let len = code.len();
    if len == 0 {
        return false;
    }
    let mut reachable = vec![false; len];
    let mut work = Vec::with_capacity(16);
    reachable[0] = true;
    work.push(0_usize);
    while let Some(pc) = work.pop() {
        let op = code[pc];
        if !matches!(
            op,
            Op::Jump(_)
                | Op::TailCallSelf(_)
                | Op::Return
                | Op::RaiseTypeError
                | Op::AssertFail(_)
                | Op::SignalCondition(_)
                | Op::ReturnFromNonLocal(_)
        ) && pc + 1 < len
            && !reachable[pc + 1]
        {
            reachable[pc + 1] = true;
            work.push(pc + 1);
        }
        if let Some(t) = op.branch_target() {
            let target = t as usize;
            if target < len && !reachable[target] {
                reachable[target] = true;
                work.push(target);
            }
        }
        let pc_u32 = pc as u32;
        for exit in block_exits.iter() {
            let target = exit.exit_pc as usize;
            if exit.start_pc <= pc_u32 && pc_u32 < exit.end_pc && target < len && !reachable[target]
            {
                reachable[target] = true;
                work.push(target);
            }
        }
    }
    if reachable.iter().all(|&r| r) {
        return false;
    }
    let mut out = Vec::with_capacity(len);
    let mut old_to_new = vec![0_u32; len + 1];
    for (pc, &op) in code.iter().enumerate() {
        old_to_new[pc] = out.len() as u32;
        if reachable[pc] {
            out.push(op);
        }
    }
    old_to_new[len] = out.len() as u32;
    for op in &mut out {
        op.remap_target(&old_to_new);
    }
    remap_block_exits(block_exits, &old_to_new);
    if let Some(info) = debug_info {
        info.remap_pcs(&old_to_new);
    }
    *code = out;
    true
}

/// Peephole optimizer pass preserving jump targets while stripping dead blocks and fusing hot paths.
pub fn optimize_chunk(chunk: &mut BytecodeChunk) {
    optimize_chunk_with(chunk, true);
}

fn fold_const_binop(consts: &mut Vec<Value>, a_idx: u32, b_idx: u32, op: Op) -> Option<Op> {
    let a = *consts.get(a_idx as usize)?;
    let b = *consts.get(b_idx as usize)?;
    if let (Some(x), Some(y)) = (a.as_fixnum(), b.as_fixnum()) {
        const MIN_FIX: i64 = -(1_i64 << 59);
        const MAX_FIX: i64 = (1_i64 << 59) - 1;
        let push_fix = |consts: &mut Vec<Value>, v: i64| -> Option<Op> {
            if (MIN_FIX..=MAX_FIX).contains(&v) {
                let idx = consts.len() as u32;
                consts.push(Value::from_fixnum(v));
                Some(Op::Const(idx))
            } else {
                None
            }
        };
        let push_bool = |cond: bool| -> Op {
            if cond { Op::True } else { Op::Nil }
        };
        return match op {
            Op::Add2 => x.checked_add(y).and_then(|v| push_fix(consts, v)),
            Op::Sub2 => x.checked_sub(y).and_then(|v| push_fix(consts, v)),
            Op::Mul2 => x.checked_mul(y).and_then(|v| push_fix(consts, v)),
            Op::Mod2 if y != 0 => push_fix(consts, x.rem_euclid(y)),
            Op::Rem2 if y != 0 => push_fix(consts, x % y),
            Op::Logand2 => push_fix(consts, x & y),
            Op::Logior2 => push_fix(consts, x | y),
            Op::Logxor2 => push_fix(consts, x ^ y),
            Op::Ash if (-59..=59).contains(&y) => {
                if y >= 0 {
                    x.checked_shl(y as u32).and_then(|v| push_fix(consts, v))
                } else {
                    push_fix(consts, x >> ((-y) as u32))
                }
            }
            Op::Lt2 => Some(push_bool(x < y)),
            Op::Le2 => Some(push_bool(x <= y)),
            Op::Gt2 => Some(push_bool(x > y)),
            Op::Ge2 => Some(push_bool(x >= y)),
            Op::NumEq2 | Op::Eq2 | Op::Eql2 => Some(push_bool(x == y)),
            _ => None,
        };
    }
    None
}

fn fold_const_unop(consts: &mut Vec<Value>, val: Value, op: Op) -> Option<Op> {
    let push_bool = |cond: bool| if cond { Op::True } else { Op::Nil };
    match op {
        Op::Not => Some(push_bool(val.is_nil())),
        Op::Zerop => val.as_fixnum().map(|n| push_bool(n == 0)),
        Op::Minusp => val.as_fixnum().map(|n| push_bool(n < 0)),
        Op::Plusp => val.as_fixnum().map(|n| push_bool(n > 0)),
        Op::Abs => val.as_fixnum().and_then(|n| {
            let abs = n.checked_abs()?;
            if (-(1_i64 << 59)..=(1_i64 << 59) - 1).contains(&abs) {
                let idx = consts.len() as u32;
                consts.push(Value::from_fixnum(abs));
                Some(Op::Const(idx))
            } else {
                None
            }
        }),
        Op::Integerp => Some(push_bool(val.is_fixnum())),
        Op::Symbolp => Some(push_bool(val.is_symbol())),
        Op::Consp => Some(push_bool(val.is_cons())),
        Op::Listp => Some(push_bool(val.is_nil() || val.is_cons())),
        Op::Atom => Some(push_bool(!val.is_cons())),
        _ => None,
    }
}

pub fn optimize_chunk_with(chunk: &mut BytecodeChunk, allow_self_call: bool) {
    enum PeepholeAction {
        Emit(Op, usize),
        Delete(usize),
    }

    for _ in 0..4 {
        let mut changed = false;

        // Pass 1 (length-preserving): self-tail-call detection, jump threading, jump-to-return.
        let len = chunk.code.len();
        for i in 0..len {
            match chunk.code[i] {
                Op::CallGlobal { sym, argc }
                    if allow_self_call
                        && chunk.name == Some(sym)
                        && chunk.param_spec.is_none()
                        && !chunk.has_prologue_box
                        && !chunk.has_dyn_prologue
                        && u16::from(argc) == chunk.arity
                        && leads_directly_to_return(&chunk.code, i + 1) =>
                {
                    chunk.code[i] = Op::TailCallSelf(argc);
                    changed = true;
                }
                Op::CallSelf(argc)
                    if chunk.param_spec.is_none()
                        && !chunk.has_prologue_box
                        && !chunk.has_dyn_prologue
                        && u16::from(argc) == chunk.arity
                        && leads_directly_to_return(&chunk.code, i + 1) =>
                {
                    chunk.code[i] = Op::TailCallSelf(argc);
                    changed = true;
                }
                Op::Jump(mut t) => {
                    let orig = t;
                    for _ in 0..8 {
                        match chunk.code.get(t as usize) {
                            Some(Op::Jump(next)) if *next != t => t = *next,
                            Some(Op::Return) => {
                                chunk.code[i] = Op::Return;
                                changed = true;
                                break;
                            }
                            _ => {
                                if t != orig {
                                    chunk.code[i] = Op::Jump(t);
                                    changed = true;
                                }
                                break;
                            }
                        }
                    }
                }
                _ => {
                    // Thread conditional jumps through unconditional `Jump(next)` trampolines.
                    if let Some(mut t) = chunk.code[i].branch_target() {
                        let orig = t;
                        for _ in 0..8 {
                            match chunk.code.get(t as usize) {
                                Some(Op::Jump(next)) if *next != t => t = *next,
                                _ => break,
                            }
                        }
                        if t != orig {
                            chunk.code[i].set_branch_target(t);
                            changed = true;
                        }
                    }
                }
            }
        }

        if strip_unreachable(
            &mut chunk.code,
            &mut chunk.block_exits,
            chunk.debug_info.as_deref_mut(),
        ) {
            changed = true;
        }

        // Pass 2: collect all jump targets, then apply branch peepholes, dead push-pop deletion,
        // and contiguous superinstruction fusion without swallowing any intermediate target.
        let len = chunk.code.len();
        let mut is_target = vec![false; len + 1];
        for op in &chunk.code {
            if let Some(t) = op.branch_target()
                && (t as usize) < is_target.len()
            {
                is_target[t as usize] = true;
            }
        }
        for exit in &chunk.block_exits {
            for &pc_u32 in &[exit.start_pc, exit.end_pc, exit.exit_pc] {
                if (pc_u32 as usize) < is_target.len() {
                    is_target[pc_u32 as usize] = true;
                }
            }
        }

        let mut out = Vec::with_capacity(len);
        let mut old_to_new = vec![0_u32; len + 1];
        let mut i = 0_usize;
        let code = chunk.code.clone();
        while i < len {
            let new_pc = out.len() as u32;
            let action = if i + 6 <= len && no_mid_targets(&is_target, i, 6) {
                match &code[i..i + 6] {
                    [
                        Op::GetLocal(dst),
                        Op::GetLocal(rhs),
                        Op::Add2,
                        Op::SetLocal(dst2),
                        Op::ClearMV,
                        Op::Pop,
                    ] if dst == dst2 => Some(PeepholeAction::Emit(
                        Op::AddAssignLocal {
                            dst: *dst,
                            rhs: *rhs,
                        },
                        6,
                    )),
                    [
                        Op::GetLocal(dst),
                        Op::Const(c),
                        Op::Add2,
                        Op::SetLocal(dst2),
                        Op::ClearMV,
                        Op::Pop,
                    ] if dst == dst2 => Some(PeepholeAction::Emit(
                        Op::AddConstAssignLocal {
                            dst: *dst,
                            const_idx: *c,
                        },
                        6,
                    )),
                    [
                        Op::GetLocal(dst),
                        Op::Const(c),
                        Op::Sub2,
                        Op::SetLocal(dst2),
                        Op::ClearMV,
                        Op::Pop,
                    ] if dst == dst2 => Some(PeepholeAction::Emit(
                        Op::SubConstAssignLocal {
                            dst: *dst,
                            const_idx: *c,
                        },
                        6,
                    )),
                    _ => None,
                }
            } else {
                None
            }
            .or_else(|| {
                if i + 5 <= len && no_mid_targets(&is_target, i, 5) {
                match &code[i..i + 5] {
                    [
                        Op::GetLocal(dst),
                        Op::GetLocal(rhs),
                        Op::Add2,
                        Op::SetLocal(dst2),
                        Op::Pop,
                    ] if dst == dst2 => Some(PeepholeAction::Emit(
                        Op::AddAssignLocal {
                            dst: *dst,
                            rhs: *rhs,
                        },
                        5,
                    )),
                    [
                        Op::GetLocal(dst),
                        Op::Const(c),
                        Op::Add2,
                        Op::SetLocal(dst2),
                        Op::Pop,
                    ] if dst == dst2 => Some(PeepholeAction::Emit(
                        Op::AddConstAssignLocal {
                            dst: *dst,
                            const_idx: *c,
                        },
                        5,
                    )),
                    [
                        Op::GetLocal(dst),
                        Op::Const(c),
                        Op::Sub2,
                        Op::SetLocal(dst2),
                        Op::Pop,
                    ] if dst == dst2 => Some(PeepholeAction::Emit(
                        Op::SubConstAssignLocal {
                            dst: *dst,
                            const_idx: *c,
                        },
                        5,
                    )),
                    _ => None,
                }
            } else {
                None
            }
            })
            .or_else(|| {
                if i + 4 <= len && no_mid_targets(&is_target, i, 4) {
                    match &code[i..i + 4] {
                        [
                            Op::GetLocal(lhs),
                            Op::GetLocal(rhs),
                            cmp,
                            Op::JumpIfNil(target),
                        ] => match cmp {
                            Op::Le2 => Some(PeepholeAction::Emit(
                                Op::JumpIfNotLeLocal {
                                    lhs: *lhs,
                                    rhs: *rhs,
                                    target: *target,
                                },
                                4,
                            )),
                            Op::Lt2 => Some(PeepholeAction::Emit(
                                Op::JumpIfNotLtLocal {
                                    lhs: *lhs,
                                    rhs: *rhs,
                                    target: *target,
                                },
                                4,
                            )),
                            Op::Ge2 => Some(PeepholeAction::Emit(
                                Op::JumpIfNotGeLocal {
                                    lhs: *lhs,
                                    rhs: *rhs,
                                    target: *target,
                                },
                                4,
                            )),
                            Op::Gt2 => Some(PeepholeAction::Emit(
                                Op::JumpIfNotGtLocal {
                                    lhs: *lhs,
                                    rhs: *rhs,
                                    target: *target,
                                },
                                4,
                            )),
                            _ => None,
                        },
                        [Op::GetLocal(lhs), Op::Const(c), cmp, Op::JumpIfNil(target)] => {
                            match cmp {
                                Op::Le2 => Some(PeepholeAction::Emit(
                                    Op::JumpIfNotLeLocalConst {
                                        lhs: *lhs,
                                        const_idx: *c,
                                        target: *target,
                                    },
                                    4,
                                )),
                                Op::Lt2 => Some(PeepholeAction::Emit(
                                    Op::JumpIfNotLtLocalConst {
                                        lhs: *lhs,
                                        const_idx: *c,
                                        target: *target,
                                    },
                                    4,
                                )),
                                Op::Ge2 => Some(PeepholeAction::Emit(
                                    Op::JumpIfNotGeLocalConst {
                                        lhs: *lhs,
                                        const_idx: *c,
                                        target: *target,
                                    },
                                    4,
                                )),
                                Op::Gt2 => Some(PeepholeAction::Emit(
                                    Op::JumpIfNotGtLocalConst {
                                        lhs: *lhs,
                                        const_idx: *c,
                                        target: *target,
                                    },
                                    4,
                                )),
                                _ => None,
                            }
                        }
                        _ => None,
                    }
                } else {
                    None
                }
            })
            .or_else(|| {
                if i + 3 <= len && no_mid_targets(&is_target, i, 3) {
                    match &code[i..i + 3] {
                        [Op::GetLocal(lhs), Op::GetLocal(rhs), Op::Add2] => {
                            Some(PeepholeAction::Emit(
                                Op::AddLocalLocal {
                                    lhs: *lhs,
                                    rhs: *rhs,
                                },
                                3,
                            ))
                        }
                        [Op::GetLocal(lhs), Op::GetLocal(rhs), Op::Sub2] => {
                            Some(PeepholeAction::Emit(
                                Op::SubLocalLocal {
                                    lhs: *lhs,
                                    rhs: *rhs,
                                },
                                3,
                            ))
                        }
                        [Op::GetLocal(slot), Op::Const(c), Op::Add2] => Some(PeepholeAction::Emit(
                            Op::AddLocalConst {
                                slot: *slot,
                                const_idx: *c,
                            },
                            3,
                        )),
                        [Op::GetLocal(slot), Op::Const(c), Op::Sub2] => Some(PeepholeAction::Emit(
                            Op::SubLocalConst {
                                slot: *slot,
                                const_idx: *c,
                            },
                            3,
                        )),
                        [Op::SetLocal(slot), Op::ClearMV, Op::Pop] => {
                            Some(PeepholeAction::Emit(Op::PopSetLocal(*slot), 3))
                        }
                        [Op::Const(a), Op::Const(b), op] => {
                            fold_const_binop(&mut chunk.consts, *a, *b, *op)
                                .map(|folded| PeepholeAction::Emit(folded, 3))
                        }
                        _ => None,
                    }
                } else {
                    None
                }
            })
            .or_else(|| {
                if i + 2 <= len && no_mid_targets(&is_target, i, 2) {
                    match &code[i..i + 2] {
                        [Op::Nil | Op::True | Op::Const(_) | Op::GetLocal(_), Op::Pop]
                        | [Op::True, Op::JumpIfNil(_)]
                        | [Op::Nil, Op::JumpIfTruthy(_)] => Some(PeepholeAction::Delete(2)),
                        [Op::SetLocal(slot), Op::Pop] => {
                            Some(PeepholeAction::Emit(Op::PopSetLocal(*slot), 2))
                        }
                        [Op::SetElem(k), Op::ClearMV] => {
                            Some(PeepholeAction::Emit(Op::SetElem(*k), 2))
                        }
                        [Op::Not, Op::JumpIfNil(target)] => {
                            Some(PeepholeAction::Emit(Op::JumpIfTruthy(*target), 2))
                        }
                        [Op::Not, Op::JumpIfTruthy(target)] => {
                            Some(PeepholeAction::Emit(Op::JumpIfNil(*target), 2))
                        }
                        [Op::JumpIfTruthy(t_next), Op::Jump(t_end)]
                            if *t_next as usize == i + 2 =>
                        {
                            Some(PeepholeAction::Emit(Op::JumpIfNil(*t_end), 2))
                        }
                        [Op::JumpIfNil(t_next), Op::Jump(t_end)] if *t_next as usize == i + 2 => {
                            Some(PeepholeAction::Emit(Op::JumpIfTruthy(*t_end), 2))
                        }
                        [Op::Nil, Op::JumpIfNil(target)] | [Op::True, Op::JumpIfTruthy(target)] => {
                            Some(PeepholeAction::Emit(Op::Jump(*target), 2))
                        }
                        [Op::Const(c), Op::JumpIfNil(target)] => {
                            if chunk.consts.get(*c as usize).is_some_and(|v| v.is_nil()) {
                                Some(PeepholeAction::Emit(Op::Jump(*target), 2))
                            } else {
                                Some(PeepholeAction::Delete(2))
                            }
                        }
                        [Op::Const(c), Op::JumpIfTruthy(target)] => {
                            if chunk.consts.get(*c as usize).is_some_and(|v| !v.is_nil()) {
                                Some(PeepholeAction::Emit(Op::Jump(*target), 2))
                            } else {
                                Some(PeepholeAction::Delete(2))
                            }
                        }
                        [Op::Nil, op] => {
                            fold_const_unop(&mut chunk.consts, Value::NIL, *op)
                                .map(|folded| PeepholeAction::Emit(folded, 2))
                        }
                        [Op::True, op] => {
                            fold_const_unop(&mut chunk.consts, Value::T, *op)
                                .map(|folded| PeepholeAction::Emit(folded, 2))
                        }
                        [Op::Const(c), op] => chunk
                            .consts
                            .get(*c as usize)
                            .copied()
                            .and_then(|v| fold_const_unop(&mut chunk.consts, v, *op))
                            .map(|folded| PeepholeAction::Emit(folded, 2)),
                        _ => None,
                    }
                } else {
                    None
                }
            })
            .or_else(|| {
                matches!(code[i], Op::Jump(t) if t as usize == i + 1)
                    .then_some(PeepholeAction::Delete(1))
            });

            match action {
                Some(PeepholeAction::Emit(op, count)) => {
                    for k in 0..count {
                        old_to_new[i + k] = new_pc;
                    }
                    out.push(op);
                    i += count;
                    changed = true;
                }
                Some(PeepholeAction::Delete(count)) => {
                    for k in 0..count {
                        old_to_new[i + k] = new_pc;
                    }
                    i += count;
                    changed = true;
                }
                None => {
                    old_to_new[i] = new_pc;
                    out.push(code[i]);
                    i += 1;
                }
            }
        }
        old_to_new[len] = out.len() as u32;
        for op in &mut out {
            op.remap_target(&old_to_new);
        }
        remap_block_exits(&mut chunk.block_exits, &old_to_new);
        if let Some(ref mut info) = chunk.debug_info {
            info.remap_pcs(&old_to_new);
        }
        chunk.code = out;
        if !changed {
            break;
        }
    }
    chunk.has_loop = chunk.has_backward_jump();
}

#[allow(dead_code)]
fn _unused_hashmap_check(_: HashMap<u32, u32>) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn method_self_dispatch_not_rewritten_to_tail_call_self() {
        let mut vm = Vm::new();
        vm.eval_str(
            "(defgeneric csp-test (x))
             (defmethod csp-test ((x string)) (list :str x))
             (defmethod csp-test ((x character)) (csp-test (string x)))",
        )
        .unwrap();
        let gf_sym = vm
            .heap
            .symbols
            .find_in(vm.heap.symbols.cl_user_pkg, "CSP-TEST")
            .unwrap();
        let (_, gf_idx) = vm.heap.symbols.get(gf_sym).function.as_function().unwrap();
        let method_closure = vm.generics[gf_idx as usize].methods[1].closure;
        let (_, c_idx) = method_closure.as_function().unwrap();
        let bc_idx = vm.compile_closure_idx(c_idx as usize).unwrap().unwrap();
        assert!(
            !vm.bytecode_chunks[bc_idx as usize]
                .code
                .iter()
                .any(|op| matches!(op, Op::TailCallSelf(_))),
            "Method self-call must dynamically dispatch generic function, not jump to self"
        );
    }

    #[test]
    fn key_and_optional_supplied_p_lower_without_host_call_global() {
        let mut vm = Vm::new();
        vm.eval_str(
            "(progn
               (defun kp-target (x &optional (y 1 y-p) &key (step 2 step-p))
                 (+ x y (if y-p 10 0) step (if step-p 100 0)))
               (defun kp-caller (n s)
                 (let ((acc 0))
                   (dotimes (i n acc)
                     (incf acc (kp-target i i :step s)))))
               (kp-caller 5 3))",
        )
        .unwrap();
        let caller_sym = vm
            .heap
            .symbols
            .find_in(vm.heap.symbols.cl_user_pkg, "KP-CALLER")
            .unwrap();
        let caller_bc = match vm
            .heap
            .symbols
            .get(caller_sym)
            .function
            .as_function()
            .unwrap()
        {
            (2, bc) => bc,
            (0, ci) => vm.compile_closure_idx(ci as usize).unwrap().unwrap(),
            (k, i) => panic!("Unexpected function kind {k} idx {i}"),
        };
        let chunk = vm.bytecode_chunks[caller_bc as usize].clone();
        let mut visiting = Vec::new();
        let lowered = vm
            .lower_chunk_to_jit_ops(caller_bc, &chunk, 0, &mut visiting)
            .expect("lower kp-caller");
        assert!(
            !lowered
                .ops
                .iter()
                .any(|op| matches!(op, JitOp::HostCall { .. })),
            "Expected zero HostCall ops in static &key caller.\nBytecode: {:?}\nJitOps: {:?}",
            chunk.code,
            lowered.ops
        );
    }

    #[test]
    fn global_builtin_call_lowers_to_call_builtin_with_callee_guard() {
        let mut vm = Vm::new();
        vm.eval_str(
            "(progn
               (defun call-rev-jit (s) (string-upcase s))
               (call-rev-jit \"abc\"))",
        )
        .unwrap();
        let sym = vm
            .heap
            .symbols
            .find_in(vm.heap.symbols.cl_user_pkg, "CALL-REV-JIT")
            .unwrap();
        let bc_idx = match vm.heap.symbols.get(sym).function.as_function().unwrap() {
            (2, bc) => bc,
            (0, ci) => vm.compile_closure_idx(ci as usize).unwrap().unwrap(),
            (k, i) => panic!("Unexpected fn {k}:{i}"),
        };
        let chunk = vm.bytecode_chunks[bc_idx as usize].clone();
        let mut visiting = Vec::new();
        let lowered = vm
            .lower_chunk_to_jit_ops(bc_idx, &chunk, 0, &mut visiting)
            .expect("lower call-rev-jit");
        assert!(
            lowered.ops.iter().any(|op| matches!(
                op,
                JitOp::HostCall { kind, .. } if u32::from(*kind) == host_op::CALL_BUILTIN
            )),
            "Expected CALL_BUILTIN lowering, got {:?}",
            lowered.ops
        );
        let rev_sym = vm
            .heap
            .symbols
            .find_in(vm.heap.symbols.cl_pkg, "STRING-UPCASE")
            .unwrap();
        let rev_fn = vm.heap.symbols.get(rev_sym).function;
        assert!(
            lowered.callees.contains(&(rev_sym, rev_fn)),
            "Expected STRING-UPCASE recorded in jit_callees for invalidation"
        );
    }

    #[test]
    fn list_hofs_inline_without_hof_host_calls() {
        let mut vm = Vm::new();
        vm.eval_str(
            "(progn
               (defun hof-every-plus (xs) (every #'plusp xs))
               (defun hof-keep-mod (xs m) (remove-if-not (lambda (x) (= (mod x m) 0)) xs))
               (hof-every-plus '(1 2 3))
               (hof-keep-mod '(1 2 3 4) 2))",
        )
        .unwrap();
        let ev_sym = vm
            .heap
            .symbols
            .find_in(vm.heap.symbols.cl_user_pkg, "HOF-EVERY-PLUS")
            .unwrap();
        let ev_bc = match vm.heap.symbols.get(ev_sym).function.as_function().unwrap() {
            (2, bc) => bc,
            (0, ci) => vm.compile_closure_idx(ci as usize).unwrap().unwrap(),
            (k, i) => panic!("Unexpected fn {k}:{i}"),
        };
        let chunk = vm.bytecode_chunks[ev_bc as usize].clone();
        // Fast path should use Consp/Car/Cdr/Plusp directly (not Op::CallGlobal { sym: EVERY })
        // except on the non-listp sequence fallback branch; and MUST NOT allocate MakeClosure!
        assert!(
            chunk.code.iter().any(|op| matches!(op, Op::Plusp))
                && chunk.code.iter().any(|op| matches!(op, Op::Consp)),
            "Expected EVERY #'PLUSP to inline Plusp + Consp list traversal, got {:?}",
            chunk.code
        );

        let keep_sym = vm
            .heap
            .symbols
            .find_in(vm.heap.symbols.cl_user_pkg, "HOF-KEEP-MOD")
            .unwrap();
        let keep_bc = match vm
            .heap
            .symbols
            .get(keep_sym)
            .function
            .as_function()
            .unwrap()
        {
            (2, bc) => bc,
            (0, ci) => vm.compile_closure_idx(ci as usize).unwrap().unwrap(),
            (k, i) => panic!("Unexpected fn {k}:{i}"),
        };
        let keep_chunk = &vm.bytecode_chunks[keep_bc as usize];
        assert!(
            keep_chunk.code.iter().any(|op| matches!(op, Op::Mod2))
                && keep_chunk.code.iter().any(|op| matches!(op, Op::NumEq2)),
            "Expected REMOVE-IF-NOT lambda to inline Mod2 + NumEq2 directly in outer loop, got {:?}",
            keep_chunk.code
        );
    }

    #[test]
    fn read_only_host_calls_skip_refresh_jit_ctx() {
        let mut vm = Vm::new();
        let ht = vm.eval_str("(defparameter *p32-ht* (make-hash-table)) (setf (gethash 'k *p32-ht*) 42) *p32-ht*").unwrap();
        let probe_sym = vm
            .heap
            .symbols
            .find_in(vm.heap.symbols.cl_user_pkg, "*P32-HT*")
            .unwrap();
        let k_sym = Value::from_symbol_raw(
            vm.heap
                .symbols
                .find_in(vm.heap.symbols.cl_user_pkg, "K")
                .unwrap()
                .0,
        );

        let mut ctx = JitRuntimeCtx::new_empty(None);
        vm.refresh_jit_ctx(&mut ctx, 0);
        let sentinel = 0x1234_5678_u32;
        ctx.vec_descs_len = sentinel;

        let got_global = <Vm as JitHost>::host_call(
            &mut vm,
            &mut ctx,
            host_op::GET_GLOBAL,
            probe_sym.0 as u64,
            &[],
        );
        assert_eq!(got_global, Some(ht));
        assert_eq!(
            ctx.vec_descs_len, sentinel,
            "GET_GLOBAL should skip full refresh_jit_ctx"
        );

        let got_hash =
            <Vm as JitHost>::host_call(&mut vm, &mut ctx, host_op::GETHASH, 0, &[k_sym, ht]);
        assert_eq!(got_hash, Some(Value::from_fixnum(42)));
        assert_eq!(
            ctx.vec_descs_len, sentinel,
            "GETHASH should skip full refresh_jit_ctx"
        );

        let old_nursery_len = ctx.nursery_len;
        let cons_res = <Vm as JitHost>::host_call(
            &mut vm,
            &mut ctx,
            host_op::FALLBACK_CONS,
            0,
            &[Value::from_fixnum(1), Value::NIL],
        );
        assert!(cons_res.is_some());
        assert!(
            ctx.nursery_len > old_nursery_len,
            "FALLBACK_CONS must refresh cons nursery in JitRuntimeCtx"
        );
        assert_eq!(
            ctx.vec_descs_len, sentinel,
            "FALLBACK_CONS should skip vector descriptor refresh"
        );
    }

    #[test]
    fn list_small_arity_and_loop_collect_inline_cons() {
        let mut vm = Vm::new();
        let res = vm
            .eval_str(
                "(progn
                   (defun p33-mksingle (x) (list x))
                   (defun p33-mkpair (a b) (list a b))
                   (defun p33-loop-col (n) (loop for k from 0 below n collect (* k 2)))
                   (list (p33-mksingle 9) (p33-mkpair 1 2) (p33-loop-col 4)))",
            )
            .unwrap();
        assert_eq!(vm.heap.prin1(res), "((9) (1 2) (0 2 4 6))");

        let list_sym = vm
            .heap
            .symbols
            .find_in(vm.heap.symbols.cl_pkg, "LIST")
            .unwrap();
        for name in ["P33-MKSINGLE", "P33-MKPAIR", "P33-LOOP-COL"] {
            let sym = vm
                .heap
                .symbols
                .find_in(vm.heap.symbols.cl_user_pkg, name)
                .unwrap();
            let bc = match vm.heap.symbols.get(sym).function.as_function().unwrap() {
                (2, bc) => bc,
                (0, ci) => vm.compile_closure_idx(ci as usize).unwrap().unwrap(),
                (k, i) => panic!("Unexpected fn {k}:{i}"),
            };
            let chunk = &vm.bytecode_chunks[bc as usize];
            assert!(
                chunk.code.iter().any(|op| matches!(op, Op::Cons)),
                "{name} should emit Op::Cons directly: {:?}",
                chunk.code
            );
            assert!(
                !chunk
                    .code
                    .iter()
                    .any(|op| matches!(op, Op::CallGlobal { sym: s, .. } if *s == list_sym)),
                "{name} should not emit CallGlobal CL:LIST: {:?}",
                chunk.code
            );
        }
    }
    #[test]
    fn env_cell_bridges_guard_disables_raw_lexical_cells_in_jit_ctx() {
        let mut vm = Vm::new();
        vm.lexical_cells.push(Value::from_fixnum(10));
        let bridge = std::rc::Rc::new(std::cell::RefCell::new(Value::from_fixnum(99)));
        vm.env_cell_bridges.insert(0, std::rc::Rc::clone(&bridge));
        let mut ctx = JitRuntimeCtx::new_empty(None);
        vm.refresh_jit_ctx(&mut ctx, 0);
        assert!(
            ctx.lexical_cells_len >= 1,
            "lexical cells stay fast-path enabled when synced with env_cell_bridges"
        );
        assert_eq!(vm.lexical_cells[0], Value::from_fixnum(99));

        vm.lexical_cells[0] = Value::from_fixnum(123);
        vm.sync_cells_to_bridges();
        assert_eq!(*bridge.borrow(), Value::from_fixnum(123));
    }

    #[test]
    fn minor_gc_does_not_wipe_unrelated_jit_chunks() {
        let mut vm = Vm::new();
        vm.eval_str(
            "(progn
               (defun keep-hot (x) (+ x 1))
               (defun has-cons-const () '(1 2 3))
               (dotimes (i 200) (keep-hot i)))",
        )
        .unwrap();
        let keep_sym = vm
            .heap
            .symbols
            .find_in(vm.heap.symbols.cl_user_pkg, "KEEP-HOT")
            .unwrap();
        let keep_bc = match vm.heap.symbols.get(keep_sym).function.as_function().unwrap() {
            (2, bc) => bc as usize,
            (0, ci) => vm.compile_closure_idx(ci as usize).unwrap().unwrap() as usize,
            (k, i) => panic!("Unexpected fn {k}:{i}"),
        };
        let had_jit = vm.bytecode_chunks[keep_bc].jit_code.is_some();
        vm.collect_minor_gc();
        if had_jit {
            assert!(
                vm.bytecode_chunks[keep_bc].jit_code.is_some(),
                "minor GC must not wipe unrelated compiled JIT chunk KEEP-HOT"
            );
        }
    }

    #[test]
    fn host_call_profile_records_and_formats() {
        let mut vm = Vm::new();
        let mut prof = crate::HostCallProfile::default();
        prof.record_host_op(host_op::GETHASH, 250);
        prof.record_jit_entry();
        prof.record_vm_bc(0);
        let report = prof.format_report(&vm);
        assert!(report.contains("RUCL_PROFILE_HOST_CALLS Report"));
        assert!(report.contains("GETHASH"));
        assert!(report.contains("1 JIT, 1 VM"));
        vm.host_call_profile = None;
    }

    #[test]
    fn inline_mv2_values_and_bind_handles_0_2_and_3_values() {
        let mut vm = Vm::new();
        let res = vm
            .eval_str(
                "(progn
                   (defun mv2-pair (x) (values (+ x 1) (+ x 2)))
                   (defun mv2-one (x) (+ x 10))
                   (defun mv2-three (x) (values x (+ x 1) (+ x 2)))
                   (defun mv2-use (n)
                     (let ((acc 0))
                       (dotimes (i n)
                         (multiple-value-bind (a b) (mv2-pair i)
                           (incf acc (+ a b)))
                         (multiple-value-bind (c d) (mv2-one i)
                           (incf acc c)
                           (when d (incf acc 100000)))
                         (multiple-value-bind (e f) (mv2-three i)
                           (incf acc (+ e f))))
                       acc))
                   (mv2-use 100))",
            )
            .unwrap();
        // Sum over i=0..99 of (2i+3) + (i+10) + (2i+1) = 5i + 14 => 5*4950 + 1400 = 26150
        assert_eq!(res, Value::from_fixnum(26150));
    }

    #[test]
    fn jit_char_pred_returns_t_not_nil_after_jit_compile() {
        let mut vm = Vm::new();
        let res = vm
            .eval_str(
                "(progn
                   (defun t-an (c) (alphanumericp c))
                   (defun t-al (c) (alpha-char-p c))
                   (defun t-dg (c) (digit-char-p c))
                   (dotimes (i 150) (t-an #\\a) (t-al #\\a) (t-dg #\\5))
                   (list (t-an #\\a) (t-an #\\5) (t-an #\\_) (t-al #\\a) (t-dg #\\5)))",
            )
            .unwrap();
        assert_eq!(vm.heap.prin1(res), "(T T NIL T 5)");
    }

    #[test]
    fn batch_a_inline_mv4_and_simple_string_p() {
        let mut vm = Vm::new();
        let res = vm
            .eval_str(
                "(progn
                   (defun mv4-ret (x) (values x (+ x 1) (+ x 2) (+ x 3)))
                   (defun mv5-ret (x) (values x (+ x 1) (+ x 2) (+ x 3) (+ x 4)))
                   (defun mv4-use (n)
                     (let ((acc 0))
                       (dotimes (i n)
                         (multiple-value-bind (a b c d) (mv4-ret i)
                           (incf acc (+ a b c d)))
                         (multiple-value-bind (a b c d) (mv5-ret i)
                           (incf acc (+ a b c d))))
                       acc))
                   (defun ssp-test (x) (simple-string-p x))
                   (dotimes (i 150) (ssp-test \"hi\") (ssp-test \"hello world\") (ssp-test 42))
                   (list (mv4-use 50)
                         (ssp-test \"hi\")
                         (ssp-test \"hello world\")
                         (ssp-test 42)
                         (ssp-test (make-array 5 :element-type 'character :fill-pointer 2 :initial-element #\\a))))",
            )
            .unwrap();
        // Per iter: 2*(4i+6) = 8i+12. Sum i=0..49 = 8*1225 + 600 = 10400
        assert_eq!(vm.heap.prin1(res), "(10400 T T NIL NIL)");
    }

    #[test]
    fn batch_b_make_array_3arg_and_num_ne_fast_paths() {
        let mut vm = Vm::new();
        let res = vm
            .eval_str(
                "(progn
                   (defun ne2 (a b) (/= a b))
                   (list (ne2 1 2)
                         (ne2 3 3)
                         (ne2 3 3.0)
                         (length (make-array 4 :initial-element 7))
                         (aref (make-array 4 :initial-element 7) 2)
                         (length (make-array 3 :element-type 'fixnum))
                         (bit-vector-p (make-array 4 :element-type 'bit))))",
            )
            .unwrap();
        assert_eq!(vm.heap.prin1(res), "(T NIL NIL 4 7 3 T)");
    }

    #[test]
    fn generic_function_with_keys_uses_dispatch_cache_safely() {
        let mut vm = Vm::new();
        let res = vm
            .eval_str(
                "(progn
                   (defgeneric gf-k (x &key a b))
                   (defmethod gf-k ((x integer) &key (a 1) (b 2)) (+ x a b))
                   (defmethod gf-k ((x string) &key (a 10) (b 20)) (+ (length x) a b))
                   (list (gf-k 5)
                         (gf-k 5 :a 10)
                         (gf-k 5 :a 10 :b 20)
                         (gf-k \"hi\" :b 5)))",
            )
            .unwrap();
        assert_eq!(vm.heap.prin1(res), "(8 17 35 17)");
        assert!(vm.eval_str("(gf-k 5 :bogus 99)").is_err());
    }

    #[test]
    fn call_indirect_eql_and_equalp_fast_paths() {
        let mut vm = Vm::new();
        let res = vm
            .eval_str(
                "(progn
                   (defun run-pred (f a b) (funcall f a b))
                   (list (run-pred #'eql 42 42)
                         (run-pred #'eql 42 43)
                         (run-pred #'eql :a :a)
                         (run-pred #'eql :a :b)
                         (run-pred #'eql #\\a #\\a)
                         (run-pred #'eql #\\a #\\b)
                         (run-pred #'equalp 7 7)
                         (run-pred #'equalp 7 8)
                         (run-pred #'equalp :x :x)
                         (run-pred #'equalp :x :y)
                         (run-pred #'equalp #\\a #\\A)
                         (run-pred #'equalp \"hi\" \"HI\")))",
            )
            .unwrap();
        assert_eq!(vm.heap.prin1(res), "(T NIL T NIL T NIL T NIL T NIL T T)");
    }

    #[test]
    fn inline_parse_integer_1arg_ascii_and_fallbacks() {
        let mut vm = Vm::new();
        let res = vm
            .eval_str(
                "(progn
                   (defun pi1 (s) (parse-integer s))
                   (defun pi1-mv (s) (multiple-value-bind (n p) (parse-integer s) (+ (* n 100) p)))
                   (dotimes (i 150) (pi1 \"200\") (pi1 \"1234567890\") (pi1 \" -42 \"))
                   (list (pi1 \"0\")
                         (pi1 \"200\")
                         (pi1 \"1234567890\")
                         (pi1 \" -42 \")
                         (pi1 \"+7\")
                         (pi1-mv \"1024\")
                         (pi1-mv \"1234567\")))",
            )
            .unwrap();
        assert_eq!(vm.heap.prin1(res), "(0 200 1234567890 -42 7 102404 123456707)");
    }

    #[test]
    fn cow_string_slices_preserve_ansi_mutability_semantics() {
        let mut vm = Vm::new();
        let res = vm
            .eval_str(
                "(let* ((parent (copy-seq \"abcdefghijklmnopqrstuvwxyz0123456789\"))
                        (s1 (subseq parent 0 10))
                        (s2 (subseq s1 2 7))
                        (u (copy-seq \"café naïve résumé — UTF-8 pipeline\"))
                        (us (subseq u 5 10)))
                   (setf (char s1 0) #\\A)
                   (setf (char parent 2) #\\Z)
                   (list (subseq parent 0 4) s1 s2 us (string= s2 \"cdefg\")))",
            )
            .unwrap();
        assert_eq!(
            vm.heap.prin1(res),
            "(\"abZd\" \"Abcdefghij\" \"cdefg\" \"naïve\" T)"
        );
    }

    #[test]
    fn cow_slices_toggle_global_and_dynamic_local() {
        let mut vm = Vm::new();
        // Default is enabled (T).
        let is_default_on = vm.eval_str("rucl:*cow-slices*").unwrap();
        assert_eq!(is_default_on, Value::T);

        // Enabled slice produces SpecializedVector::StringSlice.
        let s_cow = vm
            .eval_str("(subseq \"abcdefghijklmnopqrstuvwxyz0123456789\" 0 12)")
            .unwrap();
        let (_, cow_idx) = s_cow.as_vector().unwrap();
        assert!(matches!(
            vm.heap.vectors[cow_idx as usize],
            rucl_core::SpecializedVector::StringSlice { .. }
        ));

        // Dynamic local binding to NIL produces eager owned SpecializedVector::String
        // without changing outer binding or breaking reads/CoW writes of escaped slices.
        let eager_pair = vm
            .eval_str(
                "(let ((outer-slice (subseq \"abcdefghijklmnopqrstuvwxyz0123456789\" 0 12)))
                   (let ((rucl:*cow-slices* nil))
                     (let ((eager (subseq \"abcdefghijklmnopqrstuvwxyz0123456789\" 0 12)))
                       (setf (char outer-slice 0) #\\X)
                       (list eager outer-slice rucl:*cow-slices*))))",
            )
            .unwrap();
        let items = vm.heap.list_to_vec(eager_pair).unwrap();
        let (_, eager_idx) = items[0].as_vector().unwrap();
        assert!(matches!(
            vm.heap.vectors[eager_idx as usize],
            rucl_core::SpecializedVector::String(_)
        ));
        assert_eq!(vm.heap.prin1(items[1]), "\"Xbcdefghijkl\"");
        assert_eq!(items[2], Value::NIL);

        // Outer dynamic scope restored to T.
        assert_eq!(vm.eval_str("rucl:*cow-slices*").unwrap(), Value::T);

        // Global toggle works cleanly.
        vm.eval_str("(setf rucl:*cow-slices* nil)").unwrap();
        assert!(!vm.heap.cow_slices_enabled());
        let s_global_off = vm
            .eval_str("(subseq \"abcdefghijklmnopqrstuvwxyz0123456789\" 0 12)")
            .unwrap();
        let (_, global_off_idx) = s_global_off.as_vector().unwrap();
        assert!(matches!(
            vm.heap.vectors[global_off_idx as usize],
            rucl_core::SpecializedVector::String(_)
        ));

        vm.eval_str("(setf rucl:*cow-slices* t)").unwrap();
        assert!(vm.heap.cow_slices_enabled());
    }

    #[test]
    fn maphash_collect_fusion_direct_and_inline_wrapper() {
        let mut vm = Vm::new();
        let res = vm
            .eval_str(
                "(progn
                   (declaim (inline test-mh-vals test-mh-keys))
                   (defun test-mh-vals (fn tbl)
                     \"Collect values.\"
                     (maphash (lambda (k v) (declare (ignore k)) (funcall fn v)) tbl))
                   (defun test-mh-keys (fn tbl)
                     (maphash (lambda (k v) (declare (ignore v)) (funcall fn k)) tbl))
                   (defun direct-vals (tbl)
                     (let ((acc nil))
                       (maphash (lambda (k v) (declare (ignore k)) (push v acc)) tbl)
                       acc))
                   (defun wrapped-vals (tbl)
                     (let ((acc nil))
                       (test-mh-vals (lambda (v) (push v acc)) tbl)
                       acc))
                   (defun wrapped-keys (tbl)
                     (let ((acc nil))
                       (test-mh-keys (lambda (k) (push k acc)) tbl)
                       acc))
                   (let ((ht (make-hash-table)))
                     (setf (gethash :a ht) 10 (gethash :b ht) 20)
                     (list (length (direct-vals ht))
                           (apply #'+ (direct-vals ht))
                           (apply #'+ (wrapped-vals ht))
                           (length (wrapped-keys ht))
                           (null (maphash (lambda (k v) (declare (ignore k v))) ht)))))",
            )
            .unwrap();
        assert_eq!(vm.heap.prin1(res), "(2 30 30 2 T)");
    }

    #[test]
    fn rucl_regex_package_works_independently() {
        let mut vm = Vm::new();
        let res = vm
            .eval_str(
                "(let* ((rx (rucl-regex:compile \"(\\\\w+)=([0-9]+)\"))
                        (hit (rucl-regex:match-p rx \"/api?id=42\"))
                        (miss (rucl-regex:match-p rx \"/static/app.js\"))
                        (ci (rucl-regex:match-p (rucl-regex:compile \"^hello$\" :case-insensitive t) \"HELLO\")))
                   (multiple-value-bind (s e rs re) (rucl-regex:scan rx \"/api?id=42\")
                     (list hit miss ci s e (aref rs 0) (aref re 0) (aref rs 1) (aref re 1))))",
            )
            .unwrap();
        assert_eq!(vm.heap.prin1(res), "(T NIL T 5 10 5 7 8 10)");
    }

    #[test]
    fn fast_seq_fill_specialized_vectors_and_strings() {
        let mut vm = Vm::new();
        let res = vm
            .eval_str(
                "(let ((gv (make-array 5 :initial-element 0))
                       (u8v (make-array 5 :element-type '(unsigned-byte 8) :initial-element 1))
                       (fv (make-array 4 :element-type 'double-float :initial-element 0.0d0))
                       (s (copy-seq \"abcdefg\")))
                   (fill gv 9 :start 1 :end 4)
                   (fill u8v 7 :start 2 :end 5)
                   (fill fv 2.5d0 :start 1 :end 3)
                   (fill s #\\X :start 2 :end 5)
                   (list (aref gv 0) (aref gv 2) (aref gv 4)
                         (aref u8v 1) (aref u8v 4)
                         (aref fv 0) (aref fv 2)
                         s))",
            )
            .unwrap();
        assert_eq!(vm.heap.prin1(res), "(0 9 0 1 7 0.0 2.5 \"abXXXfg\")");
    }

    #[test]
    fn ignored_pure_subseq_bindings_eliminated() {
        let mut vm = Vm::new();
        let res = vm
            .eval_str(
                "(defun f (s)
                   (let* ((fn (if nil (function identity) (function subseq)))
                          (a (let ((st 1)) (if st (funcall (function identity) (funcall fn s st 4)) nil)))
                          (b (subseq s 2 5)))
                     (declare (ignore a))
                     b))
                 (f \"abcdefg\")",
            )
            .unwrap();
        assert_eq!(vm.heap.prin1(res), "\"cde\"");
    }
}
