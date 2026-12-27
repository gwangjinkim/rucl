//! Phase 5 Compiler Elaboration: Flow-Sensitive Interval & Union Type Inference,
//! `DECLAIM FTYPE` / `INLINE` / `OPTIMIZE`, and `rustc`-Style Optimization Notes.

use crate::bytecode::{BytecodeChunk, Op};
use crate::Vm;
use rucl_core::{SpecializedVector, SymbolId, Value};
use std::collections::HashMap;
use std::fmt::{self, Write as _};

/// Conservative 61-bit fixnum range matching RUCL's tagged `Value` fixnums.
const FIXNUM_MIN: i64 = -(1_i64 << 60);
const FIXNUM_MAX: i64 = (1_i64 << 60) - 1;
const INTERVAL_WIDEN_LIMIT: i64 = 1_000_000_000;

/// Flow-sensitive static type lattice inferred across bytecode CFGs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InferredType {
    Bottom,
    Interval(i64, i64),
    Fixnum,
    DoubleFloat,
    SingleFloat,
    String,
    SimpleArrayF64,
    SimpleVector,
    Cons,
    Null,
    Symbol,
    Boolean,
    Union(Vec<InferredType>),
    Any,
}

impl InferredType {
    fn sort_key(&self) -> std::string::String {
        self.to_string()
    }

    fn flatten_into(ty: &Self, out: &mut Vec<Self>) {
        match ty {
            Self::Bottom => {}
            Self::Union(parts) => {
                for p in parts {
                    Self::flatten_into(p, out);
                }
            }
            other => {
                if !out.contains(other) {
                    out.push(other.clone());
                }
            }
        }
    }

    #[must_use]
    pub fn join(&self, other: &Self) -> Self {
        if self == other {
            return self.clone();
        }
        match (self, other) {
            (Self::Bottom, x) | (x, Self::Bottom) => x.clone(),
            (Self::Any, _) | (_, Self::Any) => Self::Any,
            (Self::Interval(l1, h1), Self::Interval(l2, h2)) => {
                let lo = (*l1).min(*l2);
                let hi = (*h1).max(*h2);
                if lo < -INTERVAL_WIDEN_LIMIT || hi > INTERVAL_WIDEN_LIMIT {
                    Self::Fixnum
                } else {
                    Self::Interval(lo, hi)
                }
            }
            (Self::Interval(_, _), Self::Fixnum)
            | (Self::Fixnum, Self::Interval(_, _)) => Self::Fixnum,
            (Self::Null, Self::Boolean) | (Self::Boolean, Self::Null) => Self::Boolean,
            (Self::Null | Self::Boolean, Self::Symbol)
            | (Self::Symbol, Self::Null | Self::Boolean) => Self::Symbol,
            (Self::DoubleFloat, Self::SingleFloat) | (Self::SingleFloat, Self::DoubleFloat) => {
                Self::DoubleFloat
            }
            (a, b) => {
                let mut parts = Vec::new();
                Self::flatten_into(a, &mut parts);
                Self::flatten_into(b, &mut parts);
                let mut merged: Vec<Self> = Vec::new();
                for p in parts {
                    if let Some(pos) = merged.iter().position(|m| {
                        matches!(
                            (m, &p),
                            (Self::Interval(_, _), Self::Interval(_, _) | Self::Fixnum)
                                | (Self::Fixnum, Self::Interval(_, _))
                                | (Self::Null | Self::Boolean, Self::Boolean | Self::Symbol)
                                | (Self::Symbol, Self::Null | Self::Boolean)
                        )
                    }) {
                        let m = merged[pos].clone();
                        merged[pos] = m.join(&p);
                    } else if !merged.contains(&p) {
                        merged.push(p);
                    }
                }
                if merged.len() == 1 {
                    merged.pop().unwrap()
                } else if merged.len() > 4 {
                    Self::Any
                } else {
                    merged.sort_by_key(Self::sort_key);
                    Self::Union(merged)
                }
            }
        }
    }

    /// Loop-aware join that widens growing integer intervals across repeated back-edges.
    fn join_with_widen(&self, other: &Self, widen_loops: bool) -> Self {
        if widen_loops {
            if let (Self::Interval(l1, h1), Self::Interval(l2, h2)) = (self, other)
                && (*l2 < *l1 || *h2 > *h1)
            {
                return Self::Fixnum;
            }
        }
        self.join(other)
    }

    #[must_use]
    pub const fn is_fixnum_proven(&self) -> bool {
        match self {
            Self::Interval(lo, hi) => *lo >= FIXNUM_MIN && *hi <= FIXNUM_MAX,
            Self::Fixnum => true,
            _ => false,
        }
    }

    #[must_use]
    pub const fn is_numeric_known(&self) -> bool {
        matches!(
            self,
            Self::Interval(_, _) | Self::Fixnum | Self::DoubleFloat | Self::SingleFloat
        )
    }

    #[must_use]
    pub fn subtract_null(&self) -> Self {
        match self {
            Self::Null => Self::Bottom,
            Self::Union(parts) => {
                let rem: Vec<Self> = parts
                    .iter()
                    .filter(|p| !matches!(p, Self::Null))
                    .cloned()
                    .collect();
                match rem.len() {
                    0 => Self::Bottom,
                    1 => rem.into_iter().next().unwrap(),
                    _ => Self::Union(rem),
                }
            }
            other => other.clone(),
        }
    }

    /// Parse a Common Lisp type specifier into `InferredType`.
    pub fn from_lisp_type_spec(vm: &Vm, spec: Value) -> Self {
        if spec.is_nil() {
            return Self::Bottom;
        }
        if let Some(sr) = spec.as_symbol_raw() {
            let name = vm.heap.symbols.name(SymbolId(sr));
            return match name {
                "FIXNUM" | "INTEGER" => Self::Fixnum,
                "DOUBLE-FLOAT" | "LONG-FLOAT" => Self::DoubleFloat,
                "SINGLE-FLOAT" | "SHORT-FLOAT" | "FLOAT" => Self::SingleFloat,
                "STRING" | "SIMPLE-STRING" | "BASE-STRING" => Self::String,
                "SIMPLE-VECTOR" | "VECTOR" => Self::SimpleVector,
                "CONS" => Self::Cons,
                "NULL" => Self::Null,
                "SYMBOL" | "KEYWORD" => Self::Symbol,
                "BOOLEAN" => Self::Boolean,
                "BIT" => Self::Interval(0, 1),
                "LIST" => Self::Cons.join(&Self::Null),
                _ => Self::Any,
            };
        }
        if let Ok(parts) = vm.heap.list_to_vec(spec)
            && let Some(head_sr) = parts.first().and_then(|v| v.as_symbol_raw())
        {
            let head = vm.heap.symbols.name(SymbolId(head_sr));
            match head {
                "INTEGER" => {
                    let lo = parts.get(1).and_then(|v| v.as_fixnum());
                    let hi = parts.get(2).and_then(|v| v.as_fixnum());
                    return match (lo, hi) {
                        (Some(l), Some(h)) if l <= h => Self::Interval(l, h),
                        _ => Self::Fixnum,
                    };
                }
                "MOD" => {
                    if let Some(n) = parts.get(1).and_then(|v| v.as_fixnum())
                        && n > 0
                    {
                        return Self::Interval(0, n - 1);
                    }
                    return Self::Fixnum;
                }
                "UNSIGNED-BYTE" => {
                    if let Some(bits) = parts.get(1).and_then(|v| v.as_fixnum())
                        && (1..=59).contains(&bits)
                    {
                        return Self::Interval(0, (1_i64 << bits) - 1);
                    }
                    return Self::Fixnum;
                }
                "SIGNED-BYTE" => {
                    if let Some(bits) = parts.get(1).and_then(|v| v.as_fixnum())
                        && (1..=60).contains(&bits)
                    {
                        let bound = 1_i64 << (bits - 1);
                        return Self::Interval(-bound, bound - 1);
                    }
                    return Self::Fixnum;
                }
                "OR" => {
                    let mut acc = Self::Bottom;
                    for &sub in &parts[1..] {
                        acc = acc.join(&Self::from_lisp_type_spec(vm, sub));
                    }
                    return acc;
                }
                "SIMPLE-ARRAY" => {
                    if let Some(elem) = parts.get(1)
                        && let Some(es) = elem.as_symbol_raw()
                    {
                        match vm.heap.symbols.name(SymbolId(es)) {
                            "DOUBLE-FLOAT" => return Self::SimpleArrayF64,
                            "CHARACTER" | "BASE-CHAR" => return Self::String,
                            _ => return Self::SimpleVector,
                        }
                    }
                    return Self::SimpleVector;
                }
                "VALUES" => {
                    if let Some(&first_ty) = parts.get(1) {
                        return Self::from_lisp_type_spec(vm, first_ty);
                    }
                    return Self::Null;
                }
                _ => {}
            }
        }
        Self::Any
    }
}

impl fmt::Display for InferredType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bottom => write!(f, "NIL"),
            Self::Interval(lo, hi) => write!(f, "(INTEGER {lo} {hi})"),
            Self::Fixnum => write!(f, "FIXNUM"),
            Self::DoubleFloat => write!(f, "DOUBLE-FLOAT"),
            Self::SingleFloat => write!(f, "SINGLE-FLOAT"),
            Self::String => write!(f, "STRING"),
            Self::SimpleArrayF64 => write!(f, "(SIMPLE-ARRAY DOUBLE-FLOAT (*))"),
            Self::SimpleVector => write!(f, "SIMPLE-VECTOR"),
            Self::Cons => write!(f, "CONS"),
            Self::Null => write!(f, "NULL"),
            Self::Symbol => write!(f, "SYMBOL"),
            Self::Boolean => write!(f, "BOOLEAN"),
            Self::Union(parts) => {
                write!(f, "(OR")?;
                for p in parts {
                    write!(f, " {p}")?;
                }
                write!(f, ")")
            }
            Self::Any => write!(f, "T"),
        }
    }
}

/// Global `(DECLAIM (FTYPE (FUNCTION (...) ...) fn))` declaration entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeclaredFtype {
    pub params: Vec<InferredType>,
    pub ret: InferredType,
}

/// Global compiler optimization qualities (`PROCLAIM` / `DECLAIM`).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct OptimizePolicy {
    pub speed: u8,
    pub safety: u8,
    pub debug: u8,
    pub space: u8,
    pub compilation_speed: u8,
}

impl Default for OptimizePolicy {
    fn default() -> Self {
        Self {
            speed: 1,
            safety: 1,
            debug: 1,
            space: 1,
            compilation_speed: 1,
        }
    }
}

/// Actionable `rustc`-style optimization note emitted during compilation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OptimizationNote {
    pub function: std::string::String,
    pub pc: usize,
    pub severity: &'static str,
    pub kind: &'static str,
    pub message: std::string::String,
    pub suggestion: std::string::String,
    pub source_span: Option<crate::SourceSpan>,
}

impl OptimizationNote {
    #[must_use]
    pub fn format_human(&self) -> std::string::String {
        let loc = self.source_span.map_or_else(
            || format!("{}:pc={}", self.function, self.pc),
            |sp| format!("{}:line={},col={}", self.function, sp.line, sp.col),
        );
        format!(
            "{}[{}]: {}\n  --> {}\n  = help: {}\n",
            self.severity, self.kind, self.message, loc, self.suggestion
        )
    }

    #[must_use]
    pub fn to_json(&self) -> std::string::String {
        format!(
            "{{\"severity\":\"{}\",\"kind\":\"{}\",\"function\":\"{}\",\"pc\":{},\"message\":\"{}\",\"suggestion\":\"{}\"}}",
            json_escape(self.severity),
            json_escape(self.kind),
            json_escape(&self.function),
            self.pc,
            json_escape(&self.message),
            json_escape(&self.suggestion),
        )
    }
}

#[must_use]
pub fn format_notes_human(notes: &[OptimizationNote]) -> std::string::String {
    let mut out = std::string::String::new();
    for n in notes {
        out.push_str(&n.format_human());
    }
    out
}

#[must_use]
pub fn format_notes_json(notes: &[OptimizationNote]) -> std::string::String {
    let mut out = std::string::String::from("[");
    for (idx, n) in notes.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        out.push_str(&n.to_json());
    }
    out.push(']');
    out
}

fn json_escape(s: &str) -> std::string::String {
    let mut out = std::string::String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out
}

/// Parse `(FTYPE (FUNCTION (arg-types...) ret-type) sym1 ...)` -> `(syms, DeclaredFtype)`.
pub fn parse_ftype_clause(
    vm: &Vm,
    parts: &[Value],
) -> Option<(Vec<SymbolId>, DeclaredFtype)> {
    if parts.len() < 3 {
        return None;
    }
    let fn_spec = vm.heap.list_to_vec(parts[1]).ok()?;
    let head_sr = fn_spec.first().and_then(|v| v.as_symbol_raw())?;
    if vm.heap.symbols.name(SymbolId(head_sr)) != "FUNCTION" {
        return None;
    }
    let param_forms = fn_spec
        .get(1)
        .and_then(|&v| vm.heap.list_to_vec(v).ok())
        .unwrap_or_default();
    let params = param_forms
        .into_iter()
        .filter(|&p| {
            p.as_symbol_raw().is_none_or(|sr| {
                let name = vm.heap.symbols.name(SymbolId(sr));
                !matches!(name, "&OPTIONAL" | "&REST" | "&KEY" | "&ALLOW-OTHER-KEYS")
            })
        })
        .map(|p| InferredType::from_lisp_type_spec(vm, p))
        .collect();
    let ret = fn_spec
        .get(2)
        .map_or(InferredType::Any, |&r| InferredType::from_lisp_type_spec(vm, r));
    let mut syms = Vec::new();
    for &s_val in &parts[2..] {
        if let Some(sr) = s_val.as_symbol_raw() {
            syms.push(SymbolId(sr));
        }
    }
    (!syms.is_empty()).then_some((syms, DeclaredFtype { params, ret }))
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct AbstractState {
    stack: Vec<InferredType>,
    origins: Vec<Option<u16>>,
    locals: Vec<InferredType>,
    last_pred: Option<(u16, InferredType, bool)>,
}

impl AbstractState {
    fn join_into(&mut self, other: &Self, widen_loops: bool) -> bool {
        let mut changed = false;
        let min_len = self.stack.len().min(other.stack.len());
        for i in 0..min_len {
            let joined = self.stack[i].join_with_widen(&other.stack[i], widen_loops);
            if joined != self.stack[i] {
                self.stack[i] = joined;
                changed = true;
            }
            if self.origins[i] != other.origins[i] {
                self.origins[i] = None;
            }
        }
        let loc_len = self.locals.len().min(other.locals.len());
        for i in 0..loc_len {
            let joined = self.locals[i].join_with_widen(&other.locals[i], widen_loops);
            if joined != self.locals[i] {
                self.locals[i] = joined;
                changed = true;
            }
        }
        if other.locals.len() > self.locals.len() {
            self.locals
                .extend(other.locals[self.locals.len()..].iter().cloned());
            changed = true;
        }
        if self.last_pred != other.last_pred {
            self.last_pred = None;
        }
        changed
    }

    fn push(&mut self, ty: InferredType, origin: Option<u16>) {
        self.stack.push(ty);
        self.origins.push(origin);
    }

    fn pop(&mut self) -> (InferredType, Option<u16>) {
        let ty = self.stack.pop().unwrap_or(InferredType::Any);
        let orig = self.origins.pop().flatten();
        (ty, orig)
    }

    fn set_local(&mut self, slot: usize, ty: InferredType) {
        if slot >= self.locals.len() {
            self.locals.resize(slot + 1, InferredType::Any);
        }
        self.locals[slot] = ty.clone();
        if slot < self.stack.len() {
            self.stack[slot] = ty;
        }
    }

    fn local_ty(&self, slot: usize) -> InferredType {
        if slot < self.stack.len() {
            self.stack[slot].clone()
        } else {
            self.locals.get(slot).cloned().unwrap_or(InferredType::Any)
        }
    }
}

fn const_inferred_type(vm: &Vm, val: Value) -> InferredType {
    if val.is_nil() {
        return InferredType::Null;
    }
    if val == Value::T {
        return InferredType::Boolean;
    }
    if let Some(n) = val.as_fixnum() {
        return InferredType::Interval(n, n);
    }
    if vm.heap.get_f64(val).is_some() {
        return InferredType::DoubleFloat;
    }
    if val.as_f32().is_some() {
        return InferredType::SingleFloat;
    }
    if vm.heap.get_str(val).is_some() {
        return InferredType::String;
    }
    if val.is_symbol() {
        return InferredType::Symbol;
    }
    if val.is_cons() {
        return InferredType::Cons;
    }
    if let Some((sub, v_idx)) = val.as_vector() {
        return match vm.heap.vectors.get(v_idx as usize) {
            Some(SpecializedVector::F64(_)) => InferredType::SimpleArrayF64,
            Some(SpecializedVector::String(_)) if sub == 1 => InferredType::String,
            _ => InferredType::SimpleVector,
        };
    }
    InferredType::Any
}

fn eval_arith_type(op: u8, lhs: &InferredType, rhs: &InferredType) -> InferredType {
    // op: 0=Add, 1=Sub, 2=Mul, 3=Div
    if matches!(lhs, InferredType::DoubleFloat) || matches!(rhs, InferredType::DoubleFloat) {
        if lhs.is_numeric_known() && rhs.is_numeric_known() {
            return InferredType::DoubleFloat;
        }
        return InferredType::Any;
    }
    if matches!(lhs, InferredType::SingleFloat) || matches!(rhs, InferredType::SingleFloat) {
        if lhs.is_numeric_known() && rhs.is_numeric_known() {
            return InferredType::SingleFloat;
        }
        return InferredType::Any;
    }
    match (lhs, rhs) {
        (InferredType::Interval(l1, h1), InferredType::Interval(l2, h2)) => {
            let bounds = match op {
                0 => l1.checked_add(*l2).zip(h1.checked_add(*h2)),
                1 => l1.checked_sub(*h2).zip(h1.checked_sub(*l2)),
                2 => {
                    let c = [
                        l1.checked_mul(*l2),
                        l1.checked_mul(*h2),
                        h1.checked_mul(*l2),
                        h1.checked_mul(*h2),
                    ];
                    match (c[0], c[1], c[2], c[3]) {
                        (Some(a), Some(b), Some(c), Some(d)) => {
                            Some((a.min(b).min(c).min(d), a.max(b).max(c).max(d)))
                        }
                        _ => None,
                    }
                }
                _ => None,
            };
            if let Some((lo, hi)) = bounds
                && lo >= FIXNUM_MIN
                && hi <= FIXNUM_MAX
            {
                return InferredType::Interval(lo, hi);
            }
            if op == 3 {
                return InferredType::Any;
            }
            InferredType::Fixnum
        }
        (a, b) if a.is_fixnum_proven() && b.is_fixnum_proven() => {
            if op == 3 {
                InferredType::Any
            } else {
                InferredType::Fixnum
            }
        }
        _ => InferredType::Any,
    }
}

fn known_builtin_return_type(vm: &Vm, sym: SymbolId) -> Option<InferredType> {
    let name = vm.heap.symbols.name(sym);
    match name {
        "FIXNUMP" | "INTEGERP" | "NUMBERP" | "REALP" | "FLOATP" | "STRINGP" | "VECTORP"
        | "CONSP" | "LISTP" | "NULL" | "NOT" | "SYMBOLP" | "CHARACTERP" | "FUNCTIONP"
        | "EVENP" | "ODDP" | "ZEROP" | "PLUSP" | "MINUSP" | "EQ" | "EQL" | "EQUAL" | "EQUALP"
        | "STRING=" | "STRING-EQUAL" | "CHAR=" | "TYPEP" => Some(InferredType::Boolean),
        "1+" | "1-" | "LENGTH" | "CHAR-CODE" => Some(InferredType::Fixnum),
        "COERCE" | "FLOAT" => Some(InferredType::Any),
        "STRING-UPCASE" | "STRING-DOWNCASE" | "FORMAT" | "PRIN1-TO-STRING" | "PRINC-TO-STRING" => {
            Some(InferredType::String)
        }
        _ => None,
    }
}

fn local_slot_name(vm: &Vm, chunk: &BytecodeChunk, slot: u16) -> std::string::String {
    if let Some(ref dbg) = chunk.debug_info {
        if let Some(lv) = dbg.local_vars.iter().find(|lv| lv.slot == slot) {
            return vm
                .heap
                .symbols
                .name(lv.name)
                .to_ascii_lowercase();
        }
    }
    format!("arg{slot}")
}

/// Run flow-sensitive abstract interpretation on `chunk`, populate `chunk.inferred_return_type`,
/// and collect `rustc`-style `OptimizationNote`s when requested.
pub fn analyze_chunk_types_and_notes<S1: std::hash::BuildHasher, S2: std::hash::BuildHasher>(
    vm: &Vm,
    chunk: &mut BytecodeChunk,
    declared_param_types: &[InferredType],
    ftypes: &HashMap<SymbolId, DeclaredFtype, S1>,
    inline_hints: &HashMap<SymbolId, bool, S2>,
    optimize_speed: u8,
    emit_notes: bool,
) -> Vec<OptimizationNote> {
    let code_len = chunk.code.len();
    if code_len == 0 {
        return Vec::new();
    }

    let arity = usize::from(chunk.arity);
    let mut init_locals = vec![InferredType::Any; arity.max(declared_param_types.len())];
    for (i, ty) in declared_param_types.iter().enumerate() {
        if i < init_locals.len() {
            init_locals[i] = ty.clone();
        }
    }
    let init_stack: Vec<InferredType> = init_locals.iter().take(arity).cloned().collect();
    let init_origins: Vec<Option<u16>> = (0..arity).map(|i| Some(i as u16)).collect();

    let mut states: Vec<Option<AbstractState>> = vec![None; code_len];
    let mut visit_counts = vec![0_u16; code_len];
    states[0] = Some(AbstractState {
        stack: init_stack,
        origins: init_origins,
        locals: init_locals,
        last_pred: None,
    });
    let mut work = vec![0_usize];

    while let Some(pc) = work.pop() {
        let Some(mut st) = states[pc].clone() else {
            continue;
        };
        let op = chunk.code[pc];
        let mut pred_next: Option<(u16, InferredType, bool)> = None;

        let push_edge =
            |target: usize, next_st: AbstractState, states: &mut [Option<AbstractState>], visits: &mut [u16], work: &mut Vec<usize>| {
                if target >= code_len || visits[target] >= 16 {
                    return;
                }
                let is_back = target <= pc;
                match &mut states[target] {
                    None => {
                        states[target] = Some(next_st);
                        visits[target] += 1;
                        work.push(target);
                    }
                    Some(prev) => {
                        let widen = is_back && visits[target] >= 3;
                        if prev.join_into(&next_st, widen) {
                            visits[target] += 1;
                            work.push(target);
                        }
                    }
                }
            };

        match op {
            Op::Const(idx) => {
                let ty = chunk
                    .consts
                    .get(idx as usize)
                    .map_or(InferredType::Any, |&v| const_inferred_type(vm, v));
                st.push(ty, None);
            }
            Op::Nil => st.push(InferredType::Null, None),
            Op::True => st.push(InferredType::Boolean, None),
            Op::Dup => {
                let ty = st.stack.last().cloned().unwrap_or(InferredType::Any);
                let orig = st.origins.last().copied().flatten();
                st.push(ty, orig);
            }
            Op::Pop | Op::BindDynamic(_) => {
                let _ = st.pop();
            }
            Op::GetLocal(slot) => {
                let ty = st.local_ty(usize::from(slot));
                st.push(ty, Some(slot));
            }
            Op::SetLocal(slot) => {
                let ty = st.stack.last().cloned().unwrap_or(InferredType::Any);
                st.set_local(usize::from(slot), ty);
            }
            Op::PopSetLocal(slot) => {
                let (ty, _) = st.pop();
                st.set_local(usize::from(slot), ty);
            }
            Op::BoxLocal(slot) => st.set_local(usize::from(slot), InferredType::Any),
            Op::GetCellLocal(_) | Op::GetUpval(_) | Op::GetGlobal(_) | Op::GetGlobalFn(_) | Op::GetSetfFn(_) => {
                st.push(InferredType::Any, None);
            }
            Op::MakeClosure(_) => st.push(InferredType::Any, None),
            Op::SetCellLocal(_) | Op::SetUpval(_) | Op::SetGlobal(_) | Op::TypepConst(_) | Op::InstanceOfP(_) => {
                if !matches!(op, Op::TypepConst(_) | Op::InstanceOfP(_)) {
                    let ty = st.stack.last().cloned().unwrap_or(InferredType::Any);
                    let _ = ty;
                } else {
                    let _ = st.pop();
                    st.push(InferredType::Boolean, None);
                }
            }
            Op::ClearMV | Op::UnbindDynamic(_) => {}
            Op::Add2 | Op::Sub2 | Op::Mul2 | Op::Div2 => {
                let (rhs, _) = st.pop();
                let (lhs, _) = st.pop();
                let kind = match op {
                    Op::Add2 => 0,
                    Op::Sub2 => 1,
                    Op::Mul2 => 2,
                    _ => 3,
                };
                st.push(eval_arith_type(kind, &lhs, &rhs), None);
            }
            Op::AddLocalLocal { lhs, rhs } | Op::SubLocalLocal { lhs, rhs } => {
                let lt = st.local_ty(usize::from(lhs));
                let rt = st.local_ty(usize::from(rhs));
                let kind = u8::from(matches!(op, Op::SubLocalLocal { .. }));
                st.push(eval_arith_type(kind, &lt, &rt), None);
            }
            Op::AddLocalConst { slot, const_idx } | Op::SubLocalConst { slot, const_idx } => {
                let lt = st.local_ty(usize::from(slot));
                let rt = chunk
                    .consts
                    .get(const_idx as usize)
                    .map_or(InferredType::Any, |&v| const_inferred_type(vm, v));
                let kind = u8::from(matches!(op, Op::SubLocalConst { .. }));
                st.push(eval_arith_type(kind, &lt, &rt), None);
            }
            Op::AddAssignLocal { dst, rhs } => {
                let lt = st.local_ty(usize::from(dst));
                let rt = st.local_ty(usize::from(rhs));
                let res = eval_arith_type(0, &lt, &rt);
                st.set_local(usize::from(dst), res);
            }
            Op::AddConstAssignLocal { dst, const_idx }
            | Op::SubConstAssignLocal { dst, const_idx } => {
                let lt = st.local_ty(usize::from(dst));
                let rt = chunk
                    .consts
                    .get(const_idx as usize)
                    .map_or(InferredType::Any, |&v| const_inferred_type(vm, v));
                let kind = u8::from(matches!(op, Op::SubConstAssignLocal { .. }));
                let res = eval_arith_type(kind, &lt, &rt);
                st.set_local(usize::from(dst), res);
            }
            Op::Integerp | Op::Consp | Op::Symbolp | Op::Listp | Op::Atom => {
                let (_ty, orig) = st.pop();
                let refined = match op {
                    Op::Integerp => Some(InferredType::Fixnum),
                    Op::Consp => Some(InferredType::Cons),
                    Op::Symbolp => Some(InferredType::Symbol),
                    Op::Listp => Some(InferredType::Cons.join(&InferredType::Null)),
                    _ => None,
                };
                if let (Some(slot), Some(rty)) = (orig, refined) {
                    pred_next = Some((slot, rty, false));
                }
                st.push(InferredType::Boolean, None);
            }
            Op::Not => {
                let prev = st.last_pred.clone();
                let (_ty, orig) = st.pop();
                if let Some((slot, rty, neg)) = prev {
                    pred_next = Some((slot, rty, !neg));
                } else if let Some(slot) = orig {
                    pred_next = Some((slot, InferredType::Null, false));
                }
                st.push(InferredType::Boolean, None);
            }
            Op::NumEq2
            | Op::Lt2
            | Op::Gt2
            | Op::Le2
            | Op::Ge2
            | Op::Eq2
            | Op::Eql2
            | Op::CharEq2
            | Op::StrEq2
            | Op::Logbitp
            | Op::RassocEqP => {
                let _ = st.pop();
                let _ = st.pop();
                st.push(InferredType::Boolean, None);
            }
            Op::Zerop | Op::Minusp | Op::Plusp => {
                let _ = st.pop();
                st.push(InferredType::Boolean, None);
            }
            Op::Cons => {
                let _ = st.pop();
                let _ = st.pop();
                st.push(InferredType::Cons, None);
            }
            Op::Car
            | Op::Cdr
            | Op::Cadr
            | Op::Caddr
            | Op::Last1
            | Op::CopyList
            | Op::Reverse
            | Op::Nreverse
            | Op::CodeChar
            | Op::CharCase { .. }
            | Op::CharPred(_) => {
                let _ = st.pop();
                st.push(InferredType::Any, None);
            }
            Op::Length | Op::FillPointer | Op::CharCode | Op::Position2 => {
                if matches!(op, Op::Position2) {
                    let _ = st.pop();
                }
                let _ = st.pop();
                st.push(InferredType::Fixnum, None);
            }
            Op::Abs => {
                let (ty, _) = st.pop();
                let out = match ty {
                    InferredType::Interval(lo, hi) => {
                        let max_a = lo.saturating_abs().max(hi.saturating_abs());
                        let min_a = if lo <= 0 && hi >= 0 { 0 } else { lo.abs().min(hi.abs()) };
                        InferredType::Interval(min_a, max_a)
                    }
                    InferredType::Fixnum => InferredType::Fixnum,
                    InferredType::DoubleFloat => InferredType::DoubleFloat,
                    _ => InferredType::Any,
                };
                st.push(out, None);
            }
            Op::Ash
            | Op::Logand2
            | Op::Logior2
            | Op::Logxor2
            | Op::Mod2
            | Op::Rem2
            | Op::Truncate2
            | Op::Floor2 => {
                let (rhs, _) = st.pop();
                let (lhs, _) = st.pop();
                let out = if lhs.is_fixnum_proven() && rhs.is_fixnum_proven() {
                    InferredType::Fixnum
                } else {
                    InferredType::Any
                };
                st.push(out, None);
            }
            Op::Max2 | Op::Min2 => {
                let (rhs, _) = st.pop();
                let (lhs, _) = st.pop();
                st.push(lhs.join(&rhs), None);
            }
            Op::Nth
            | Op::Assoc
            | Op::Member2
            | Op::Aref
            | Op::Schar
            | Op::VectorPush2
            | Op::VectorPushExtend(false)
            | Op::Gethash(false)
            | Op::Subseq(false) => {
                let _ = st.pop();
                let _ = st.pop();
                st.push(InferredType::Any, None);
            }
            Op::SetCar
            | Op::SetCdr
            | Op::SlotSet(_)
            | Op::InstanceSlotSet { .. }
            | Op::SetFillPointer
            | Op::SetSymbolValue => {
                let (val, _) = st.pop();
                let _ = st.pop();
                st.push(val, None);
            }
            Op::InstanceSlotGet(_) | Op::CollectMV | Op::NthValueConst(_) | Op::PopMV => {
                if matches!(op, Op::PopMV) {
                    let _ = st.pop();
                }
                let _ = st.pop();
                st.push(InferredType::Any, None);
            }
            Op::PushMV => {
                let top = st.stack.last().cloned().unwrap_or(InferredType::Any);
                st.push(top, None);
            }
            Op::BindMultipleValues(n) => {
                let _ = st.pop();
                for _ in 0..n {
                    st.push(InferredType::Any, None);
                }
            }
            Op::SetElem(_) | Op::SetGethash | Op::SetSlotDynamic => {
                let (val, _) = st.pop();
                let _ = st.pop();
                let _ = st.pop();
                st.push(val, None);
            }
            Op::VectorPushExtend(true) | Op::Gethash(true) | Op::Subseq(true) => {
                let _ = st.pop();
                let _ = st.pop();
                let _ = st.pop();
                st.push(InferredType::Any, None);
            }
            Op::SetSubseq(has_end) => {
                let pops = if has_end { 4 } else { 3 };
                for _ in 0..pops {
                    let _ = st.pop();
                }
                st.push(InferredType::Any, None);
                st.push(InferredType::Any, None);
            }
            Op::Values(argc) => {
                let mut first_ty = InferredType::Null;
                for i in 0..argc {
                    let (t, _) = st.pop();
                    if i + 1 == argc {
                        first_ty = t;
                    }
                }
                st.push(first_ty, None);
            }
            Op::ConcatStr(argc) => {
                for _ in 0..argc {
                    let _ = st.pop();
                }
                st.push(InferredType::String, None);
            }
            Op::CallGlobal { sym, argc } => {
                for _ in 0..argc {
                    let _ = st.pop();
                }
                let rty = ftypes
                    .get(&sym)
                    .map(|f| f.ret.clone())
                    .or_else(|| known_builtin_return_type(vm, sym))
                    .unwrap_or(InferredType::Any);
                st.push(rty, None);
            }
            Op::CallSelf(argc) => {
                for _ in 0..argc {
                    let _ = st.pop();
                }
                let rty = chunk
                    .name
                    .and_then(|s| ftypes.get(&s))
                    .map_or(InferredType::Any, |f| f.ret.clone());
                st.push(rty, None);
            }
            Op::CallIndirect(argc) | Op::CallSetfFn { argc, .. } | Op::ApplyCollectedMV(argc) => {
                for _ in 0..=argc {
                    let _ = st.pop();
                }
                st.push(InferredType::Any, None);
            }
            Op::TrimLocals(keep) => {
                let (top, orig) = st.pop();
                let k = usize::from(keep);
                st.stack.truncate(k);
                st.origins.truncate(k);
                st.locals.truncate(k);
                st.push(top, orig);
            }
            Op::Truncate(keep) => {
                let k = usize::from(keep);
                st.stack.truncate(k);
                st.origins.truncate(k);
                st.locals.truncate(k);
            }
            Op::Jump(target) => {
                st.last_pred = None;
                push_edge(target as usize, st, &mut states, &mut visit_counts, &mut work);
                continue;
            }
            Op::JumpIfNil(target) | Op::JumpIfTruthy(target) => {
                let is_if_nil = matches!(op, Op::JumpIfNil(_));
                let pred = st.last_pred.take();
                let (_cond, orig) = st.pop();
                let mut fallthrough_st = st.clone();
                let mut taken_st = st;
                if let Some((slot, ref rty, negated)) = pred {
                    let refine_fallthrough = is_if_nil ^ negated;
                    let dst_st = if refine_fallthrough {
                        &mut fallthrough_st
                    } else {
                        &mut taken_st
                    };
                    dst_st.set_local(usize::from(slot), rty.clone());
                    let other_st = if refine_fallthrough {
                        &mut taken_st
                    } else {
                        &mut fallthrough_st
                    };
                    if matches!(rty, InferredType::Null) {
                        let narrowed = other_st.local_ty(usize::from(slot)).subtract_null();
                        if narrowed != InferredType::Bottom {
                            other_st.set_local(usize::from(slot), narrowed);
                        }
                    }
                } else if let Some(slot) = orig {
                    // Direct local truthiness check (`(if flag ...)`): taken vs fallthrough.
                    let cur = fallthrough_st.local_ty(usize::from(slot));
                    if is_if_nil {
                        taken_st.set_local(usize::from(slot), InferredType::Null);
                        let non_nil = cur.subtract_null();
                        if non_nil != InferredType::Bottom {
                            fallthrough_st.set_local(usize::from(slot), non_nil);
                        }
                    } else {
                        fallthrough_st.set_local(usize::from(slot), InferredType::Null);
                    }
                }
                push_edge(pc + 1, fallthrough_st, &mut states, &mut visit_counts, &mut work);
                push_edge(target as usize, taken_st, &mut states, &mut visit_counts, &mut work);
                continue;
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
                st.last_pred = None;
                push_edge(pc + 1, st.clone(), &mut states, &mut visit_counts, &mut work);
                push_edge(target as usize, st, &mut states, &mut visit_counts, &mut work);
                continue;
            }
            Op::Return | Op::TailCallSelf(_) | Op::RaiseTypeError | Op::ReturnFromNonLocal(_) | Op::AssertFail(_) | Op::SignalCondition(_) => {
                continue;
            }
        }
        st.last_pred = pred_next;
        push_edge(pc + 1, st, &mut states, &mut visit_counts, &mut work);
    }

    // Aggregate Return types across all reachable `Op::Return` sites.
    let mut ret_ty = InferredType::Bottom;
    for (pc, &op) in chunk.code.iter().enumerate() {
        if matches!(op, Op::Return)
            && let Some(ref st) = states[pc]
            && let Some(top) = st.stack.last()
        {
            ret_ty = ret_ty.join(top);
        }
    }
    if ret_ty != InferredType::Bottom {
        chunk.inferred_return_type = Some(ret_ty.to_string());
    } else if let Some(name) = chunk.name
        && let Some(decl) = ftypes.get(&name)
    {
        chunk.inferred_return_type = Some(decl.ret.to_string());
    }

    if !emit_notes {
        return Vec::new();
    }

    let fn_name = chunk.name.map_or_else(
        || "<LAMBDA>".to_string(),
        |s| vm.heap.symbols.name(s).to_string(),
    );
    let pc_span = |pc: usize| -> Option<crate::SourceSpan> {
        chunk.debug_info.as_ref().and_then(|d| {
            d.pc_spans
                .iter()
                .rev()
                .find(|(p, _)| (*p as usize) <= pc)
                .map(|(_, s)| *s)
                .or(d.source_span)
        })
    };

    let mut notes = Vec::new();
    for (pc, &op) in chunk.code.iter().enumerate() {
        let Some(ref st) = states[pc] else {
            continue;
        };
        let sp = pc_span(pc);
        match op {
            Op::Add2 | Op::Sub2 | Op::Mul2 | Op::Div2 => {
                let len = st.stack.len();
                if len >= 2 {
                    let lhs = &st.stack[len - 2];
                    let rhs = &st.stack[len - 1];
                    if !lhs.is_numeric_known() || !rhs.is_numeric_known() {
                        let mut bad_vars = Vec::new();
                        if !lhs.is_numeric_known()
                            && let Some(slot) = st.origins[len - 2]
                        {
                            bad_vars.push(local_slot_name(vm, chunk, slot));
                        }
                        if !rhs.is_numeric_known()
                            && let Some(slot) = st.origins[len - 1]
                        {
                            let v = local_slot_name(vm, chunk, slot);
                            if !bad_vars.contains(&v) {
                                bad_vars.push(v);
                            }
                        }
                        let hint_vars = if bad_vars.is_empty() {
                            "vars...".to_string()
                        } else {
                            bad_vars.join(" ")
                        };
                        notes.push(OptimizationNote {
                            function: fn_name.clone(),
                            pc,
                            severity: "note",
                            kind: "GENERIC-ARITH",
                            message: format!(
                                "unable to unbox arithmetic ({lhs}, {rhs}); generic dispatch + overflow check emitted"
                            ),
                            suggestion: format!(
                                "Add (declare (type fixnum {hint_vars})) or (declaim (ftype ...)) for unboxed native arithmetic"
                            ),
                            source_span: sp,
                        });
                    }
                }
            }
            Op::AddLocalLocal { lhs, rhs } | Op::SubLocalLocal { lhs, rhs } => {
                let lt = st.local_ty(usize::from(lhs));
                let rt = st.local_ty(usize::from(rhs));
                if !lt.is_numeric_known() || !rt.is_numeric_known() {
                    let l_name = local_slot_name(vm, chunk, lhs);
                    let r_name = local_slot_name(vm, chunk, rhs);
                    notes.push(OptimizationNote {
                        function: fn_name.clone(),
                        pc,
                        severity: "note",
                        kind: "GENERIC-ARITH",
                        message: format!(
                            "unable to unbox local arithmetic ({lt}, {rt}); generic dispatch emitted"
                        ),
                        suggestion: format!(
                            "Add (declare (type fixnum {l_name} {r_name})) to enable unboxed native arithmetic"
                        ),
                        source_span: sp,
                    });
                }
            }
            Op::AddLocalConst { slot, .. } | Op::SubLocalConst { slot, .. } => {
                let lt = st.local_ty(usize::from(slot));
                if !lt.is_numeric_known() {
                    let s_name = local_slot_name(vm, chunk, slot);
                    notes.push(OptimizationNote {
                        function: fn_name.clone(),
                        pc,
                        severity: "note",
                        kind: "GENERIC-ARITH",
                        message: format!(
                            "unable to unbox constant arithmetic on `{s_name}` (inferred {lt})"
                        ),
                        suggestion: format!(
                            "Add (declare (type fixnum {s_name})) to enable unboxed native arithmetic"
                        ),
                        source_span: sp,
                    });
                }
            }
            Op::CallGlobal { sym, .. } if optimize_speed >= 3 => {
                let callee_name = vm.heap.symbols.name(sym);
                let is_fast_cl = known_builtin_return_type(vm, sym).is_some()
                    || ftypes.contains_key(&sym);
                if !is_fast_cl && inline_hints.get(&sym) != Some(&false) {
                    notes.push(OptimizationNote {
                        function: fn_name.clone(),
                        pc,
                        severity: "note",
                        kind: "DYNAMIC-CALL",
                        message: format!("global call `{callee_name}` uses full call protocol"),
                        suggestion: format!(
                            "Declare (declaim (inline {callee_name})) or (declaim (ftype ... {callee_name})) to optimize"
                        ),
                        source_span: sp,
                    });
                }
            }
            Op::MakeClosure(_) if optimize_speed >= 3 => {
                notes.push(OptimizationNote {
                    function: fn_name.clone(),
                    pc,
                    severity: "note",
                    kind: "BOXED-ALLOC",
                    message: "heap closure allocation in speed-critical path".to_string(),
                    suggestion: "Consider (declare (dynamic-extent ...)) or flat helper if closure does not escape".to_string(),
                    source_span: sp,
                });
            }
            _ => {}
        }
    }
    notes
}
