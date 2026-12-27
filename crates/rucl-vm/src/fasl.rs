//! Binary FASL (Fast-Load) compilation and loading for RUCL.
//!
//! `COMPILE-FILE` parses top-level forms, honors `EVAL-WHEN`, executes compile-time
//! definitions (`DEFPACKAGE`, `IN-PACKAGE`, `DEFMACRO`, `DEFSTRUCT`, `DEFCLASS`,
//! `DEFGENERIC`, `DEFMETHOD`), compiles `DEFUN`s and top-level expressions into
//! `BytecodeChunk`s, runs upfront static checks (`warnings-p` / `failure-p`), and
//! serializes the result to a portable `.fasl` file (`RUCLFASL` v1).

use crate::bytecode::{
    BlockExit, BytecodeChunk, BytecodeParamSpec, CaptureSrc, ClosureProto, Op,
};
use crate::{
    ClassMeta, ControlSignal, EvaluatorMode, GenericFunction, KeyParam, LambdaList, MethodEntry,
    MethodQualifier, OptionalParam, ParamPattern, Vm,
};
use rucl_core::{BigInt, ClassId, PackageId, SpecializedVector, SymbolId, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

const FASL_MAGIC: &[u8; 8] = b"RUCLFASL";
const FASL_VERSION: u32 = 1;

#[derive(Clone, Debug)]
struct FaslSymEntry {
    pkg_name: Option<String>,
    sym_name: String,
    is_keyword: bool,
}

#[derive(Clone, Debug)]
enum FaslVal {
    Nil,
    T,
    Unbound,
    Fixnum(i64),
    Char(u32),
    F32(u32),
    F64(u64),
    Symbol(u32),
    Str(String),
    Cons(Box<Self>, Box<Self>),
    Vector(Vec<Self>),
    BigInt(String),
    BitVector(Vec<u8>),
    Ratio(String, String),
    Complex(Box<Self>, Box<Self>),
    F64Vector(Vec<u64>),
    I32Vector(Vec<i32>),
    Pathname(bool, Box<[Self; 6]>),
    Package(String),
    /// Iterative proper/improper list spine (avoids stack overflow on long quoted lists).
    List(Vec<Self>, Box<Self>),
    ClassRef(u32),
    LoadFormRef(u32),
}

#[derive(Clone, Debug)]
struct FaslClosureProto {
    name: Option<u32>,
    params: FaslLambdaList,
    chunk_idx: u32,
    captures: Vec<CaptureSrc>,
}

#[derive(Clone, Debug)]
struct FaslLambdaList {
    whole: Option<u32>,
    environment: Option<u32>,
    required: Vec<FaslParamPattern>,
    optional: Vec<FaslOptionalParam>,
    rest: Option<FaslParamPattern>,
    keys: Vec<FaslKeyParam>,
    has_keys: bool,
    allow_other_keys: bool,
    aux: Vec<(u32, FaslVal)>,
}

#[derive(Clone, Debug)]
enum FaslParamPattern {
    Sym(u32),
    Destructure(Box<FaslLambdaList>),
}

#[derive(Clone, Debug)]
struct FaslOptionalParam {
    pattern: FaslParamPattern,
    default: FaslVal,
    supplied_p: Option<u32>,
}

#[derive(Clone, Debug)]
struct FaslKeyParam {
    keyword: u32,
    pattern: FaslParamPattern,
    default: FaslVal,
    supplied_p: Option<u32>,
}

#[derive(Clone, Debug)]
struct FaslParamSpec {
    min_arity: u16,
    max_arity: Option<u16>,
    opt_supplied_p: Vec<bool>,
    has_rest: bool,
    has_keys: bool,
    allow_other_keys: bool,
    keys: Vec<u32>,
    key_supplied_p: Vec<bool>,
    total_param_slots: u16,
}

#[derive(Clone, Debug)]
struct FaslBlockExit {
    sym: u32,
    start_pc: u32,
    end_pc: u32,
    exit_pc: u32,
    stack_depth: u16,
    dyn_depth: u16,
}

#[derive(Clone, Debug)]
#[allow(clippy::struct_excessive_bools)]
struct FaslChunk {
    name: Option<u32>,
    arity: u16,
    allow_self_call: bool,
    param_spec: Option<FaslParamSpec>,
    has_prologue_box: bool,
    has_dyn_prologue: bool,
    safety_zero: bool,
    closure_protos: Vec<FaslClosureProto>,
    child_chunks: Vec<FaslChunk>,
    block_exits: Vec<FaslBlockExit>,
    code: Vec<FaslOp>,
    consts: Vec<FaslVal>,
    has_loop: bool,
    uses_cnm: bool,
}

#[derive(Clone, Debug)]
enum FaslOp {
    Const(u32),
    Nil,
    True,
    Dup,
    Pop,
    GetLocal(u16),
    SetLocal(u16),
    BoxLocal(u16),
    GetCellLocal(u16),
    SetCellLocal(u16),
    GetUpval(u16),
    SetUpval(u16),
    GetGlobal(u32),
    SetGlobal(u32),
    GetGlobalFn(u32),
    MakeClosure(u32),
    Jump(u32),
    JumpIfNil(u32),
    JumpIfTruthy(u32),
    JumpIfBound { slot: u16, target: u32 },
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
    ClearMV,
    BindMultipleValues(u16),
    CallGlobal { sym: u32, argc: u8 },
    CallIndirect(u8),
    CallSelf(u8),
    RaiseTypeError,
    Return,
    TrimLocals(u16),
    Truncate(u16),
    TailCallSelf(u8),
    PopSetLocal(u16),
    AddLocalLocal { lhs: u16, rhs: u16 },
    SubLocalLocal { lhs: u16, rhs: u16 },
    AddLocalConst { slot: u16, const_idx: u32 },
    SubLocalConst { slot: u16, const_idx: u32 },
    AddAssignLocal { dst: u16, rhs: u16 },
    AddConstAssignLocal { dst: u16, const_idx: u32 },
    SubConstAssignLocal { dst: u16, const_idx: u32 },
    JumpIfNotLeLocal { lhs: u16, rhs: u16, target: u32 },
    JumpIfNotLtLocal { lhs: u16, rhs: u16, target: u32 },
    JumpIfNotGeLocal { lhs: u16, rhs: u16, target: u32 },
    JumpIfNotGtLocal { lhs: u16, rhs: u16, target: u32 },
    JumpIfNotLeLocalConst { lhs: u16, const_idx: u32, target: u32 },
    JumpIfNotLtLocalConst { lhs: u16, const_idx: u32, target: u32 },
    JumpIfNotGeLocalConst { lhs: u16, const_idx: u32, target: u32 },
    JumpIfNotGtLocalConst { lhs: u16, const_idx: u32, target: u32 },
    Aref,
    Nth,
    Assoc,
    RassocEqP,
    Member2,
    Max2,
    Min2,
    Last1,
    Length,
    SetCar,
    SetCdr,
    SetElem(u8),
    SetGethash,
    SlotSet(u32),
    InstanceSlotGet(u16),
    InstanceSlotSet { cid: u32, slot_idx: u16, slot_sym: u32 },
    InstanceOfP(u32),
    CallSetfFn { sym: u32, argc: u8 },
    CollectMV,
    NthValueConst(u16),
    TypepConst(u32),
    AssertFail(u32),
    SignalCondition(u8),
    BindDynamic(u32),
    UnbindDynamic(u16),
    ReturnFromNonLocal(u32),
    GetSetfFn(u32),
    PushMV,
    PopMV,
    ApplyCollectedMV(u8),
    SetSlotDynamic,
    SetSubseq(bool),
    SetFillPointer,
    FillPointer,
    VectorPush2,
    VectorPushExtend(bool),
    Gethash(bool),
    Values(u8),
    ConcatStr(u8),
    Subseq(bool),
    Nreverse,
    Reverse,
    CopyList,
    CharCase { up: bool },
    CharPred(u8),
    Position2,
    SetSymbolValue,
}

#[derive(Clone, Debug)]
enum FaslRecord {
    Defun {
        sym: u32,
        is_setf: bool,
        chunk: FaslChunk,
    },
    EvalChunk(FaslChunk),
    EvalForm(FaslVal),
    LoadFormCreate(u32, FaslVal),
    LoadFormInit(FaslVal),
}

struct SymInterner {
    entries: Vec<FaslSymEntry>,
    map: HashMap<u32, u32>,
}

impl SymInterner {
    fn new() -> Self {
        Self {
            entries: Vec::new(),
            map: HashMap::new(),
        }
    }

    fn intern(&mut self, vm: &Vm, sym: SymbolId) -> u32 {
        if let Some(&idx) = self.map.get(&sym.0) {
            return idx;
        }
        let info = vm.heap.symbols.get(sym);
        let is_keyword = info.package == vm.heap.symbols.keyword_pkg;
        let pkg_name = if info.package == PackageId(u32::MAX) {
            None
        } else {
            Some(vm.heap.symbols.package_name(info.package).to_string())
        };
        let idx = self.entries.len() as u32;
        self.entries.push(FaslSymEntry {
            pkg_name,
            sym_name: info.name.clone(),
            is_keyword,
        });
        self.map.insert(sym.0, idx);
        idx
    }
}

fn encode_val(vm: &Vm, interner: &mut SymInterner, val: Value) -> Result<FaslVal, String> {
    encode_val_depth(vm, interner, val, 0)
}

fn encode_val_depth(
    vm: &Vm,
    interner: &mut SymInterner,
    val: Value,
    depth: usize,
) -> Result<FaslVal, String> {
    if depth > 512 {
        return Err("FASL constant recursion depth exceeded".to_string());
    }
    if val.is_nil() {
        return Ok(FaslVal::Nil);
    }
    if val == Value::T {
        return Ok(FaslVal::T);
    }
    if val == Value::UNBOUND {
        return Ok(FaslVal::Unbound);
    }
    if let Some(n) = val.as_fixnum() {
        return Ok(FaslVal::Fixnum(n));
    }
    if let Some(c) = val.as_char() {
        return Ok(FaslVal::Char(c as u32));
    }
    if let Some(f) = val.as_f32() {
        return Ok(FaslVal::F32(f.to_bits()));
    }
    if let Some(f) = vm.heap.get_f64(val) {
        return Ok(FaslVal::F64(f.to_bits()));
    }
    if let Some(sr) = val.as_symbol_raw() {
        return Ok(FaslVal::Symbol(interner.intern(vm, SymbolId(sr))));
    }
    if let Some(s) = vm.heap.get_str(val) {
        return Ok(FaslVal::Str(s));
    }
    if val.as_cons().is_some() {
        let mut items = Vec::new();
        let mut cur = val;
        while let Some(cid) = cur.as_cons() {
            items.push(encode_val_depth(
                vm,
                interner,
                vm.heap.conses.car(cid),
                depth + 1,
            )?);
            cur = vm.heap.conses.cdr(cid);
        }
        let tail = encode_val_depth(vm, interner, cur, depth + 1)?;
        return Ok(FaslVal::List(items, Box::new(tail)));
    }
    if let Some((sub, v_idx)) = val.as_vector() {
        match &vm.heap.vectors[v_idx as usize] {
            SpecializedVector::General(items) if sub == 0 => {
                let mut out = Vec::with_capacity(items.len());
                for &it in items {
                    out.push(encode_val_depth(vm, interner, it, depth + 1)?);
                }
                return Ok(FaslVal::Vector(out));
            }
            SpecializedVector::U8(bits) if sub == 5 => {
                return Ok(FaslVal::BitVector(bits.clone()));
            }
            SpecializedVector::F64(vals) => {
                return Ok(FaslVal::F64Vector(vals.iter().map(|f| f.to_bits()).collect()));
            }
            SpecializedVector::I32(vals) => {
                return Ok(FaslVal::I32Vector(vals.clone()));
            }
            _ => {}
        }
    }
    if let Some((num, den)) = vm.heap.get_ratio_big(val) {
        return Ok(FaslVal::Ratio(num.to_string(), den.to_string()));
    }
    if let Some((re, im)) = vm.heap.get_complex(val) {
        return Ok(FaslVal::Complex(
            Box::new(encode_val_depth(vm, interner, re, depth + 1)?),
            Box::new(encode_val_depth(vm, interner, im, depth + 1)?),
        ));
    }
    if let Some(bi) = vm.heap.get_bigint(val) {
        return Ok(FaslVal::BigInt(bi.to_string()));
    }
    if let Some(slots) = vm.pathname_slots(val) {
        let mut encoded = [
            FaslVal::Nil,
            FaslVal::Nil,
            FaslVal::Nil,
            FaslVal::Nil,
            FaslVal::Nil,
            FaslVal::Nil,
        ];
        for (dst, &slot) in encoded.iter_mut().zip(slots.iter()) {
            *dst = encode_val_depth(vm, interner, slot, depth + 1)?;
        }
        return Ok(FaslVal::Pathname(
            vm.is_logical_pathname_val(val),
            Box::new(encoded),
        ));
    }
    if let Some((cid, _)) = val.as_instance()
        && cid == vm.package_class_id
        && let Some(id_val) = vm.heap.instance_slot(val, 1)
        && let Some(raw_id) = id_val.as_fixnum()
    {
        let pkg_name = vm
            .heap
            .symbols
            .package_name(rucl_core::PackageId(raw_id as u32))
            .to_string();
        return Ok(FaslVal::Package(pkg_name));
    }
    if val.as_instance().is_some()
        && let Some(cid) = vm.resolve_class_id(val)
        && let Some(meta) = vm.classes.get(cid.0 as usize)
        && meta.class_object == val
    {
        let sym_idx = interner.intern(vm, meta.name);
        return Ok(FaslVal::ClassRef(sym_idx));
    }
    if val.as_instance().is_some()
        && let Some(&lf_id) = vm.fasl_load_form_ids.get(&val.0)
    {
        return Ok(FaslVal::LoadFormRef(lf_id));
    }
    Err("Unsupported constant in FASL".to_string())
}

fn decode_val(vm: &mut Vm, syms: &[SymbolId], val: &FaslVal) -> Result<Value, String> {
    match val {
        FaslVal::Nil => Ok(Value::NIL),
        FaslVal::T => Ok(Value::T),
        FaslVal::Unbound => Ok(Value::UNBOUND),
        FaslVal::Fixnum(n) => Ok(Value::from_fixnum(*n)),
        FaslVal::Char(c) => Ok(Value::from_char(
            char::from_u32(*c).ok_or_else(|| "Invalid char in FASL".to_string())?,
        )),
        FaslVal::F32(bits) => Ok(Value::from_f32(f32::from_bits(*bits))),
        FaslVal::F64(bits) => Ok(vm.heap.alloc_f64(f64::from_bits(*bits))),
        FaslVal::Symbol(idx) => syms
            .get(*idx as usize)
            .copied()
            .map(|s| Value::from_symbol_raw(s.0))
            .ok_or_else(|| "Bad symbol ref in FASL".to_string()),
        FaslVal::Str(s) => Ok(vm.heap.alloc_str(s)),
        FaslVal::Cons(car, cdr) => {
            let a = decode_val(vm, syms, car)?;
            let b = decode_val(vm, syms, cdr)?;
            Ok(vm.heap.cons(a, b))
        }
        FaslVal::List(items, tail) => {
            let mut acc = decode_val(vm, syms, tail)?;
            for it in items.iter().rev() {
                let a = decode_val(vm, syms, it)?;
                acc = vm.heap.cons(a, acc);
            }
            Ok(acc)
        }
        FaslVal::Vector(items) => {
            let mut out = Vec::with_capacity(items.len());
            for it in items {
                out.push(decode_val(vm, syms, it)?);
            }
            Ok(vm.heap.alloc_vector(out))
        }
        FaslVal::BigInt(s) => {
            let bi = BigInt::from_str_radix(s, 10)
                .ok_or_else(|| "Invalid BigInt in FASL".to_string())?;
            Ok(vm.heap.alloc_bigint(bi))
        }
        FaslVal::BitVector(bits) => Ok(vm.heap.alloc_bit_vector(bits.clone(), None, false)),
        FaslVal::Ratio(ns, ds) => {
            let num = BigInt::from_str_radix(ns, 10)
                .ok_or_else(|| "Invalid Ratio num in FASL".to_string())?;
            let den = BigInt::from_str_radix(ds, 10)
                .ok_or_else(|| "Invalid Ratio den in FASL".to_string())?;
            vm.heap.alloc_ratio_big(num, den)
        }
        FaslVal::Complex(re, im) => {
            let r = decode_val(vm, syms, re)?;
            let i = decode_val(vm, syms, im)?;
            Ok(vm.heap.alloc_complex(r, i))
        }
        FaslVal::F64Vector(bits) => {
            let vals: Vec<f64> = bits.iter().map(|&b| f64::from_bits(b)).collect();
            Ok(vm.heap.alloc_f64_vector(vals))
        }
        FaslVal::I32Vector(vals) => Ok(vm.heap.alloc_vector(
            vals.iter()
                .map(|&n| Value::from_fixnum(i64::from(n)))
                .collect(),
        )),
        FaslVal::Pathname(logical, slots) => {
            let decoded = [
                decode_val(vm, syms, &slots[0])?,
                decode_val(vm, syms, &slots[1])?,
                decode_val(vm, syms, &slots[2])?,
                decode_val(vm, syms, &slots[3])?,
                decode_val(vm, syms, &slots[4])?,
                decode_val(vm, syms, &slots[5])?,
            ];
            Ok(vm.alloc_pathname(*logical, decoded))
        }
        FaslVal::Package(name) => {
            let pid = vm
                .heap
                .symbols
                .find_package(name)
                .unwrap_or(vm.heap.symbols.cl_user_pkg);
            Ok(vm.package_value(pid))
        }
        FaslVal::ClassRef(sym_idx) => {
            let sym = syms
                .get(*sym_idx as usize)
                .copied()
                .ok_or_else(|| "Bad class symbol ref in FASL".to_string())?;
            let cid = vm
                .class_by_name
                .get(&sym)
                .copied()
                .ok_or_else(|| "Unknown class in FASL".to_string())?;
            Ok(vm.classes[cid.0 as usize].class_object)
        }
        FaslVal::LoadFormRef(lf_id) => vm
            .fasl_load_form_vals
            .get(lf_id)
            .copied()
            .ok_or_else(|| format!("Unresolved load-form ref {lf_id} in FASL")),
    }
}

fn encode_pat(
    vm: &Vm,
    interner: &mut SymInterner,
    p: &ParamPattern,
) -> Result<FaslParamPattern, String> {
    match p {
        ParamPattern::Symbol(s) => Ok(FaslParamPattern::Sym(interner.intern(vm, *s))),
        ParamPattern::Destructure(sub) => Ok(FaslParamPattern::Destructure(Box::new(
            encode_lambda_list(vm, interner, sub)?,
        ))),
    }
}

fn encode_lambda_list(
    vm: &Vm,
    interner: &mut SymInterner,
    ll: &LambdaList,
) -> Result<FaslLambdaList, String> {
    let mut required = Vec::with_capacity(ll.required.len());
    for p in &ll.required {
        required.push(encode_pat(vm, interner, p)?);
    }
    let mut optional = Vec::with_capacity(ll.optional.len());
    for o in &ll.optional {
        optional.push(FaslOptionalParam {
            pattern: encode_pat(vm, interner, &o.pattern)?,
            default: encode_val(vm, interner, o.default)?,
            supplied_p: o.supplied_p.map(|s| interner.intern(vm, s)),
        });
    }
    let rest = ll
        .rest
        .as_ref()
        .map(|p| encode_pat(vm, interner, p))
        .transpose()?;
    let mut keys = Vec::with_capacity(ll.keys.len());
    for k in &ll.keys {
        keys.push(FaslKeyParam {
            keyword: interner.intern(vm, k.keyword),
            pattern: encode_pat(vm, interner, &k.pattern)?,
            default: encode_val(vm, interner, k.default)?,
            supplied_p: k.supplied_p.map(|s| interner.intern(vm, s)),
        });
    }
    let mut aux = Vec::with_capacity(ll.aux.len());
    for &(s, v) in &ll.aux {
        aux.push((interner.intern(vm, s), encode_val(vm, interner, v)?));
    }
    Ok(FaslLambdaList {
        whole: ll.whole.map(|s| interner.intern(vm, s)),
        environment: ll.environment.map(|s| interner.intern(vm, s)),
        required,
        optional,
        rest,
        keys,
        has_keys: ll.has_keys,
        allow_other_keys: ll.allow_other_keys,
        aux,
    })
}

fn decode_pat(
    vm: &mut Vm,
    syms: &[SymbolId],
    p: &FaslParamPattern,
) -> Result<ParamPattern, String> {
    match p {
        FaslParamPattern::Sym(s) => {
            let sym = syms
                .get(*s as usize)
                .copied()
                .ok_or_else(|| "Bad sym ref in ParamPattern".to_string())?;
            Ok(ParamPattern::Symbol(sym))
        }
        FaslParamPattern::Destructure(sub) => Ok(ParamPattern::Destructure(Box::new(
            decode_lambda_list(vm, syms, sub)?,
        ))),
    }
}

fn decode_lambda_list(
    vm: &mut Vm,
    syms: &[SymbolId],
    ll: &FaslLambdaList,
) -> Result<LambdaList, String> {
    let get_sym = |idx: u32| -> Result<SymbolId, String> {
        syms.get(idx as usize)
            .copied()
            .ok_or_else(|| "Bad sym ref in LambdaList".to_string())
    };
    let mut required = Vec::with_capacity(ll.required.len());
    for p in &ll.required {
        required.push(decode_pat(vm, syms, p)?);
    }
    let mut optional = Vec::with_capacity(ll.optional.len());
    for o in &ll.optional {
        optional.push(OptionalParam {
            pattern: decode_pat(vm, syms, &o.pattern)?,
            default: decode_val(vm, syms, &o.default)?,
            supplied_p: o.supplied_p.map(get_sym).transpose()?,
        });
    }
    let rest = ll
        .rest
        .as_ref()
        .map(|p| decode_pat(vm, syms, p))
        .transpose()?;
    let mut keys = Vec::with_capacity(ll.keys.len());
    for k in &ll.keys {
        keys.push(KeyParam {
            keyword: get_sym(k.keyword)?,
            pattern: decode_pat(vm, syms, &k.pattern)?,
            default: decode_val(vm, syms, &k.default)?,
            supplied_p: k.supplied_p.map(get_sym).transpose()?,
        });
    }
    let mut aux = Vec::with_capacity(ll.aux.len());
    for (s, v) in &ll.aux {
        aux.push((get_sym(*s)?, decode_val(vm, syms, v)?));
    }
    Ok(LambdaList {
        whole: ll.whole.map(get_sym).transpose()?,
        whole_pattern: None,
        environment: ll.environment.map(get_sym).transpose()?,
        required,
        optional,
        rest,
        keys,
        has_keys: ll.has_keys,
        allow_other_keys: ll.allow_other_keys,
        aux,
    })
}

fn encode_op(vm: &Vm, interner: &mut SymInterner, op: Op) -> FaslOp {
    match op {
        Op::Const(i) => FaslOp::Const(i),
        Op::Nil => FaslOp::Nil,
        Op::True => FaslOp::True,
        Op::Dup => FaslOp::Dup,
        Op::Pop => FaslOp::Pop,
        Op::GetLocal(s) => FaslOp::GetLocal(s),
        Op::SetLocal(s) => FaslOp::SetLocal(s),
        Op::BoxLocal(s) => FaslOp::BoxLocal(s),
        Op::GetCellLocal(s) => FaslOp::GetCellLocal(s),
        Op::SetCellLocal(s) => FaslOp::SetCellLocal(s),
        Op::GetUpval(u) => FaslOp::GetUpval(u),
        Op::SetUpval(u) => FaslOp::SetUpval(u),
        Op::GetGlobal(s) => FaslOp::GetGlobal(interner.intern(vm, s)),
        Op::SetGlobal(s) => FaslOp::SetGlobal(interner.intern(vm, s)),
        Op::GetGlobalFn(s) => FaslOp::GetGlobalFn(interner.intern(vm, s)),
        Op::MakeClosure(i) => FaslOp::MakeClosure(i),
        Op::Jump(t) => FaslOp::Jump(t),
        Op::JumpIfNil(t) => FaslOp::JumpIfNil(t),
        Op::JumpIfTruthy(t) => FaslOp::JumpIfTruthy(t),
        Op::JumpIfBound { slot, target } => FaslOp::JumpIfBound { slot, target },
        Op::Add2 => FaslOp::Add2,
        Op::Sub2 => FaslOp::Sub2,
        Op::Mul2 => FaslOp::Mul2,
        Op::Div2 => FaslOp::Div2,
        Op::NumEq2 => FaslOp::NumEq2,
        Op::Lt2 => FaslOp::Lt2,
        Op::Gt2 => FaslOp::Gt2,
        Op::Le2 => FaslOp::Le2,
        Op::Ge2 => FaslOp::Ge2,
        Op::Eq2 => FaslOp::Eq2,
        Op::Eql2 => FaslOp::Eql2,
        Op::Not => FaslOp::Not,
        Op::Cons => FaslOp::Cons,
        Op::Car => FaslOp::Car,
        Op::Cdr => FaslOp::Cdr,
        Op::Cadr => FaslOp::Cadr,
        Op::Caddr => FaslOp::Caddr,
        Op::Consp => FaslOp::Consp,
        Op::Listp => FaslOp::Listp,
        Op::Schar => FaslOp::Schar,
        Op::CharCode => FaslOp::CharCode,
        Op::CodeChar => FaslOp::CodeChar,
        Op::CharEq2 => FaslOp::CharEq2,
        Op::StrEq2 => FaslOp::StrEq2,
        Op::Ash => FaslOp::Ash,
        Op::Logand2 => FaslOp::Logand2,
        Op::Logior2 => FaslOp::Logior2,
        Op::Logxor2 => FaslOp::Logxor2,
        Op::Logbitp => FaslOp::Logbitp,
        Op::Mod2 => FaslOp::Mod2,
        Op::Rem2 => FaslOp::Rem2,
        Op::Truncate2 => FaslOp::Truncate2,
        Op::Floor2 => FaslOp::Floor2,
        Op::Abs => FaslOp::Abs,
        Op::Atom => FaslOp::Atom,
        Op::Symbolp => FaslOp::Symbolp,
        Op::Integerp => FaslOp::Integerp,
        Op::Zerop => FaslOp::Zerop,
        Op::Minusp => FaslOp::Minusp,
        Op::Plusp => FaslOp::Plusp,
        Op::ClearMV => FaslOp::ClearMV,
        Op::BindMultipleValues(n) => FaslOp::BindMultipleValues(n),
        Op::CallGlobal { sym, argc } => FaslOp::CallGlobal {
            sym: interner.intern(vm, sym),
            argc,
        },
        Op::CallIndirect(a) => FaslOp::CallIndirect(a),
        Op::CallSelf(a) => FaslOp::CallSelf(a),
        Op::RaiseTypeError => FaslOp::RaiseTypeError,
        Op::Return => FaslOp::Return,
        Op::TrimLocals(k) => FaslOp::TrimLocals(k),
        Op::Truncate(k) => FaslOp::Truncate(k),
        Op::TailCallSelf(a) => FaslOp::TailCallSelf(a),
        Op::PopSetLocal(s) => FaslOp::PopSetLocal(s),
        Op::AddLocalLocal { lhs, rhs } => FaslOp::AddLocalLocal { lhs, rhs },
        Op::SubLocalLocal { lhs, rhs } => FaslOp::SubLocalLocal { lhs, rhs },
        Op::AddLocalConst { slot, const_idx } => FaslOp::AddLocalConst { slot, const_idx },
        Op::SubLocalConst { slot, const_idx } => FaslOp::SubLocalConst { slot, const_idx },
        Op::AddAssignLocal { dst, rhs } => FaslOp::AddAssignLocal { dst, rhs },
        Op::AddConstAssignLocal { dst, const_idx } => {
            FaslOp::AddConstAssignLocal { dst, const_idx }
        }
        Op::SubConstAssignLocal { dst, const_idx } => {
            FaslOp::SubConstAssignLocal { dst, const_idx }
        }
        Op::JumpIfNotLeLocal { lhs, rhs, target } => FaslOp::JumpIfNotLeLocal { lhs, rhs, target },
        Op::JumpIfNotLtLocal { lhs, rhs, target } => FaslOp::JumpIfNotLtLocal { lhs, rhs, target },
        Op::JumpIfNotGeLocal { lhs, rhs, target } => FaslOp::JumpIfNotGeLocal { lhs, rhs, target },
        Op::JumpIfNotGtLocal { lhs, rhs, target } => FaslOp::JumpIfNotGtLocal { lhs, rhs, target },
        Op::JumpIfNotLeLocalConst {
            lhs,
            const_idx,
            target,
        } => FaslOp::JumpIfNotLeLocalConst {
            lhs,
            const_idx,
            target,
        },
        Op::JumpIfNotLtLocalConst {
            lhs,
            const_idx,
            target,
        } => FaslOp::JumpIfNotLtLocalConst {
            lhs,
            const_idx,
            target,
        },
        Op::JumpIfNotGeLocalConst {
            lhs,
            const_idx,
            target,
        } => FaslOp::JumpIfNotGeLocalConst {
            lhs,
            const_idx,
            target,
        },
        Op::JumpIfNotGtLocalConst {
            lhs,
            const_idx,
            target,
        } => FaslOp::JumpIfNotGtLocalConst {
            lhs,
            const_idx,
            target,
        },
        Op::Aref => FaslOp::Aref,
        Op::Nth => FaslOp::Nth,
        Op::Assoc => FaslOp::Assoc,
        Op::RassocEqP => FaslOp::RassocEqP,
        Op::Member2 => FaslOp::Member2,
        Op::Max2 => FaslOp::Max2,
        Op::Min2 => FaslOp::Min2,
        Op::Last1 => FaslOp::Last1,
        Op::Length => FaslOp::Length,
        Op::SetCar => FaslOp::SetCar,
        Op::SetCdr => FaslOp::SetCdr,
        Op::SetElem(k) => FaslOp::SetElem(k),
        Op::SetGethash => FaslOp::SetGethash,
        Op::SlotSet(s) => FaslOp::SlotSet(interner.intern(vm, s)),
        Op::InstanceSlotGet(i) => FaslOp::InstanceSlotGet(i),
        Op::InstanceSlotSet {
            cid,
            slot_idx,
            slot_sym,
        } => FaslOp::InstanceSlotSet {
            cid,
            slot_idx,
            slot_sym: interner.intern(vm, slot_sym),
        },
        Op::InstanceOfP(c) => FaslOp::InstanceOfP(c),
        Op::CallSetfFn { sym, argc } => FaslOp::CallSetfFn {
            sym: interner.intern(vm, sym),
            argc,
        },
        Op::CollectMV => FaslOp::CollectMV,
        Op::NthValueConst(i) => FaslOp::NthValueConst(i),
        Op::TypepConst(c) => FaslOp::TypepConst(c),
        Op::AssertFail(c) => FaslOp::AssertFail(c),
        Op::SignalCondition(a) => FaslOp::SignalCondition(a),
        Op::BindDynamic(s) => FaslOp::BindDynamic(interner.intern(vm, s)),
        Op::UnbindDynamic(n) => FaslOp::UnbindDynamic(n),
        Op::ReturnFromNonLocal(s) => FaslOp::ReturnFromNonLocal(interner.intern(vm, s)),
        Op::GetSetfFn(s) => FaslOp::GetSetfFn(interner.intern(vm, s)),
        Op::PushMV => FaslOp::PushMV,
        Op::PopMV => FaslOp::PopMV,
        Op::ApplyCollectedMV(n) => FaslOp::ApplyCollectedMV(n),
        Op::SetSlotDynamic => FaslOp::SetSlotDynamic,
        Op::SetSubseq(h) => FaslOp::SetSubseq(h),
        Op::SetFillPointer => FaslOp::SetFillPointer,
        Op::FillPointer => FaslOp::FillPointer,
        Op::VectorPush2 => FaslOp::VectorPush2,
        Op::VectorPushExtend(h) => FaslOp::VectorPushExtend(h),
        Op::Gethash(h) => FaslOp::Gethash(h),
        Op::Values(n) => FaslOp::Values(n),
        Op::ConcatStr(n) => FaslOp::ConcatStr(n),
        Op::Subseq(h) => FaslOp::Subseq(h),
        Op::Nreverse => FaslOp::Nreverse,
        Op::Reverse => FaslOp::Reverse,
        Op::CopyList => FaslOp::CopyList,
        Op::CharCase { up } => FaslOp::CharCase { up },
        Op::CharPred(p) => FaslOp::CharPred(match p {
            rucl_jit::CharPredKind::Digit => 0,
            rucl_jit::CharPredKind::Alpha => 1,
            rucl_jit::CharPredKind::Alphanumeric => 2,
        }),
        Op::Position2 => FaslOp::Position2,
        Op::SetSymbolValue => FaslOp::SetSymbolValue,
    }
}

fn decode_op(syms: &[SymbolId], op: &FaslOp) -> Result<Op, String> {
    let get_sym = |idx: u32| -> Result<SymbolId, String> {
        syms.get(idx as usize)
            .copied()
            .ok_or_else(|| "Bad sym ref in Op".to_string())
    };
    Ok(match *op {
        FaslOp::Const(i) => Op::Const(i),
        FaslOp::Nil => Op::Nil,
        FaslOp::True => Op::True,
        FaslOp::Dup => Op::Dup,
        FaslOp::Pop => Op::Pop,
        FaslOp::GetLocal(s) => Op::GetLocal(s),
        FaslOp::SetLocal(s) => Op::SetLocal(s),
        FaslOp::BoxLocal(s) => Op::BoxLocal(s),
        FaslOp::GetCellLocal(s) => Op::GetCellLocal(s),
        FaslOp::SetCellLocal(s) => Op::SetCellLocal(s),
        FaslOp::GetUpval(u) => Op::GetUpval(u),
        FaslOp::SetUpval(u) => Op::SetUpval(u),
        FaslOp::GetGlobal(s) => Op::GetGlobal(get_sym(s)?),
        FaslOp::SetGlobal(s) => Op::SetGlobal(get_sym(s)?),
        FaslOp::GetGlobalFn(s) => Op::GetGlobalFn(get_sym(s)?),
        FaslOp::MakeClosure(i) => Op::MakeClosure(i),
        FaslOp::Jump(t) => Op::Jump(t),
        FaslOp::JumpIfNil(t) => Op::JumpIfNil(t),
        FaslOp::JumpIfTruthy(t) => Op::JumpIfTruthy(t),
        FaslOp::JumpIfBound { slot, target } => Op::JumpIfBound { slot, target },
        FaslOp::Add2 => Op::Add2,
        FaslOp::Sub2 => Op::Sub2,
        FaslOp::Mul2 => Op::Mul2,
        FaslOp::Div2 => Op::Div2,
        FaslOp::NumEq2 => Op::NumEq2,
        FaslOp::Lt2 => Op::Lt2,
        FaslOp::Gt2 => Op::Gt2,
        FaslOp::Le2 => Op::Le2,
        FaslOp::Ge2 => Op::Ge2,
        FaslOp::Eq2 => Op::Eq2,
        FaslOp::Eql2 => Op::Eql2,
        FaslOp::Not => Op::Not,
        FaslOp::Cons => Op::Cons,
        FaslOp::Car => Op::Car,
        FaslOp::Cdr => Op::Cdr,
        FaslOp::Cadr => Op::Cadr,
        FaslOp::Caddr => Op::Caddr,
        FaslOp::Consp => Op::Consp,
        FaslOp::Listp => Op::Listp,
        FaslOp::Schar => Op::Schar,
        FaslOp::CharCode => Op::CharCode,
        FaslOp::CodeChar => Op::CodeChar,
        FaslOp::CharEq2 => Op::CharEq2,
        FaslOp::StrEq2 => Op::StrEq2,
        FaslOp::Ash => Op::Ash,
        FaslOp::Logand2 => Op::Logand2,
        FaslOp::Logior2 => Op::Logior2,
        FaslOp::Logxor2 => Op::Logxor2,
        FaslOp::Logbitp => Op::Logbitp,
        FaslOp::Mod2 => Op::Mod2,
        FaslOp::Rem2 => Op::Rem2,
        FaslOp::Truncate2 => Op::Truncate2,
        FaslOp::Floor2 => Op::Floor2,
        FaslOp::Abs => Op::Abs,
        FaslOp::Atom => Op::Atom,
        FaslOp::Symbolp => Op::Symbolp,
        FaslOp::Integerp => Op::Integerp,
        FaslOp::Zerop => Op::Zerop,
        FaslOp::Minusp => Op::Minusp,
        FaslOp::Plusp => Op::Plusp,
        FaslOp::ClearMV => Op::ClearMV,
        FaslOp::BindMultipleValues(n) => Op::BindMultipleValues(n),
        FaslOp::CallGlobal { sym, argc } => Op::CallGlobal {
            sym: get_sym(sym)?,
            argc,
        },
        FaslOp::CallIndirect(a) => Op::CallIndirect(a),
        FaslOp::CallSelf(a) => Op::CallSelf(a),
        FaslOp::RaiseTypeError => Op::RaiseTypeError,
        FaslOp::Return => Op::Return,
        FaslOp::TrimLocals(k) => Op::TrimLocals(k),
        FaslOp::Truncate(k) => Op::Truncate(k),
        FaslOp::TailCallSelf(a) => Op::TailCallSelf(a),
        FaslOp::PopSetLocal(s) => Op::PopSetLocal(s),
        FaslOp::AddLocalLocal { lhs, rhs } => Op::AddLocalLocal { lhs, rhs },
        FaslOp::SubLocalLocal { lhs, rhs } => Op::SubLocalLocal { lhs, rhs },
        FaslOp::AddLocalConst { slot, const_idx } => Op::AddLocalConst { slot, const_idx },
        FaslOp::SubLocalConst { slot, const_idx } => Op::SubLocalConst { slot, const_idx },
        FaslOp::AddAssignLocal { dst, rhs } => Op::AddAssignLocal { dst, rhs },
        FaslOp::AddConstAssignLocal { dst, const_idx } => {
            Op::AddConstAssignLocal { dst, const_idx }
        }
        FaslOp::SubConstAssignLocal { dst, const_idx } => {
            Op::SubConstAssignLocal { dst, const_idx }
        }
        FaslOp::JumpIfNotLeLocal { lhs, rhs, target } => Op::JumpIfNotLeLocal { lhs, rhs, target },
        FaslOp::JumpIfNotLtLocal { lhs, rhs, target } => Op::JumpIfNotLtLocal { lhs, rhs, target },
        FaslOp::JumpIfNotGeLocal { lhs, rhs, target } => Op::JumpIfNotGeLocal { lhs, rhs, target },
        FaslOp::JumpIfNotGtLocal { lhs, rhs, target } => Op::JumpIfNotGtLocal { lhs, rhs, target },
        FaslOp::JumpIfNotLeLocalConst {
            lhs,
            const_idx,
            target,
        } => Op::JumpIfNotLeLocalConst {
            lhs,
            const_idx,
            target,
        },
        FaslOp::JumpIfNotLtLocalConst {
            lhs,
            const_idx,
            target,
        } => Op::JumpIfNotLtLocalConst {
            lhs,
            const_idx,
            target,
        },
        FaslOp::JumpIfNotGeLocalConst {
            lhs,
            const_idx,
            target,
        } => Op::JumpIfNotGeLocalConst {
            lhs,
            const_idx,
            target,
        },
        FaslOp::JumpIfNotGtLocalConst {
            lhs,
            const_idx,
            target,
        } => Op::JumpIfNotGtLocalConst {
            lhs,
            const_idx,
            target,
        },
        FaslOp::Aref => Op::Aref,
        FaslOp::Nth => Op::Nth,
        FaslOp::Assoc => Op::Assoc,
        FaslOp::RassocEqP => Op::RassocEqP,
        FaslOp::Member2 => Op::Member2,
        FaslOp::Max2 => Op::Max2,
        FaslOp::Min2 => Op::Min2,
        FaslOp::Last1 => Op::Last1,
        FaslOp::Length => Op::Length,
        FaslOp::SetCar => Op::SetCar,
        FaslOp::SetCdr => Op::SetCdr,
        FaslOp::SetElem(k) => Op::SetElem(k),
        FaslOp::SetGethash => Op::SetGethash,
        FaslOp::SlotSet(s) => Op::SlotSet(get_sym(s)?),
        FaslOp::InstanceSlotGet(i) => Op::InstanceSlotGet(i),
        FaslOp::InstanceSlotSet {
            cid,
            slot_idx,
            slot_sym,
        } => Op::InstanceSlotSet {
            cid,
            slot_idx,
            slot_sym: get_sym(slot_sym)?,
        },
        FaslOp::InstanceOfP(c) => Op::InstanceOfP(c),
        FaslOp::CallSetfFn { sym, argc } => Op::CallSetfFn {
            sym: get_sym(sym)?,
            argc,
        },
        FaslOp::CollectMV => Op::CollectMV,
        FaslOp::NthValueConst(i) => Op::NthValueConst(i),
        FaslOp::TypepConst(c) => Op::TypepConst(c),
        FaslOp::AssertFail(c) => Op::AssertFail(c),
        FaslOp::SignalCondition(a) => Op::SignalCondition(a),
        FaslOp::BindDynamic(s) => Op::BindDynamic(get_sym(s)?),
        FaslOp::UnbindDynamic(n) => Op::UnbindDynamic(n),
        FaslOp::ReturnFromNonLocal(s) => Op::ReturnFromNonLocal(get_sym(s)?),
        FaslOp::GetSetfFn(s) => Op::GetSetfFn(get_sym(s)?),
        FaslOp::PushMV => Op::PushMV,
        FaslOp::PopMV => Op::PopMV,
        FaslOp::ApplyCollectedMV(n) => Op::ApplyCollectedMV(n),
        FaslOp::SetSlotDynamic => Op::SetSlotDynamic,
        FaslOp::SetSubseq(h) => Op::SetSubseq(h),
        FaslOp::SetFillPointer => Op::SetFillPointer,
        FaslOp::FillPointer => Op::FillPointer,
        FaslOp::VectorPush2 => Op::VectorPush2,
        FaslOp::VectorPushExtend(h) => Op::VectorPushExtend(h),
        FaslOp::Gethash(h) => Op::Gethash(h),
        FaslOp::Values(n) => Op::Values(n),
        FaslOp::ConcatStr(n) => Op::ConcatStr(n),
        FaslOp::Subseq(h) => Op::Subseq(h),
        FaslOp::Nreverse => Op::Nreverse,
        FaslOp::Reverse => Op::Reverse,
        FaslOp::CopyList => Op::CopyList,
        FaslOp::CharCase { up } => Op::CharCase { up },
        FaslOp::CharPred(p) => Op::CharPred(match p {
            0 => rucl_jit::CharPredKind::Digit,
            1 => rucl_jit::CharPredKind::Alpha,
            _ => rucl_jit::CharPredKind::Alphanumeric,
        }),
        FaslOp::Position2 => Op::Position2,
        FaslOp::SetSymbolValue => Op::SetSymbolValue,
    })
}

fn encode_chunk(
    vm: &Vm,
    interner: &mut SymInterner,
    chunk: &BytecodeChunk,
) -> Result<FaslChunk, String> {
    let mut child_chunks = Vec::with_capacity(chunk.closure_protos.len());
    let mut closure_protos = Vec::with_capacity(chunk.closure_protos.len());
    for proto in &chunk.closure_protos {
        let child = vm
            .bytecode_chunks
            .get(proto.bc_idx as usize)
            .ok_or_else(|| "Missing child closure chunk".to_string())?;
        let child_idx = child_chunks.len() as u32;
        child_chunks.push(encode_chunk(vm, interner, child)?);
        closure_protos.push(FaslClosureProto {
            name: proto.name.map(|s| interner.intern(vm, s)),
            params: encode_lambda_list(vm, interner, &proto.params)?,
            chunk_idx: child_idx,
            captures: proto.captures.clone(),
        });
    }
    let param_spec = chunk.param_spec.as_ref().map(|ps| FaslParamSpec {
        min_arity: ps.min_arity,
        max_arity: ps.max_arity,
        opt_supplied_p: ps.opt_supplied_p.clone(),
        has_rest: ps.has_rest,
        has_keys: ps.has_keys,
        allow_other_keys: ps.allow_other_keys,
        keys: ps.keys.iter().map(|&s| interner.intern(vm, s)).collect(),
        key_supplied_p: ps.key_supplied_p.clone(),
        total_param_slots: ps.total_param_slots,
    });
    let block_exits = chunk
        .block_exits
        .iter()
        .map(|be| FaslBlockExit {
            sym: interner.intern(vm, be.sym),
            start_pc: be.start_pc,
            end_pc: be.end_pc,
            exit_pc: be.exit_pc,
            stack_depth: be.stack_depth,
            dyn_depth: be.dyn_depth,
        })
        .collect();
    let code = chunk
        .code
        .iter()
        .map(|&op| encode_op(vm, interner, op))
        .collect();
    let mut consts = Vec::with_capacity(chunk.consts.len());
    for &c in &chunk.consts {
        consts.push(encode_val(vm, interner, c)?);
    }
    Ok(FaslChunk {
        name: chunk.name.map(|s| interner.intern(vm, s)),
        arity: chunk.arity,
        allow_self_call: chunk.allow_self_call,
        param_spec,
        has_prologue_box: chunk.has_prologue_box,
        has_dyn_prologue: chunk.has_dyn_prologue,
        safety_zero: chunk.safety_zero,
        closure_protos,
        child_chunks,
        block_exits,
        code,
        consts,
        has_loop: chunk.has_loop,
        uses_cnm: chunk.uses_cnm,
    })
}

fn decode_chunk(vm: &mut Vm, syms: &[SymbolId], fc: &FaslChunk) -> Result<u32, String> {
    decode_chunk_inner(vm, syms, fc, true)
}

fn decode_chunk_inner(
    vm: &mut Vm,
    syms: &[SymbolId],
    fc: &FaslChunk,
    is_root: bool,
) -> Result<u32, String> {
    let get_sym = |idx: u32| -> Result<SymbolId, String> {
        syms.get(idx as usize)
            .copied()
            .ok_or_else(|| "Bad sym ref in chunk".to_string())
    };
    let mut child_bc_indices = Vec::with_capacity(fc.child_chunks.len());
    for child in &fc.child_chunks {
        child_bc_indices.push(decode_chunk_inner(vm, syms, child, false)?);
    }
    let mut closure_protos = Vec::with_capacity(fc.closure_protos.len());
    for cp in &fc.closure_protos {
        closure_protos.push(ClosureProto {
            name: cp.name.map(get_sym).transpose()?,
            params: Rc::new(decode_lambda_list(vm, syms, &cp.params)?),
            bc_idx: child_bc_indices[cp.chunk_idx as usize],
            captures: cp.captures.clone(),
        });
    }
    let param_spec = fc
        .param_spec
        .as_ref()
        .map(|ps| -> Result<Box<BytecodeParamSpec>, String> {
            let mut keys = Vec::with_capacity(ps.keys.len());
            for &k in &ps.keys {
                keys.push(get_sym(k)?);
            }
            Ok(Box::new(BytecodeParamSpec {
                min_arity: ps.min_arity,
                max_arity: ps.max_arity,
                opt_supplied_p: ps.opt_supplied_p.clone(),
                has_rest: ps.has_rest,
                has_keys: ps.has_keys,
                allow_other_keys: ps.allow_other_keys,
                keys,
                key_supplied_p: ps.key_supplied_p.clone(),
                total_param_slots: ps.total_param_slots,
            }))
        })
        .transpose()?;
    let mut block_exits = Vec::with_capacity(fc.block_exits.len());
    for be in &fc.block_exits {
        block_exits.push(BlockExit {
            sym: get_sym(be.sym)?,
            start_pc: be.start_pc,
            end_pc: be.end_pc,
            exit_pc: be.exit_pc,
            stack_depth: be.stack_depth,
            dyn_depth: be.dyn_depth,
        });
    }
    let mut code = Vec::with_capacity(fc.code.len());
    for op in &fc.code {
        code.push(decode_op(syms, op)?);
    }
    let mut consts = Vec::with_capacity(fc.consts.len());
    for c in &fc.consts {
        consts.push(decode_val(vm, syms, c)?);
    }
    for c in &mut consts {
        *c = vm.heap.conses.promote_subtree_to_old(*c);
    }
    let has_protos = !closure_protos.is_empty();
    let chunk = BytecodeChunk {
        name: fc.name.map(get_sym).transpose()?,
        arity: fc.arity,
        allow_self_call: fc.allow_self_call,
        param_spec,
        has_prologue_box: fc.has_prologue_box,
        has_dyn_prologue: fc.has_dyn_prologue,
        safety_zero: fc.safety_zero,
        closure_protos,
        block_exits,
        code,
        consts,
        has_loop: fc.has_loop,
        uses_cnm: fc.uses_cnm,
        ..Default::default()
    };
    let idx = vm.bytecode_chunks.len() as u32;
    vm.bytecode_chunks.push(chunk);
    if is_root && has_protos {
        crate::bytecode::compute_flat_upvals_tree(&mut vm.bytecode_chunks, idx as usize);
    }
    Ok(idx)
}

// ============================================================================
// Binary Codec (zero external dependencies)
// ============================================================================

struct BinW {
    buf: Vec<u8>,
}

impl BinW {
    fn new() -> Self {
        Self {
            buf: Vec::with_capacity(4096),
        }
    }
    fn u8(&mut self, v: u8) {
        self.buf.push(v);
    }
    fn bool(&mut self, v: bool) {
        self.u8(u8::from(v));
    }
    fn u16(&mut self, v: u16) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    fn u32(&mut self, v: u32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    fn u64(&mut self, v: u64) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    fn i64(&mut self, v: i64) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    fn str(&mut self, s: &str) {
        self.u32(s.len() as u32);
        self.buf.extend_from_slice(s.as_bytes());
    }
    fn opt_u32(&mut self, v: Option<u32>) {
        match v {
            None => self.u8(0),
            Some(x) => {
                self.u8(1);
                self.u32(x);
            }
        }
    }
    fn opt_u16(&mut self, v: Option<u16>) {
        match v {
            None => self.u8(0),
            Some(x) => {
                self.u8(1);
                self.u16(x);
            }
        }
    }
}

struct BinR<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> BinR<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        if self.pos + n > self.buf.len() {
            return Err("Unexpected EOF in FASL".to_string());
        }
        let s = &self.buf[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }
    fn bool(&mut self) -> Result<bool, String> {
        Ok(self.u8()? != 0)
    }
    fn u16(&mut self) -> Result<u16, String> {
        let s = self.take(2)?;
        Ok(u16::from_le_bytes([s[0], s[1]]))
    }
    fn u32(&mut self) -> Result<u32, String> {
        let s = self.take(4)?;
        Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    }
    fn u64(&mut self) -> Result<u64, String> {
        let s = self.take(8)?;
        Ok(u64::from_le_bytes([
            s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
        ]))
    }
    fn i64(&mut self) -> Result<i64, String> {
        let s = self.take(8)?;
        Ok(i64::from_le_bytes([
            s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
        ]))
    }
    fn str(&mut self) -> Result<String, String> {
        let len = self.u32()? as usize;
        let bytes = self.take(len)?;
        std::str::from_utf8(bytes)
            .map(str::to_string)
            .map_err(|_| "Invalid UTF-8 in FASL".to_string())
    }
    fn opt_u32(&mut self) -> Result<Option<u32>, String> {
        Ok(if self.u8()? == 0 {
            None
        } else {
            Some(self.u32()?)
        })
    }
    fn opt_u16(&mut self) -> Result<Option<u16>, String> {
        Ok(if self.u8()? == 0 {
            None
        } else {
            Some(self.u16()?)
        })
    }
}

fn write_val(w: &mut BinW, v: &FaslVal) {
    match v {
        FaslVal::Nil => w.u8(0),
        FaslVal::T => w.u8(1),
        FaslVal::Unbound => w.u8(2),
        FaslVal::Fixnum(n) => {
            w.u8(3);
            w.i64(*n);
        }
        FaslVal::Char(c) => {
            w.u8(4);
            w.u32(*c);
        }
        FaslVal::F32(b) => {
            w.u8(5);
            w.u32(*b);
        }
        FaslVal::F64(b) => {
            w.u8(6);
            w.u64(*b);
        }
        FaslVal::Symbol(s) => {
            w.u8(7);
            w.u32(*s);
        }
        FaslVal::Str(s) => {
            w.u8(8);
            w.str(s);
        }
        FaslVal::Cons(a, b) => {
            w.u8(9);
            write_val(w, a);
            write_val(w, b);
        }
        FaslVal::Vector(items) => {
            w.u8(10);
            w.u32(items.len() as u32);
            for it in items {
                write_val(w, it);
            }
        }
        FaslVal::BigInt(s) => {
            w.u8(11);
            w.str(s);
        }
        FaslVal::BitVector(bits) => {
            w.u8(12);
            w.u32(bits.len() as u32);
            for &b in bits {
                w.u8(b);
            }
        }
        FaslVal::Ratio(ns, ds) => {
            w.u8(13);
            w.str(ns);
            w.str(ds);
        }
        FaslVal::Complex(re, im) => {
            w.u8(14);
            write_val(w, re);
            write_val(w, im);
        }
        FaslVal::F64Vector(vals) => {
            w.u8(15);
            w.u32(vals.len() as u32);
            for &b in vals {
                w.u64(b);
            }
        }
        FaslVal::I32Vector(vals) => {
            w.u8(16);
            w.u32(vals.len() as u32);
            for &n in vals {
                w.u32(n as u32);
            }
        }
        FaslVal::Pathname(logical, slots) => {
            w.u8(17);
            w.bool(*logical);
            for s in &**slots {
                write_val(w, s);
            }
        }
        FaslVal::Package(name) => {
            w.u8(18);
            w.str(name);
        }
        FaslVal::List(items, tail) => {
            w.u8(19);
            w.u32(items.len() as u32);
            for it in items {
                write_val(w, it);
            }
            write_val(w, tail);
        }
        FaslVal::ClassRef(sym_idx) => {
            w.u8(20);
            w.u32(*sym_idx);
        }
        FaslVal::LoadFormRef(lf_id) => {
            w.u8(21);
            w.u32(*lf_id);
        }
    }
}

fn read_val(r: &mut BinR<'_>) -> Result<FaslVal, String> {
    Ok(match r.u8()? {
        0 => FaslVal::Nil,
        1 => FaslVal::T,
        2 => FaslVal::Unbound,
        3 => FaslVal::Fixnum(r.i64()?),
        4 => FaslVal::Char(r.u32()?),
        5 => FaslVal::F32(r.u32()?),
        6 => FaslVal::F64(r.u64()?),
        7 => FaslVal::Symbol(r.u32()?),
        8 => FaslVal::Str(r.str()?),
        9 => {
            let a = read_val(r)?;
            let b = read_val(r)?;
            FaslVal::Cons(Box::new(a), Box::new(b))
        }
        10 => {
            let n = r.u32()? as usize;
            let mut items = Vec::with_capacity(n);
            for _ in 0..n {
                items.push(read_val(r)?);
            }
            FaslVal::Vector(items)
        }
        11 => FaslVal::BigInt(r.str()?),
        12 => {
            let n = r.u32()? as usize;
            let mut bits = Vec::with_capacity(n);
            for _ in 0..n {
                bits.push(r.u8()?);
            }
            FaslVal::BitVector(bits)
        }
        13 => {
            let ns = r.str()?;
            let ds = r.str()?;
            FaslVal::Ratio(ns, ds)
        }
        14 => {
            let re = read_val(r)?;
            let im = read_val(r)?;
            FaslVal::Complex(Box::new(re), Box::new(im))
        }
        15 => {
            let n = r.u32()? as usize;
            let mut vals = Vec::with_capacity(n);
            for _ in 0..n {
                vals.push(r.u64()?);
            }
            FaslVal::F64Vector(vals)
        }
        16 => {
            let n = r.u32()? as usize;
            let mut vals = Vec::with_capacity(n);
            for _ in 0..n {
                vals.push(r.u32()? as i32);
            }
            FaslVal::I32Vector(vals)
        }
        17 => {
            let logical = r.bool()?;
            let s0 = read_val(r)?;
            let s1 = read_val(r)?;
            let s2 = read_val(r)?;
            let s3 = read_val(r)?;
            let s4 = read_val(r)?;
            let s5 = read_val(r)?;
            FaslVal::Pathname(logical, Box::new([s0, s1, s2, s3, s4, s5]))
        }
        18 => FaslVal::Package(r.str()?),
        19 => {
            let n = r.u32()? as usize;
            let mut items = Vec::with_capacity(n);
            for _ in 0..n {
                items.push(read_val(r)?);
            }
            let tail = read_val(r)?;
            FaslVal::List(items, Box::new(tail))
        }
        20 => FaslVal::ClassRef(r.u32()?),
        21 => FaslVal::LoadFormRef(r.u32()?),
        t => return Err(format!("Unknown FaslVal tag {t}")),
    })
}

fn write_ll(w: &mut BinW, ll: &FaslLambdaList) {
    w.opt_u32(ll.whole);
    w.opt_u32(ll.environment);
    w.u32(ll.required.len() as u32);
    for p in &ll.required {
        write_pat(w, p);
    }
    w.u32(ll.optional.len() as u32);
    for o in &ll.optional {
        write_pat(w, &o.pattern);
        write_val(w, &o.default);
        w.opt_u32(o.supplied_p);
    }
    match &ll.rest {
        None => w.u8(0),
        Some(p) => {
            w.u8(1);
            write_pat(w, p);
        }
    }
    w.u32(ll.keys.len() as u32);
    for k in &ll.keys {
        w.u32(k.keyword);
        write_pat(w, &k.pattern);
        write_val(w, &k.default);
        w.opt_u32(k.supplied_p);
    }
    w.bool(ll.has_keys);
    w.bool(ll.allow_other_keys);
    w.u32(ll.aux.len() as u32);
    for (s, v) in &ll.aux {
        w.u32(*s);
        write_val(w, v);
    }
}

fn write_pat(w: &mut BinW, p: &FaslParamPattern) {
    match p {
        FaslParamPattern::Sym(s) => {
            w.u8(0);
            w.u32(*s);
        }
        FaslParamPattern::Destructure(ll) => {
            w.u8(1);
            write_ll(w, ll);
        }
    }
}

fn read_ll(r: &mut BinR<'_>) -> Result<FaslLambdaList, String> {
    let whole = r.opt_u32()?;
    let environment = r.opt_u32()?;
    let req_n = r.u32()? as usize;
    let mut required = Vec::with_capacity(req_n);
    for _ in 0..req_n {
        required.push(read_pat(r)?);
    }
    let opt_n = r.u32()? as usize;
    let mut optional = Vec::with_capacity(opt_n);
    for _ in 0..opt_n {
        optional.push(FaslOptionalParam {
            pattern: read_pat(r)?,
            default: read_val(r)?,
            supplied_p: r.opt_u32()?,
        });
    }
    let rest = if r.u8()? == 0 {
        None
    } else {
        Some(read_pat(r)?)
    };
    let key_n = r.u32()? as usize;
    let mut keys = Vec::with_capacity(key_n);
    for _ in 0..key_n {
        keys.push(FaslKeyParam {
            keyword: r.u32()?,
            pattern: read_pat(r)?,
            default: read_val(r)?,
            supplied_p: r.opt_u32()?,
        });
    }
    let has_keys = r.bool()?;
    let allow_other_keys = r.bool()?;
    let aux_n = r.u32()? as usize;
    let mut aux = Vec::with_capacity(aux_n);
    for _ in 0..aux_n {
        aux.push((r.u32()?, read_val(r)?));
    }
    Ok(FaslLambdaList {
        whole,
        environment,
        required,
        optional,
        rest,
        keys,
        has_keys,
        allow_other_keys,
        aux,
    })
}

fn read_pat(r: &mut BinR<'_>) -> Result<FaslParamPattern, String> {
    match r.u8()? {
        0 => Ok(FaslParamPattern::Sym(r.u32()?)),
        1 => Ok(FaslParamPattern::Destructure(Box::new(read_ll(r)?))),
        t => Err(format!("Unknown ParamPattern tag {t}")),
    }
}

fn write_op(w: &mut BinW, op: &FaslOp) {
    match *op {
        FaslOp::Const(i) => {
            w.u8(0);
            w.u32(i);
        }
        FaslOp::Nil => w.u8(1),
        FaslOp::True => w.u8(2),
        FaslOp::Dup => w.u8(3),
        FaslOp::Pop => w.u8(4),
        FaslOp::GetLocal(s) => {
            w.u8(5);
            w.u16(s);
        }
        FaslOp::SetLocal(s) => {
            w.u8(6);
            w.u16(s);
        }
        FaslOp::BoxLocal(s) => {
            w.u8(7);
            w.u16(s);
        }
        FaslOp::GetCellLocal(s) => {
            w.u8(8);
            w.u16(s);
        }
        FaslOp::SetCellLocal(s) => {
            w.u8(9);
            w.u16(s);
        }
        FaslOp::GetUpval(u) => {
            w.u8(10);
            w.u16(u);
        }
        FaslOp::SetUpval(u) => {
            w.u8(11);
            w.u16(u);
        }
        FaslOp::GetGlobal(s) => {
            w.u8(12);
            w.u32(s);
        }
        FaslOp::SetGlobal(s) => {
            w.u8(13);
            w.u32(s);
        }
        FaslOp::GetGlobalFn(s) => {
            w.u8(14);
            w.u32(s);
        }
        FaslOp::MakeClosure(i) => {
            w.u8(15);
            w.u32(i);
        }
        FaslOp::Jump(t) => {
            w.u8(16);
            w.u32(t);
        }
        FaslOp::JumpIfNil(t) => {
            w.u8(17);
            w.u32(t);
        }
        FaslOp::JumpIfTruthy(t) => {
            w.u8(18);
            w.u32(t);
        }
        FaslOp::JumpIfBound { slot, target } => {
            w.u8(19);
            w.u16(slot);
            w.u32(target);
        }
        FaslOp::Add2 => w.u8(20),
        FaslOp::Sub2 => w.u8(21),
        FaslOp::Mul2 => w.u8(22),
        FaslOp::Div2 => w.u8(23),
        FaslOp::NumEq2 => w.u8(24),
        FaslOp::Lt2 => w.u8(25),
        FaslOp::Gt2 => w.u8(26),
        FaslOp::Le2 => w.u8(27),
        FaslOp::Ge2 => w.u8(28),
        FaslOp::Eq2 => w.u8(29),
        FaslOp::Eql2 => w.u8(30),
        FaslOp::Not => w.u8(31),
        FaslOp::Cons => w.u8(32),
        FaslOp::Car => w.u8(33),
        FaslOp::Cdr => w.u8(34),
        FaslOp::Cadr => w.u8(35),
        FaslOp::Caddr => w.u8(36),
        FaslOp::Consp => w.u8(37),
        FaslOp::Listp => w.u8(38),
        FaslOp::Schar => w.u8(39),
        FaslOp::CharCode => w.u8(40),
        FaslOp::CodeChar => w.u8(41),
        FaslOp::CharEq2 => w.u8(42),
        FaslOp::StrEq2 => w.u8(43),
        FaslOp::Ash => w.u8(44),
        FaslOp::Logand2 => w.u8(45),
        FaslOp::Logior2 => w.u8(46),
        FaslOp::Logxor2 => w.u8(47),
        FaslOp::Logbitp => w.u8(48),
        FaslOp::Mod2 => w.u8(49),
        FaslOp::Rem2 => w.u8(50),
        FaslOp::Truncate2 => w.u8(51),
        FaslOp::Floor2 => w.u8(52),
        FaslOp::Abs => w.u8(53),
        FaslOp::Atom => w.u8(54),
        FaslOp::Symbolp => w.u8(55),
        FaslOp::Integerp => w.u8(56),
        FaslOp::Zerop => w.u8(57),
        FaslOp::Minusp => w.u8(58),
        FaslOp::Plusp => w.u8(59),
        FaslOp::ClearMV => w.u8(60),
        FaslOp::BindMultipleValues(n) => {
            w.u8(61);
            w.u16(n);
        }
        FaslOp::CallGlobal { sym, argc } => {
            w.u8(62);
            w.u32(sym);
            w.u8(argc);
        }
        FaslOp::CallIndirect(a) => {
            w.u8(63);
            w.u8(a);
        }
        FaslOp::CallSelf(a) => {
            w.u8(64);
            w.u8(a);
        }
        FaslOp::RaiseTypeError => w.u8(65),
        FaslOp::Return => w.u8(66),
        FaslOp::TrimLocals(k) => {
            w.u8(67);
            w.u16(k);
        }
        FaslOp::Truncate(k) => {
            w.u8(68);
            w.u16(k);
        }
        FaslOp::TailCallSelf(a) => {
            w.u8(69);
            w.u8(a);
        }
        FaslOp::PopSetLocal(s) => {
            w.u8(70);
            w.u16(s);
        }
        FaslOp::AddLocalLocal { lhs, rhs } => {
            w.u8(71);
            w.u16(lhs);
            w.u16(rhs);
        }
        FaslOp::SubLocalLocal { lhs, rhs } => {
            w.u8(72);
            w.u16(lhs);
            w.u16(rhs);
        }
        FaslOp::AddLocalConst { slot, const_idx } => {
            w.u8(73);
            w.u16(slot);
            w.u32(const_idx);
        }
        FaslOp::SubLocalConst { slot, const_idx } => {
            w.u8(74);
            w.u16(slot);
            w.u32(const_idx);
        }
        FaslOp::AddAssignLocal { dst, rhs } => {
            w.u8(75);
            w.u16(dst);
            w.u16(rhs);
        }
        FaslOp::AddConstAssignLocal { dst, const_idx } => {
            w.u8(76);
            w.u16(dst);
            w.u32(const_idx);
        }
        FaslOp::SubConstAssignLocal { dst, const_idx } => {
            w.u8(77);
            w.u16(dst);
            w.u32(const_idx);
        }
        FaslOp::JumpIfNotLeLocal { lhs, rhs, target } => {
            w.u8(78);
            w.u16(lhs);
            w.u16(rhs);
            w.u32(target);
        }
        FaslOp::JumpIfNotLtLocal { lhs, rhs, target } => {
            w.u8(79);
            w.u16(lhs);
            w.u16(rhs);
            w.u32(target);
        }
        FaslOp::JumpIfNotGeLocal { lhs, rhs, target } => {
            w.u8(80);
            w.u16(lhs);
            w.u16(rhs);
            w.u32(target);
        }
        FaslOp::JumpIfNotGtLocal { lhs, rhs, target } => {
            w.u8(81);
            w.u16(lhs);
            w.u16(rhs);
            w.u32(target);
        }
        FaslOp::JumpIfNotLeLocalConst {
            lhs,
            const_idx,
            target,
        } => {
            w.u8(82);
            w.u16(lhs);
            w.u32(const_idx);
            w.u32(target);
        }
        FaslOp::JumpIfNotLtLocalConst {
            lhs,
            const_idx,
            target,
        } => {
            w.u8(83);
            w.u16(lhs);
            w.u32(const_idx);
            w.u32(target);
        }
        FaslOp::JumpIfNotGeLocalConst {
            lhs,
            const_idx,
            target,
        } => {
            w.u8(84);
            w.u16(lhs);
            w.u32(const_idx);
            w.u32(target);
        }
        FaslOp::JumpIfNotGtLocalConst {
            lhs,
            const_idx,
            target,
        } => {
            w.u8(85);
            w.u16(lhs);
            w.u32(const_idx);
            w.u32(target);
        }
        FaslOp::Aref => w.u8(86),
        FaslOp::Nth => w.u8(87),
        FaslOp::Assoc => w.u8(88),
        FaslOp::RassocEqP => w.u8(89),
        FaslOp::Member2 => w.u8(90),
        FaslOp::Max2 => w.u8(91),
        FaslOp::Min2 => w.u8(92),
        FaslOp::Last1 => w.u8(93),
        FaslOp::Length => w.u8(94),
        FaslOp::SetCar => w.u8(95),
        FaslOp::SetCdr => w.u8(96),
        FaslOp::SetElem(k) => {
            w.u8(97);
            w.u8(k);
        }
        FaslOp::SetGethash => w.u8(98),
        FaslOp::SlotSet(s) => {
            w.u8(99);
            w.u32(s);
        }
        FaslOp::InstanceSlotGet(i) => {
            w.u8(100);
            w.u16(i);
        }
        FaslOp::InstanceSlotSet {
            cid,
            slot_idx,
            slot_sym,
        } => {
            w.u8(101);
            w.u32(cid);
            w.u16(slot_idx);
            w.u32(slot_sym);
        }
        FaslOp::InstanceOfP(c) => {
            w.u8(102);
            w.u32(c);
        }
        FaslOp::CallSetfFn { sym, argc } => {
            w.u8(103);
            w.u32(sym);
            w.u8(argc);
        }
        FaslOp::CollectMV => w.u8(104),
        FaslOp::NthValueConst(i) => {
            w.u8(105);
            w.u16(i);
        }
        FaslOp::TypepConst(c) => {
            w.u8(106);
            w.u32(c);
        }
        FaslOp::AssertFail(c) => {
            w.u8(107);
            w.u32(c);
        }
        FaslOp::SignalCondition(a) => {
            w.u8(108);
            w.u8(a);
        }
        FaslOp::BindDynamic(s) => {
            w.u8(109);
            w.u32(s);
        }
        FaslOp::UnbindDynamic(n) => {
            w.u8(110);
            w.u16(n);
        }
        FaslOp::ReturnFromNonLocal(s) => {
            w.u8(111);
            w.u32(s);
        }
        FaslOp::GetSetfFn(s) => {
            w.u8(112);
            w.u32(s);
        }
        FaslOp::PushMV => w.u8(113),
        FaslOp::PopMV => w.u8(114),
        FaslOp::ApplyCollectedMV(n) => {
            w.u8(115);
            w.u8(n);
        }
        FaslOp::SetSlotDynamic => w.u8(116),
        FaslOp::SetSubseq(h) => {
            w.u8(117);
            w.bool(h);
        }
        FaslOp::SetFillPointer => w.u8(118),
        FaslOp::FillPointer => w.u8(119),
        FaslOp::VectorPush2 => w.u8(120),
        FaslOp::VectorPushExtend(h) => {
            w.u8(121);
            w.bool(h);
        }
        FaslOp::Gethash(h) => {
            w.u8(122);
            w.bool(h);
        }
        FaslOp::Values(n) => {
            w.u8(123);
            w.u8(n);
        }
        FaslOp::ConcatStr(n) => {
            w.u8(124);
            w.u8(n);
        }
        FaslOp::Subseq(h) => {
            w.u8(125);
            w.bool(h);
        }
        FaslOp::Nreverse => w.u8(126),
        FaslOp::Reverse => w.u8(127),
        FaslOp::CopyList => w.u8(128),
        FaslOp::CharCase { up } => {
            w.u8(129);
            w.bool(up);
        }
        FaslOp::CharPred(p) => {
            w.u8(132);
            w.u8(p);
        }
        FaslOp::Position2 => w.u8(130),
        FaslOp::SetSymbolValue => w.u8(131),
    }
}

fn read_op(r: &mut BinR<'_>) -> Result<FaslOp, String> {
    Ok(match r.u8()? {
        0 => FaslOp::Const(r.u32()?),
        1 => FaslOp::Nil,
        2 => FaslOp::True,
        3 => FaslOp::Dup,
        4 => FaslOp::Pop,
        5 => FaslOp::GetLocal(r.u16()?),
        6 => FaslOp::SetLocal(r.u16()?),
        7 => FaslOp::BoxLocal(r.u16()?),
        8 => FaslOp::GetCellLocal(r.u16()?),
        9 => FaslOp::SetCellLocal(r.u16()?),
        10 => FaslOp::GetUpval(r.u16()?),
        11 => FaslOp::SetUpval(r.u16()?),
        12 => FaslOp::GetGlobal(r.u32()?),
        13 => FaslOp::SetGlobal(r.u32()?),
        14 => FaslOp::GetGlobalFn(r.u32()?),
        15 => FaslOp::MakeClosure(r.u32()?),
        16 => FaslOp::Jump(r.u32()?),
        17 => FaslOp::JumpIfNil(r.u32()?),
        18 => FaslOp::JumpIfTruthy(r.u32()?),
        19 => FaslOp::JumpIfBound {
            slot: r.u16()?,
            target: r.u32()?,
        },
        20 => FaslOp::Add2,
        21 => FaslOp::Sub2,
        22 => FaslOp::Mul2,
        23 => FaslOp::Div2,
        24 => FaslOp::NumEq2,
        25 => FaslOp::Lt2,
        26 => FaslOp::Gt2,
        27 => FaslOp::Le2,
        28 => FaslOp::Ge2,
        29 => FaslOp::Eq2,
        30 => FaslOp::Eql2,
        31 => FaslOp::Not,
        32 => FaslOp::Cons,
        33 => FaslOp::Car,
        34 => FaslOp::Cdr,
        35 => FaslOp::Cadr,
        36 => FaslOp::Caddr,
        37 => FaslOp::Consp,
        38 => FaslOp::Listp,
        39 => FaslOp::Schar,
        40 => FaslOp::CharCode,
        41 => FaslOp::CodeChar,
        42 => FaslOp::CharEq2,
        43 => FaslOp::StrEq2,
        44 => FaslOp::Ash,
        45 => FaslOp::Logand2,
        46 => FaslOp::Logior2,
        47 => FaslOp::Logxor2,
        48 => FaslOp::Logbitp,
        49 => FaslOp::Mod2,
        50 => FaslOp::Rem2,
        51 => FaslOp::Truncate2,
        52 => FaslOp::Floor2,
        53 => FaslOp::Abs,
        54 => FaslOp::Atom,
        55 => FaslOp::Symbolp,
        56 => FaslOp::Integerp,
        57 => FaslOp::Zerop,
        58 => FaslOp::Minusp,
        59 => FaslOp::Plusp,
        60 => FaslOp::ClearMV,
        61 => FaslOp::BindMultipleValues(r.u16()?),
        62 => FaslOp::CallGlobal {
            sym: r.u32()?,
            argc: r.u8()?,
        },
        63 => FaslOp::CallIndirect(r.u8()?),
        64 => FaslOp::CallSelf(r.u8()?),
        65 => FaslOp::RaiseTypeError,
        66 => FaslOp::Return,
        67 => FaslOp::TrimLocals(r.u16()?),
        68 => FaslOp::Truncate(r.u16()?),
        69 => FaslOp::TailCallSelf(r.u8()?),
        70 => FaslOp::PopSetLocal(r.u16()?),
        71 => FaslOp::AddLocalLocal {
            lhs: r.u16()?,
            rhs: r.u16()?,
        },
        72 => FaslOp::SubLocalLocal {
            lhs: r.u16()?,
            rhs: r.u16()?,
        },
        73 => FaslOp::AddLocalConst {
            slot: r.u16()?,
            const_idx: r.u32()?,
        },
        74 => FaslOp::SubLocalConst {
            slot: r.u16()?,
            const_idx: r.u32()?,
        },
        75 => FaslOp::AddAssignLocal {
            dst: r.u16()?,
            rhs: r.u16()?,
        },
        76 => FaslOp::AddConstAssignLocal {
            dst: r.u16()?,
            const_idx: r.u32()?,
        },
        77 => FaslOp::SubConstAssignLocal {
            dst: r.u16()?,
            const_idx: r.u32()?,
        },
        78 => FaslOp::JumpIfNotLeLocal {
            lhs: r.u16()?,
            rhs: r.u16()?,
            target: r.u32()?,
        },
        79 => FaslOp::JumpIfNotLtLocal {
            lhs: r.u16()?,
            rhs: r.u16()?,
            target: r.u32()?,
        },
        80 => FaslOp::JumpIfNotGeLocal {
            lhs: r.u16()?,
            rhs: r.u16()?,
            target: r.u32()?,
        },
        81 => FaslOp::JumpIfNotGtLocal {
            lhs: r.u16()?,
            rhs: r.u16()?,
            target: r.u32()?,
        },
        82 => FaslOp::JumpIfNotLeLocalConst {
            lhs: r.u16()?,
            const_idx: r.u32()?,
            target: r.u32()?,
        },
        83 => FaslOp::JumpIfNotLtLocalConst {
            lhs: r.u16()?,
            const_idx: r.u32()?,
            target: r.u32()?,
        },
        84 => FaslOp::JumpIfNotGeLocalConst {
            lhs: r.u16()?,
            const_idx: r.u32()?,
            target: r.u32()?,
        },
        85 => FaslOp::JumpIfNotGtLocalConst {
            lhs: r.u16()?,
            const_idx: r.u32()?,
            target: r.u32()?,
        },
        86 => FaslOp::Aref,
        87 => FaslOp::Nth,
        88 => FaslOp::Assoc,
        89 => FaslOp::RassocEqP,
        90 => FaslOp::Member2,
        91 => FaslOp::Max2,
        92 => FaslOp::Min2,
        93 => FaslOp::Last1,
        94 => FaslOp::Length,
        95 => FaslOp::SetCar,
        96 => FaslOp::SetCdr,
        97 => FaslOp::SetElem(r.u8()?),
        98 => FaslOp::SetGethash,
        99 => FaslOp::SlotSet(r.u32()?),
        100 => FaslOp::InstanceSlotGet(r.u16()?),
        101 => FaslOp::InstanceSlotSet {
            cid: r.u32()?,
            slot_idx: r.u16()?,
            slot_sym: r.u32()?,
        },
        102 => FaslOp::InstanceOfP(r.u32()?),
        103 => FaslOp::CallSetfFn {
            sym: r.u32()?,
            argc: r.u8()?,
        },
        104 => FaslOp::CollectMV,
        105 => FaslOp::NthValueConst(r.u16()?),
        106 => FaslOp::TypepConst(r.u32()?),
        107 => FaslOp::AssertFail(r.u32()?),
        108 => FaslOp::SignalCondition(r.u8()?),
        109 => FaslOp::BindDynamic(r.u32()?),
        110 => FaslOp::UnbindDynamic(r.u16()?),
        111 => FaslOp::ReturnFromNonLocal(r.u32()?),
        112 => FaslOp::GetSetfFn(r.u32()?),
        113 => FaslOp::PushMV,
        114 => FaslOp::PopMV,
        115 => FaslOp::ApplyCollectedMV(r.u8()?),
        116 => FaslOp::SetSlotDynamic,
        117 => FaslOp::SetSubseq(r.bool()?),
        118 => FaslOp::SetFillPointer,
        119 => FaslOp::FillPointer,
        120 => FaslOp::VectorPush2,
        121 => FaslOp::VectorPushExtend(r.bool()?),
        122 => FaslOp::Gethash(r.bool()?),
        123 => FaslOp::Values(r.u8()?),
        124 => FaslOp::ConcatStr(r.u8()?),
        125 => FaslOp::Subseq(r.bool()?),
        126 => FaslOp::Nreverse,
        127 => FaslOp::Reverse,
        128 => FaslOp::CopyList,
        129 => FaslOp::CharCase { up: r.bool()? },
        130 => FaslOp::Position2,
        131 => FaslOp::SetSymbolValue,
        132 => FaslOp::CharPred(r.u8()?),
        t => return Err(format!("Unknown FaslOp tag {t}")),
    })
}

fn write_chunk(w: &mut BinW, c: &FaslChunk) {
    w.opt_u32(c.name);
    w.u16(c.arity);
    w.bool(c.allow_self_call);
    match &c.param_spec {
        None => w.u8(0),
        Some(ps) => {
            w.u8(1);
            w.u16(ps.min_arity);
            w.opt_u16(ps.max_arity);
            w.u32(ps.opt_supplied_p.len() as u32);
            for &b in &ps.opt_supplied_p {
                w.bool(b);
            }
            w.bool(ps.has_rest);
            w.bool(ps.has_keys);
            w.bool(ps.allow_other_keys);
            w.u32(ps.keys.len() as u32);
            for &k in &ps.keys {
                w.u32(k);
            }
            w.u32(ps.key_supplied_p.len() as u32);
            for &b in &ps.key_supplied_p {
                w.bool(b);
            }
            w.u16(ps.total_param_slots);
        }
    }
    w.bool(c.has_prologue_box);
    w.bool(c.has_dyn_prologue);
    w.bool(c.safety_zero);
    w.u32(c.child_chunks.len() as u32);
    for ch in &c.child_chunks {
        write_chunk(w, ch);
    }
    w.u32(c.closure_protos.len() as u32);
    for cp in &c.closure_protos {
        w.opt_u32(cp.name);
        write_ll(w, &cp.params);
        w.u32(cp.chunk_idx);
        w.u32(cp.captures.len() as u32);
        for cap in &cp.captures {
            match *cap {
                CaptureSrc::LocalCell(s) => {
                    w.u8(0);
                    w.u16(s);
                }
                CaptureSrc::OuterUpval(u) => {
                    w.u8(1);
                    w.u16(u);
                }
            }
        }
    }
    w.u32(c.block_exits.len() as u32);
    for be in &c.block_exits {
        w.u32(be.sym);
        w.u32(be.start_pc);
        w.u32(be.end_pc);
        w.u32(be.exit_pc);
        w.u16(be.stack_depth);
        w.u16(be.dyn_depth);
    }
    w.u32(c.code.len() as u32);
    for op in &c.code {
        write_op(w, op);
    }
    w.u32(c.consts.len() as u32);
    for val in &c.consts {
        write_val(w, val);
    }
    w.bool(c.has_loop);
    w.bool(c.uses_cnm);
}

fn read_chunk(r: &mut BinR<'_>) -> Result<FaslChunk, String> {
    let name = r.opt_u32()?;
    let arity = r.u16()?;
    let allow_self_call = r.bool()?;
    let param_spec = if r.u8()? == 0 {
        None
    } else {
        let min_arity = r.u16()?;
        let max_arity = r.opt_u16()?;
        let opt_n = r.u32()? as usize;
        let mut opt_supplied_p = Vec::with_capacity(opt_n);
        for _ in 0..opt_n {
            opt_supplied_p.push(r.bool()?);
        }
        let has_rest = r.bool()?;
        let has_keys = r.bool()?;
        let allow_other_keys = r.bool()?;
        let keys_n = r.u32()? as usize;
        let mut keys = Vec::with_capacity(keys_n);
        for _ in 0..keys_n {
            keys.push(r.u32()?);
        }
        let ks_n = r.u32()? as usize;
        let mut key_supplied_p = Vec::with_capacity(ks_n);
        for _ in 0..ks_n {
            key_supplied_p.push(r.bool()?);
        }
        let total_param_slots = r.u16()?;
        Some(FaslParamSpec {
            min_arity,
            max_arity,
            opt_supplied_p,
            has_rest,
            has_keys,
            allow_other_keys,
            keys,
            key_supplied_p,
            total_param_slots,
        })
    };
    let has_prologue_box = r.bool()?;
    let has_dyn_prologue = r.bool()?;
    let safety_zero = r.bool()?;
    let ch_n = r.u32()? as usize;
    let mut child_chunks = Vec::with_capacity(ch_n);
    for _ in 0..ch_n {
        child_chunks.push(read_chunk(r)?);
    }
    let cp_n = r.u32()? as usize;
    let mut closure_protos = Vec::with_capacity(cp_n);
    for _ in 0..cp_n {
        let cp_name = r.opt_u32()?;
        let params = read_ll(r)?;
        let chunk_idx = r.u32()?;
        let cap_n = r.u32()? as usize;
        let mut captures = Vec::with_capacity(cap_n);
        for _ in 0..cap_n {
            captures.push(match r.u8()? {
                0 => CaptureSrc::LocalCell(r.u16()?),
                1 => CaptureSrc::OuterUpval(r.u16()?),
                t => return Err(format!("Unknown CaptureSrc tag {t}")),
            });
        }
        closure_protos.push(FaslClosureProto {
            name: cp_name,
            params,
            chunk_idx,
            captures,
        });
    }
    let be_n = r.u32()? as usize;
    let mut block_exits = Vec::with_capacity(be_n);
    for _ in 0..be_n {
        block_exits.push(FaslBlockExit {
            sym: r.u32()?,
            start_pc: r.u32()?,
            end_pc: r.u32()?,
            exit_pc: r.u32()?,
            stack_depth: r.u16()?,
            dyn_depth: r.u16()?,
        });
    }
    let code_n = r.u32()? as usize;
    let mut code = Vec::with_capacity(code_n);
    for _ in 0..code_n {
        code.push(read_op(r)?);
    }
    let consts_n = r.u32()? as usize;
    let mut consts = Vec::with_capacity(consts_n);
    for _ in 0..consts_n {
        consts.push(read_val(r)?);
    }
    let has_loop = r.bool()?;
    let uses_cnm = r.bool()?;
    Ok(FaslChunk {
        name,
        arity,
        allow_self_call,
        param_spec,
        has_prologue_box,
        has_dyn_prologue,
        safety_zero,
        closure_protos,
        child_chunks,
        block_exits,
        code,
        consts,
        has_loop,
        uses_cnm,
    })
}

/// Compute default `.fasl` output path for a `.lisp` source path.
pub fn default_fasl_pathname(input: &Path) -> PathBuf {
    let mut out = input.to_path_buf();
    out.set_extension("fasl");
    out
}

fn collect_static_warnings(
    vm: &Vm,
    bc_idx: u32,
    seen: &mut Vec<u32>,
    undef: &mut Vec<SymbolId>,
    arity_warns: &mut Vec<String>,
) {
    if seen.contains(&bc_idx) {
        return;
    }
    seen.push(bc_idx);
    let Some(chunk) = vm.bytecode_chunks.get(bc_idx as usize) else {
        return;
    };
    let ops = chunk.code.clone();
    let type_errs = chunk
        .static_type_errors
        .as_deref()
        .cloned()
        .unwrap_or_default();
    let protos: Vec<u32> = chunk.closure_protos.iter().map(|p| p.bc_idx).collect();
    for msg in type_errs {
        if !arity_warns.contains(&msg) {
            arity_warns.push(msg);
        }
    }
    for op in ops {
        if let Op::CallGlobal { sym, argc } = op {
            let fn_val = vm.heap.symbols.get(sym).function;
            if fn_val == Value::UNBOUND {
                if !undef.contains(&sym) {
                    undef.push(sym);
                }
            } else if let Some((tag, idx)) = fn_val.as_function() {
                let range: Option<(usize, Option<usize>)> = match tag {
                    2 => vm.bytecode_chunks.get(idx as usize).map(|c| {
                        if let Some(ps) = c.param_spec.as_ref() {
                            (ps.min_arity as usize, ps.max_arity.map(usize::from))
                        } else {
                            let arity = c.arity as usize;
                            (arity, Some(arity))
                        }
                    }),
                    0 => vm.closures.get(idx as usize).map(|cl| {
                        let min = cl.params.required.len();
                        let max = if cl.params.rest.is_some() || cl.params.has_keys {
                            None
                        } else {
                            Some(min + cl.params.optional.len())
                        };
                        (min, max)
                    }),
                    _ => None,
                };
                if let Some((min, max_opt)) = range {
                    let got = argc as usize;
                    let bad = got < min || max_opt.is_some_and(|max| got > max);
                    if bad {
                        let name = vm.heap.symbols.name(sym);
                        let msg = match max_opt {
                            Some(max) if min == max => {
                                format!("Arity mismatch calling {name}: expected {min} args, got {got}")
                            }
                            Some(max) => {
                                format!("Arity mismatch calling {name}: expected {min}..{max} args, got {got}")
                            }
                            None => {
                                format!("Arity mismatch calling {name}: expected at least {min} args, got {got}")
                            }
                        };
                        if !arity_warns.contains(&msg) {
                            arity_warns.push(msg);
                        }
                    }
                }
            }
        }
    }
    for child_bc in protos {
        collect_static_warnings(vm, child_bc, seen, undef, arity_warns);
    }
}

fn compile_fasl_form(
    vm: &mut Vm,
    form: Value,
    interner: &mut SymInterner,
    records: &mut Vec<FaslRecord>,
    compiled_bcs: &mut Vec<u32>,
    saved_fns: &mut Vec<(SymbolId, Value)>,
    saved_setf_fns: &mut Vec<(SymbolId, Option<Value>)>,
) -> Result<(), ControlSignal> {
    if let Ok(items) = vm.heap.list_to_vec(form)
        && !items.is_empty()
        && let Some(head_raw) = items[0].as_symbol_raw()
    {
        let head_sym = SymbolId(head_raw);
        let head_name = vm.heap.symbols.name(head_sym).to_string();
        if vm.heap.symbols.get(head_sym).package == vm.heap.symbols.cl_pkg {
            match head_name.as_str() {
                "PROGN" => {
                    for &sub in &items[1..] {
                        compile_fasl_form(
                            vm,
                            sub,
                            interner,
                            records,
                            compiled_bcs,
                            saved_fns,
                            saved_setf_fns,
                        )?;
                    }
                    return Ok(());
                }
                "EVAL-WHEN" => {
                    let sits = items
                        .get(1)
                        .and_then(|s| vm.heap.list_to_vec(*s).ok())
                        .unwrap_or_default();
                    let mut compile_time = false;
                    let mut load_time = false;
                    for s in sits {
                        if let Some(sr) = s.as_symbol_raw() {
                            match vm.heap.symbols.name(SymbolId(sr)) {
                                "COMPILE-TOPLEVEL" | "COMPILE" => compile_time = true,
                                "LOAD-TOPLEVEL" | "LOAD" => load_time = true,
                                _ => {}
                            }
                        }
                    }
                    if compile_time {
                        for &sub in &items[2..] {
                            vm.eval_toplevel(sub)?;
                        }
                    }
                    if load_time {
                        for &sub in &items[2..] {
                            compile_fasl_form(
                                vm,
                                sub,
                                interner,
                                records,
                                compiled_bcs,
                                saved_fns,
                                saved_setf_fns,
                            )?;
                        }
                    }
                    return Ok(());
                }
                "DEFPACKAGE" | "IN-PACKAGE" | "DEFMACRO" | "DEFVAR" | "DEFPARAMETER"
                | "DEFCONSTANT" | "DEFSTRUCT" | "DEFCLASS" | "DEFGENERIC" | "DEFMETHOD"
                | "EXPORT" | "DECLAIM" | "DEFTYPE" | "DEFINE-SETF-EXPANDER"
                | "DEFSETF" | "DEFINE-MODIFY-MACRO" | "DEFINE-COMPILER-MACRO" => {
                    vm.eval_toplevel(form)?;
                    if let Ok(fv) = encode_val(vm, interner, form) {
                        records.push(FaslRecord::EvalForm(fv));
                    }
                    return Ok(());
                }
                "DEFUN" => {
                    let tail = vm.heap.cdr(form).unwrap_or(Value::NIL);
                    if let Ok(name_val) = vm.heap.car(tail) {
                        if let Some(nr) = name_val.as_symbol_raw() {
                            let sym = SymbolId(nr);
                            if !saved_fns.iter().any(|(s, _)| *s == sym) {
                                saved_fns.push((sym, vm.heap.symbols.get(sym).function));
                            }
                        } else if let Some(base_sym) = vm.parse_setf_fn_name(name_val)
                            && !saved_setf_fns.iter().any(|(s, _)| *s == base_sym)
                        {
                            saved_setf_fns
                                .push((base_sym, vm.setf_functions.get(&base_sym).copied()));
                        }
                    }
                    let mut macro_env = crate::LexicalEnv::new();
                    let res = vm.eval_defun(tail, &mut macro_env, form)?;
                    if let Some(fn_raw) = res.as_symbol_raw() {
                        let fn_sym = SymbolId(fn_raw);
                        if vm.compilation_unit_depth > 0 {
                            vm.compilation_unit_defined_fns.insert(fn_sym);
                        }
                        let fn_val = vm.heap.symbols.get(fn_sym).function;
                        let bc_opt = match fn_val.as_function() {
                            Some((2, bc_idx)) => Some(bc_idx),
                            Some((0, c_idx))
                                if vm.closures[c_idx as usize].upval_cells.is_empty() =>
                            {
                                vm.compile_closure_idx(c_idx as usize)
                                    .ok()
                                    .flatten()
                            }
                            _ => None,
                        };
                        if let Some(bc_idx) = bc_opt {
                            compiled_bcs.push(bc_idx);
                            let chunk = vm.bytecode_chunks[bc_idx as usize].clone();
                            if let Ok(fc) = encode_chunk(vm, interner, &chunk) {
                                records.push(FaslRecord::Defun {
                                    sym: interner.intern(vm, fn_sym),
                                    is_setf: false,
                                    chunk: fc,
                                });
                                return Ok(());
                            }
                        }
                    } else if let Some(base_sym) = vm.parse_setf_fn_name(res)
                        && let Some(&fn_val) = vm.setf_functions.get(&base_sym)
                    {
                        let bc_opt = match fn_val.as_function() {
                            Some((2, bc_idx)) => Some(bc_idx),
                            Some((0, c_idx))
                                if vm.closures[c_idx as usize].upval_cells.is_empty() =>
                            {
                                vm.compile_closure_idx(c_idx as usize)
                                    .ok()
                                    .flatten()
                            }
                            _ => None,
                        };
                        if let Some(bc_idx) = bc_opt {
                            compiled_bcs.push(bc_idx);
                            let chunk = vm.bytecode_chunks[bc_idx as usize].clone();
                            if let Ok(fc) = encode_chunk(vm, interner, &chunk) {
                                records.push(FaslRecord::Defun {
                                    sym: interner.intern(vm, base_sym),
                                    is_setf: true,
                                    chunk: fc,
                                });
                                return Ok(());
                            }
                        }
                    }
                    if let Ok(fv) = encode_val(vm, interner, form) {
                        records.push(FaslRecord::EvalForm(fv));
                    }
                    return Ok(());
                }
                _ => {}
            }
        }
    }

    if let Ok(chunk) = vm.compile_toplevel_form_pure(form) {
        let bc_idx = vm.bytecode_chunks.len() as u32;
        vm.bytecode_chunks.push(chunk.clone());
        compiled_bcs.push(bc_idx);
        if let Ok(fc) = encode_chunk(vm, interner, &chunk) {
            records.push(FaslRecord::EvalChunk(fc));
            return Ok(());
        }
    }
    let fv = encode_val(vm, interner, form)
        .map_err(|m| vm.make_error("SIMPLE-ERROR", &m, form))?;
    records.push(FaslRecord::EvalForm(fv));
    Ok(())
}

/// Compile `input_path` to a binary `.fasl` at `output_path` (or default `.fasl`).
/// Returns `(output_truename, warnings_p, failure_p)`.
pub fn compile_file_to_fasl(
    vm: &mut Vm,
    input_path: &Path,
    output_path: Option<&Path>,
) -> Result<(PathBuf, bool, bool), ControlSignal> {
    let src = std::fs::read_to_string(input_path).map_err(|e| {
        let p_val = vm.heap.alloc_str(&input_path.display().to_string());
        vm.make_error("FILE-ERROR", &e.to_string(), p_val)
    })?;
    let out_path = output_path.map_or_else(|| default_fasl_pathname(input_path), Path::to_path_buf);

    let saved_pkg_id = vm.current_package_id();
    vm.heap.symbols.current_pkg = saved_pkg_id;
    let prev_mode = vm.evaluator_mode();
    vm.set_evaluator_mode(EvaluatorMode::Compile);

    let cl_pkg = vm.heap.symbols.cl_pkg;
    let cf_path_sym = vm.heap.symbols.find_in(cl_pkg, "*COMPILE-FILE-PATHNAME*");
    let cf_true_sym = vm.heap.symbols.find_in(cl_pkg, "*COMPILE-FILE-TRUENAME*");
    let saved_cf_path = cf_path_sym.map(|s| vm.heap.symbols.get(s).value);
    let saved_cf_true = cf_true_sym.map(|s| vm.heap.symbols.get(s).value);
    let abs_input = std::fs::canonicalize(input_path).unwrap_or_else(|_| input_path.to_path_buf());
    let raw_cf_path = vm.parse_pathname_str(&input_path.display().to_string());
    let cf_path_val = vm.merge_pathnames_val(raw_cf_path, None, None).unwrap_or(raw_cf_path);
    let cf_true_val = vm.parse_pathname_str(&abs_input.display().to_string());
    if let Some(s) = cf_path_sym {
        vm.heap.symbols.get_mut(s).value = cf_path_val;
    }
    if let Some(s) = cf_true_sym {
        vm.heap.symbols.get_mut(s).value = cf_true_val;
    }

    let mut interner = SymInterner::new();
    let mut records = Vec::new();
    let mut compiled_bcs = Vec::new();
    let mut saved_fns: Vec<(SymbolId, Value)> = Vec::new();
    let mut saved_setf_fns: Vec<(SymbolId, Option<Value>)> = Vec::new();
    vm.compile_file_status = crate::CompileFileStatus::default();
    vm.fasl_load_form_ids.clear();

    let compile_res: Result<(), ControlSignal> = (|| {
        let processed = vm.preprocess_reader_macros(&src)?;
        vm.source_table
            .add_source(input_path.display().to_string(), processed.clone());
        let mut reader = vm.make_reader(&processed);
        while let Some(form) = vm.read_next_with_vm(&mut reader)? {
            collect_and_emit_load_forms(vm, form, &mut interner, &mut records)?;
            compile_fasl_form(
                vm,
                form,
                &mut interner,
                &mut records,
                &mut compiled_bcs,
                &mut saved_fns,
                &mut saved_setf_fns,
            )?;
        }
        Ok(())
    })();
    vm.fasl_load_form_ids.clear();

    let restore_fns = |vm: &mut Vm,
                       saved_fns: Vec<(SymbolId, Value)>,
                       saved_setf_fns: Vec<(SymbolId, Option<Value>)>| {
        for (sym, fn_val) in saved_fns {
            vm.heap.symbols.get_mut(sym).function = fn_val;
        }
        for (sym, fn_opt) in saved_setf_fns {
            match fn_opt {
                Some(v) => {
                    vm.setf_functions.insert(sym, v);
                }
                None => {
                    vm.setf_functions.remove(&sym);
                }
            }
        }
    };

    if let Err(sig) = compile_res {
        restore_fns(vm, saved_fns, saved_setf_fns);
        if let (Some(s), Some(v)) = (cf_path_sym, saved_cf_path) {
            vm.heap.symbols.get_mut(s).value = v;
        }
        if let (Some(s), Some(v)) = (cf_true_sym, saved_cf_true) {
            vm.heap.symbols.get_mut(s).value = v;
        }
        vm.heap.symbols.current_pkg = saved_pkg_id;
        if let Some(sp_sym) = vm.star_package_sym {
            let pkg_val = vm.package_value(saved_pkg_id);
            vm.heap.symbols.get_mut(sp_sym).value = pkg_val;
        }
        vm.set_evaluator_mode(prev_mode);
        let _ = sig;
        return Ok((out_path, true, true));
    }

    let mut warnings_p = vm.compile_file_status.warnings;
    let mut failure_p = vm.compile_file_status.failure;

    // Upfront static checks: undefined global calls and arity mismatches across compiled chunks.
    if vm.compilation_unit_depth == 0 {
        vm.compile_warnings.clear();
    }
    let mut seen = Vec::new();
    let mut undef = Vec::new();
    let mut arity_warns = Vec::new();
    for &bc_idx in &compiled_bcs {
        collect_static_warnings(vm, bc_idx, &mut seen, &mut undef, &mut arity_warns);
    }
    for sym in undef {
        warnings_p = true;
        if vm.compilation_unit_depth > 0 && !vm.deferred_undef_syms.contains(&sym) {
            vm.deferred_undef_syms.push(sym);
        }
        let msg = format!("Undefined function {}", vm.heap.symbols.name(sym));
        if !vm.compile_warnings.contains(&msg) {
            vm.compile_warnings.push(msg);
        }
    }
    for msg in arity_warns {
        warnings_p = true;
        failure_p = true;
        if !vm.compile_warnings.contains(&msg) {
            vm.compile_warnings.push(msg);
        }
    }

    restore_fns(vm, saved_fns, saved_setf_fns);
    if let (Some(s), Some(v)) = (cf_path_sym, saved_cf_path) {
        vm.heap.symbols.get_mut(s).value = v;
    }
    if let (Some(s), Some(v)) = (cf_true_sym, saved_cf_true) {
        vm.heap.symbols.get_mut(s).value = v;
    }
    vm.heap.symbols.current_pkg = saved_pkg_id;
    if let Some(sp_sym) = vm.star_package_sym {
        let pkg_val = vm.package_value(saved_pkg_id);
        vm.heap.symbols.get_mut(sp_sym).value = pkg_val;
    }
    vm.set_evaluator_mode(prev_mode);

    let mut w = BinW::new();
    w.buf.extend_from_slice(FASL_MAGIC);
    w.u32(FASL_VERSION);
    w.u32(interner.entries.len() as u32);
    for entry in &interner.entries {
        w.bool(entry.is_keyword);
        match &entry.pkg_name {
            None => w.u8(0),
            Some(pn) => {
                w.u8(1);
                w.str(pn);
            }
        }
        w.str(&entry.sym_name);
    }
    w.u32(records.len() as u32);
    for rec in &records {
        match rec {
            FaslRecord::Defun {
                sym,
                is_setf,
                chunk,
            } => {
                w.u8(0);
                w.u32(*sym);
                w.bool(*is_setf);
                write_chunk(&mut w, chunk);
            }
            FaslRecord::EvalChunk(chunk) => {
                w.u8(1);
                write_chunk(&mut w, chunk);
            }
            FaslRecord::EvalForm(val) => {
                w.u8(2);
                write_val(&mut w, val);
            }
            FaslRecord::LoadFormCreate(id, val) => {
                w.u8(3);
                w.u32(*id);
                write_val(&mut w, val);
            }
            FaslRecord::LoadFormInit(val) => {
                w.u8(4);
                write_val(&mut w, val);
            }
        }
    }

    if let Some(parent) = out_path.parent()
        && !parent.as_os_str().is_empty()
    {
        let _ = std::fs::create_dir_all(parent);
    }
    std::fs::write(&out_path, &w.buf).map_err(|e| {
        let p_val = vm.heap.alloc_str(&out_path.display().to_string());
        vm.make_error("FILE-ERROR", &e.to_string(), p_val)
    })?;
    let abs_out = std::fs::canonicalize(&out_path).unwrap_or(out_path);
    Ok((abs_out, warnings_p, failure_p))
}

/// Load a binary `RUCLFASL` byte slice into `vm`.
pub fn load_fasl_bytes(vm: &mut Vm, bytes: &[u8]) -> Result<(), ControlSignal> {
    if bytes.len() < 12 || &bytes[0..8] != FASL_MAGIC {
        return Err(vm.make_error("FILE-ERROR", "Invalid FASL magic header", Value::NIL));
    }
    let mut r = BinR::new(&bytes[8..]);
    let ver = r
        .u32()
        .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?;
    if ver != FASL_VERSION {
        return Err(vm.make_error(
            "FILE-ERROR",
            &format!("Unsupported FASL version {ver}"),
            Value::NIL,
        ));
    }
    let sym_n = r
        .u32()
        .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))? as usize;
    let mut syms = Vec::with_capacity(sym_n);
    for _ in 0..sym_n {
        let is_kw = r
            .bool()
            .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?;
        let pkg_name = if r
            .u8()
            .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?
            == 0
        {
            None
        } else {
            Some(
                r.str()
                    .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?,
            )
        };
        let sym_name = r
            .str()
            .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?;
        let sym_id = if is_kw {
            vm.heap.symbols.intern_in(vm.heap.symbols.keyword_pkg, &sym_name)
        } else if let Some(pn) = pkg_name {
            let pkg_id = vm
                .heap
                .symbols
                .find_package(&pn)
                .unwrap_or_else(|| vm.heap.symbols.make_package(&pn, &[], &[vm.heap.symbols.cl_pkg]));
            vm.heap.symbols.intern_in(pkg_id, &sym_name)
        } else {
            vm.heap
                .symbols
                .make_uninterned(&sym_name)
                .as_symbol_raw()
                .map(SymbolId)
                .ok_or_else(|| vm.make_error("FILE-ERROR", "Bad uninterned symbol", Value::NIL))?
        };
        syms.push(sym_id);
    }

    let rec_n = r
        .u32()
        .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))? as usize;
    for _ in 0..rec_n {
        let tag = r
            .u8()
            .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?;
        match tag {
            0 => {
                let sym_idx = r
                    .u32()
                    .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?;
                let is_setf = r
                    .bool()
                    .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?;
                let fc = read_chunk(&mut r)
                    .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?;
                let bc_idx = decode_chunk(vm, &syms, &fc)
                    .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?;
                let target_sym = syms[sym_idx as usize];
                let fn_val = Value::from_function(2, bc_idx);
                if is_setf {
                    vm.setf_functions.insert(target_sym, fn_val);
                } else {
                    vm.heap.symbols.get_mut(target_sym).function = fn_val;
                }
            }
            1 => {
                let fc = read_chunk(&mut r)
                    .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?;
                let bc_idx = decode_chunk(vm, &syms, &fc)
                    .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?;
                let _ = vm.exec_bytecode_idx(bc_idx, &[])?;
            }
            2 => {
                let fv = read_val(&mut r)
                    .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?;
                let form = decode_val(vm, &syms, &fv)
                    .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?;
                let _ = vm.eval_toplevel(form)?;
            }
            3 => {
                let id = r
                    .u32()
                    .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?;
                let fv = read_val(&mut r)
                    .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?;
                let form = decode_val(vm, &syms, &fv)
                    .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?;
                let val = vm.eval_toplevel(form)?;
                vm.fasl_load_form_vals.insert(id, val);
            }
            4 => {
                let fv = read_val(&mut r)
                    .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?;
                let form = decode_val(vm, &syms, &fv)
                    .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?;
                let _ = vm.eval_toplevel(form)?;
            }
            t => {
                return Err(vm.make_error(
                    "FILE-ERROR",
                    &format!("Unknown FASL record tag {t}"),
                    Value::NIL,
                ));
            }
        }
    }
    vm.fasl_load_form_vals.clear();
    Ok(())
}

fn is_fasl_load_form_instance(vm: &Vm, val: Value) -> bool {
    let Some((cid, _)) = val.as_instance() else {
        return false;
    };
    if cid == vm.package_class_id || vm.is_pathname_val(val) {
        return false;
    }
    if let Some(rcid) = vm.resolve_class_id(val)
        && let Some(meta) = vm.classes.get(rcid.0 as usize)
        && meta.class_object == val
    {
        return false;
    }
    true
}

type PendingLoadForm = (u32, Value, Value, Vec<u32>, Vec<u32>);

fn collect_literal_load_form_refs(
    vm: &mut Vm,
    val: Value,
    refs: &mut Vec<u32>,
    pending: &mut Vec<PendingLoadForm>,
    visited_vals: &mut std::collections::HashSet<u64>,
) -> Result<(), ControlSignal> {
    if (val.as_cons().is_some() || val.as_vector().is_some()) && !visited_vals.insert(val.0) {
        return Ok(());
    }
    let mut cur = val;
    while let Some(cid) = cur.as_cons() {
        let car = vm.heap.conses.car(cid);
        collect_literal_load_form_refs(vm, car, refs, pending, visited_vals)?;
        cur = vm.heap.conses.cdr(cid);
        if cur.as_cons().is_some() && !visited_vals.insert(cur.0) {
            return Ok(());
        }
    }
    if let Some((0, v_idx)) = cur.as_vector()
        && let Some(rucl_core::SpecializedVector::General(elems)) =
            vm.heap.vectors.get(v_idx as usize).cloned()
    {
        for e in elems {
            collect_literal_load_form_refs(vm, e, refs, pending, visited_vals)?;
        }
        return Ok(());
    }
    if is_fasl_load_form_instance(vm, cur) {
        if let Some(&existing_id) = vm.fasl_load_form_ids.get(&cur.0) {
            if !refs.contains(&existing_id) {
                refs.push(existing_id);
            }
            return Ok(());
        }
        let id = vm.fasl_load_form_ids.len() as u32;
        vm.fasl_load_form_ids.insert(cur.0, id);
        if !refs.contains(&id) {
            refs.push(id);
        }
        let mlf_sym = SymbolId(
            vm.heap
                .symbols
                .intern_cl("MAKE-LOAD-FORM")
                .as_symbol_raw()
                .unwrap(),
        );
        let mlf_fn = vm.heap.symbols.get(mlf_sym).function;
        let c_form = vm.call_function_fast(mlf_fn, &[cur])?;
        let i_form = vm.multiple_values.get(1).copied().unwrap_or(Value::NIL);
        let mut c_deps = Vec::new();
        let mut i_deps = Vec::new();
        collect_literal_load_form_refs(vm, c_form, &mut c_deps, pending, visited_vals)?;
        if !i_form.is_nil() {
            collect_literal_load_form_refs(vm, i_form, &mut i_deps, pending, visited_vals)?;
        }
        c_deps.retain(|&d| d != id);
        i_deps.retain(|&d| d != id);
        pending.push((id, c_form, i_form, c_deps, i_deps));
    }
    Ok(())
}

fn collect_and_emit_load_forms(
    vm: &mut Vm,
    form: Value,
    interner: &mut SymInterner,
    records: &mut Vec<FaslRecord>,
) -> Result<(), ControlSignal> {
    let mut top_refs = Vec::new();
    let mut pending: Vec<PendingLoadForm> = Vec::new();
    let mut visited_vals = std::collections::HashSet::new();
    collect_literal_load_form_refs(vm, form, &mut top_refs, &mut pending, &mut visited_vals)?;
    if pending.is_empty() {
        return Ok(());
    }
    pending.sort_by_key(|(id, _, _, _, _)| *id);
    let n = pending.len();
    let id_to_idx: HashMap<u32, usize> = pending
        .iter()
        .enumerate()
        .map(|(i, (id, _, _, _, _))| (*id, i))
        .collect();
    let total_nodes = n * 2;
    let mut active = vec![false; total_nodes];
    let mut edges: Vec<Vec<usize>> = vec![Vec::new(); total_nodes];
    let mut indeg = vec![0usize; total_nodes];
    for (i, (_, _, i_form, _, _)) in pending.iter().enumerate() {
        active[2 * i] = true;
        if !i_form.is_nil() {
            active[2 * i + 1] = true;
            edges[2 * i].push(2 * i + 1);
            indeg[2 * i + 1] += 1;
        }
    }
    let add_edge = |u: usize, v: usize, edges: &mut Vec<Vec<usize>>, indeg: &mut Vec<usize>| {
        if u != v && active[u] && active[v] && !edges[u].contains(&v) {
            edges[u].push(v);
            indeg[v] += 1;
        }
    };
    let can_reach = |start: usize, target: usize, edges: &[Vec<usize>]| -> bool {
        let mut q = std::collections::VecDeque::new();
        let mut seen = vec![false; total_nodes];
        q.push_back(start);
        seen[start] = true;
        while let Some(cur) = q.pop_front() {
            if cur == target {
                return true;
            }
            for &nxt in &edges[cur] {
                if !seen[nxt] {
                    seen[nxt] = true;
                    q.push_back(nxt);
                }
            }
        }
        false
    };
    for (i, (_, _, _, c_deps, i_deps)) in pending.iter().enumerate() {
        for &d_id in c_deps {
            if let Some(&j) = id_to_idx.get(&d_id) {
                add_edge(2 * j, 2 * i, &mut edges, &mut indeg);
            }
        }
        for &d_id in i_deps {
            if let Some(&j) = id_to_idx.get(&d_id) {
                add_edge(2 * j, 2 * i + 1, &mut edges, &mut indeg);
            }
        }
    }
    for (i, (_, _, _, c_deps, i_deps)) in pending.iter().enumerate() {
        for &d_id in c_deps {
            if let Some(&j) = id_to_idx.get(&d_id)
                && active[2 * j + 1]
                && !can_reach(2 * i, 2 * j + 1, &edges)
            {
                add_edge(2 * j + 1, 2 * i, &mut edges, &mut indeg);
            }
        }
        for &d_id in i_deps {
            if let Some(&j) = id_to_idx.get(&d_id)
                && active[2 * j + 1]
                && !can_reach(2 * i + 1, 2 * j + 1, &edges)
            {
                add_edge(2 * j + 1, 2 * i + 1, &mut edges, &mut indeg);
            }
        }
    }
    let mut done = vec![false; total_nodes];
    let mut create_order: Vec<usize> = Vec::new();
    let total_active = active.iter().filter(|&&a| a).count();
    let mut emitted = 0usize;
    while emitted < total_active {
        let mut chosen: Option<usize> = None;
        for &ci in create_order.iter().rev() {
            let init_node = 2 * ci + 1;
            if active[init_node] && !done[init_node] && indeg[init_node] == 0 {
                chosen = Some(init_node);
                break;
            }
        }
        if chosen.is_none() {
            for node in 0..total_nodes {
                if active[node] && !done[node] && indeg[node] == 0 {
                    chosen = Some(node);
                    break;
                }
            }
        }
        let Some(node) = chosen else {
            return Err(vm.make_error(
                "ERROR",
                "Circular MAKE-LOAD-FORM creation dependency",
                form,
            ));
        };
        done[node] = true;
        emitted += 1;
        let idx = node / 2;
        if node % 2 == 0 {
            create_order.push(idx);
            let (id, c_form, _, _, _) = &pending[idx];
            let fv = encode_val(vm, interner, *c_form)
                .map_err(|m| vm.make_error("SIMPLE-ERROR", &m, *c_form))?;
            records.push(FaslRecord::LoadFormCreate(*id, fv));
        } else {
            let (_, _, i_form, _, _) = &pending[idx];
            let fv = encode_val(vm, interner, *i_form)
                .map_err(|m| vm.make_error("SIMPLE-ERROR", &m, *i_form))?;
            records.push(FaslRecord::LoadFormInit(fv));
        }
        for &nxt in &edges[node] {
            indeg[nxt] = indeg[nxt].saturating_sub(1);
        }
    }
    Ok(())
}

const CORE_MAGIC: &[u8; 8] = b"RUCLCORE";
const CORE_VERSION: u32 = 2;

struct CorePkgDef {
    name: String,
    nicknames: Vec<String>,
    uses: Vec<String>,
    exports: Vec<String>,
}

enum CoreFnBody {
    Chunk(FaslChunk),
    Closure {
        name: Option<u32>,
        params: FaslLambdaList,
        body: Vec<FaslVal>,
    },
    Generic(u32),
    Builtin(u32),
}

struct CoreClassDef {
    id: u32,
    name: u32,
    metaclass_name: String,
    cpl: Vec<u32>,
    slots: Vec<(u32, Option<u32>, FaslVal)>,
    slot_initargs: Vec<Vec<u32>>,
    slot_class_owner: Vec<Option<u32>>,
    class_slot_values: Vec<(u32, FaslVal)>,
    slot_initfuncs: Vec<Option<CoreFnBody>>,
    struct_initforms: Vec<FaslVal>,
    read_only_slots: Vec<bool>,
    default_initargs: Vec<(u32, CoreFnBody)>,
}

struct CoreMethodDef {
    qualifier: u8,
    custom_qualifier: Option<u32>,
    specializers: Vec<Option<u32>>,
    eql_specializers: Vec<Option<FaslVal>>,
    closure: CoreFnBody,
}

struct CoreGfAppend {
    gf_idx: u32,
    methods: Vec<CoreMethodDef>,
}

struct CoreNewGf {
    gf_idx: u32,
    name: u32,
    method_combination: Option<(u32, bool)>,
    methods: Vec<CoreMethodDef>,
}

struct CoreDeftypeDef {
    sym: u32,
    expander: CoreFnBody,
}

fn encode_fn_body(vm: &Vm, interner: &mut SymInterner, fn_val: Value) -> Option<CoreFnBody> {
    let (tag, f_idx) = fn_val.as_function()?;
    match tag {
        2 => {
            let chunk = vm.bytecode_chunks.get(f_idx as usize)?;
            encode_chunk(vm, interner, chunk).ok().map(CoreFnBody::Chunk)
        }
        0 => {
            let cl = vm.closures.get(f_idx as usize)?;
            if let Some(bc_idx) = cl.compiled_bc
                && let Some(chunk) = vm.bytecode_chunks.get(bc_idx as usize)
                && let Ok(fc) = encode_chunk(vm, interner, chunk)
            {
                return Some(CoreFnBody::Chunk(fc));
            }
            let params = encode_lambda_list(vm, interner, &cl.params).ok()?;
            let mut body = Vec::with_capacity(cl.body.len());
            for &b in cl.body.iter() {
                body.push(encode_val(vm, interner, b).ok()?);
            }
            Some(CoreFnBody::Closure {
                name: cl.name.map(|s| interner.intern(vm, s)),
                params,
                body,
            })
        }
        3 => Some(CoreFnBody::Generic(f_idx)),
        1 => Some(CoreFnBody::Builtin(f_idx)),
        _ => None,
    }
}

fn write_core_fn_body(w: &mut BinW, body: &CoreFnBody) {
    match body {
        CoreFnBody::Chunk(fc) => {
            w.u8(0);
            write_chunk(w, fc);
        }
        CoreFnBody::Closure { name, params, body } => {
            w.u8(1);
            w.opt_u32(*name);
            write_ll(w, params);
            w.u32(body.len() as u32);
            for b in body {
                write_val(w, b);
            }
        }
        CoreFnBody::Generic(gf_idx) => {
            w.u8(2);
            w.u32(*gf_idx);
        }
        CoreFnBody::Builtin(b_idx) => {
            w.u8(3);
            w.u32(*b_idx);
        }
    }
}

fn read_decode_fn_body(
    vm: &mut Vm,
    r: &mut BinR<'_>,
    syms: &[SymbolId],
) -> Result<Value, ControlSignal> {
    let tag = r
        .u8()
        .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?;
    match tag {
        0 => {
            let fc = read_chunk(r).map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?;
            let bc_idx = decode_chunk(vm, syms, &fc)
                .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?;
            Ok(Value::from_function(2, bc_idx))
        }
        1 => {
            let name = r
                .opt_u32()
                .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?
                .map(|idx| syms[idx as usize]);
            let fll = read_ll(r).map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?;
            let params = decode_lambda_list(vm, syms, &fll)
                .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?;
            let body_n = r
                .u32()
                .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?
                as usize;
            let mut body = Vec::with_capacity(body_n);
            for _ in 0..body_n {
                let fv = read_val(r).map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?;
                body.push(
                    decode_val(vm, syms, &fv)
                        .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?,
                );
            }
            Ok(vm.alloc_closure_from_parts(name, params, body))
        }
        2 => {
            let gf_idx = r
                .u32()
                .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?;
            Ok(Value::from_function(3, gf_idx))
        }
        3 => {
            let b_idx = r
                .u32()
                .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?;
            Ok(Value::from_function(1, b_idx))
        }
        other => Err(vm.make_error(
            "FILE-ERROR",
            &format!("Unknown core function tag {other}"),
            Value::NIL,
        )),
    }
}

fn encode_method_def(
    vm: &Vm,
    interner: &mut SymInterner,
    m: &MethodEntry,
) -> Option<CoreMethodDef> {
    let closure = encode_fn_body(vm, interner, m.closure)?;
    let qualifier = match m.qualifier {
        MethodQualifier::Primary => 0,
        MethodQualifier::Before => 1,
        MethodQualifier::After => 2,
        MethodQualifier::Around => 3,
    };
    let custom_qualifier = m.custom_qualifier.map(|s| interner.intern(vm, s));
    let specializers = m.specializers.iter().map(|s| s.map(|c| c.0)).collect();
    let eql_specializers = m
        .eql_specializers
        .iter()
        .map(|ev| ev.and_then(|v| encode_val(vm, interner, v).ok()))
        .collect();
    Some(CoreMethodDef {
        qualifier,
        custom_qualifier,
        specializers,
        eql_specializers,
        closure,
    })
}

fn write_core_method_def(w: &mut BinW, m: &CoreMethodDef) {
    w.u8(m.qualifier);
    w.opt_u32(m.custom_qualifier);
    w.u32(m.specializers.len() as u32);
    for sp in &m.specializers {
        w.opt_u32(*sp);
    }
    w.u32(m.eql_specializers.len() as u32);
    for ev in &m.eql_specializers {
        match ev {
            None => w.u8(0),
            Some(fv) => {
                w.u8(1);
                write_val(w, fv);
            }
        }
    }
    write_core_fn_body(w, &m.closure);
}

fn read_decode_method_def(
    vm: &mut Vm,
    r: &mut BinR<'_>,
    syms: &[SymbolId],
) -> Result<MethodEntry, ControlSignal> {
    let q_tag = r
        .u8()
        .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?;
    let qualifier = match q_tag {
        1 => MethodQualifier::Before,
        2 => MethodQualifier::After,
        3 => MethodQualifier::Around,
        _ => MethodQualifier::Primary,
    };
    let custom_qualifier = r
        .opt_u32()
        .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?
        .map(|i| syms[i as usize]);
    let sp_n = r
        .u32()
        .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))? as usize;
    let mut specializers = Vec::with_capacity(sp_n);
    for _ in 0..sp_n {
        specializers.push(
            r.opt_u32()
                .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?
                .map(ClassId),
        );
    }
    let eq_n = r
        .u32()
        .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))? as usize;
    let mut eql_specializers = Vec::with_capacity(eq_n);
    for _ in 0..eq_n {
        let has = r
            .u8()
            .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?;
        if has == 0 {
            eql_specializers.push(None);
        } else {
            let fv = read_val(r).map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?;
            eql_specializers.push(Some(
                decode_val(vm, syms, &fv)
                    .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?,
            ));
        }
    }
    let closure = read_decode_fn_body(vm, r, syms)?;
    Ok(MethodEntry {
        qualifier,
        custom_qualifier,
        specializers,
        eql_specializers,
        closure,
    })
}

struct CoreFnEntry {
    sym: u32,
    is_setf: bool,
    is_macro: bool,
    body: CoreFnBody,
}

struct CoreVarEntry {
    sym: u32,
    is_special: bool,
    is_constant: bool,
    val: FaslVal,
}

enum CoreTop {
    None,
    Sym(u32),
    Chunk(Box<FaslChunk>),
}

fn write_sym_table(w: &mut BinW, entries: &[FaslSymEntry]) {
    w.u32(entries.len() as u32);
    for entry in entries {
        w.bool(entry.is_keyword);
        match &entry.pkg_name {
            None => w.u8(0),
            Some(pn) => {
                w.u8(1);
                w.str(pn);
            }
        }
        w.str(&entry.sym_name);
    }
}

fn read_sym_table(vm: &mut Vm, r: &mut BinR<'_>) -> Result<Vec<SymbolId>, ControlSignal> {
    let sym_n = r
        .u32()
        .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))? as usize;
    let mut syms = Vec::with_capacity(sym_n);
    for _ in 0..sym_n {
        let is_kw = r
            .bool()
            .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?;
        let pkg_name = if r
            .u8()
            .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?
            == 0
        {
            None
        } else {
            Some(
                r.str()
                    .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?,
            )
        };
        let sym_name = r
            .str()
            .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?;
        let sym_id = if is_kw {
            vm.heap.symbols.intern_in(vm.heap.symbols.keyword_pkg, &sym_name)
        } else if let Some(pn) = pkg_name {
            let pkg_id = vm
                .heap
                .symbols
                .find_package(&pn)
                .unwrap_or_else(|| vm.heap.symbols.make_package(&pn, &[], &[vm.heap.symbols.cl_pkg]));
            vm.heap.symbols.intern_in(pkg_id, &sym_name)
        } else {
            vm.heap
                .symbols
                .make_uninterned(&sym_name)
                .as_symbol_raw()
                .map(SymbolId)
                .ok_or_else(|| vm.make_error("FILE-ERROR", "Bad uninterned symbol", Value::NIL))?
        };
        syms.push(sym_id);
    }
    Ok(syms)
}

/// Save user packages, globals, functions, macros, and optional `:toplevel` into a `RUCLCORE` file.
pub fn save_core_file(
    vm: &mut Vm,
    output_path: &Path,
    toplevel: Option<Value>,
) -> Result<(), ControlSignal> {
    let bytes = save_core_bytes_inner(vm, toplevel, true)?;
    if let Some(parent) = output_path.parent()
        && !parent.as_os_str().is_empty()
    {
        let _ = std::fs::create_dir_all(parent);
    }
    std::fs::write(output_path, &bytes).map_err(|e| {
        let pv = vm.heap.alloc_str(&output_path.display().to_string());
        vm.make_error("FILE-ERROR", &e.to_string(), pv)
    })?;
    Ok(())
}

/// Encode user packages, globals, functions, macros, and optional `:toplevel` into an in-memory `RUCLCORE` buffer.
pub fn save_core_bytes(vm: &mut Vm, toplevel: Option<Value>) -> Result<Vec<u8>, ControlSignal> {
    save_core_bytes_inner(vm, toplevel, false)
}

fn save_core_bytes_inner(
    vm: &mut Vm,
    toplevel: Option<Value>,
    eager_compile: bool,
) -> Result<Vec<u8>, ControlSignal> {
    let mut pkg_defs = Vec::new();
    for pkg in vm.heap.symbols.packages_slice().iter().skip(vm.base_pkg_count) {
        let uses: Vec<String> = pkg
            .use_list
            .iter()
            .map(|&pid| vm.heap.symbols.package_name(pid).to_string())
            .collect();
        let exports: Vec<String> = pkg.exported.keys().cloned().collect();
        pkg_defs.push(CorePkgDef {
            name: pkg.name.clone(),
            nicknames: pkg.nicknames.clone(),
            uses,
            exports,
        });
    }

    // Eagerly compile eligible Tier-0 user closures/macros to bytecode before saving to disk.
    let sym_count = vm.heap.symbols.symbol_count();
    if eager_compile {
        for idx in 0..sym_count {
            let sid = SymbolId(idx as u32);
            let fn_val = vm.heap.symbols.get(sid).function;
            if let Some((0, c_idx)) = fn_val.as_function()
                && (c_idx as usize) >= vm.base_closure_count
                && vm.closures[c_idx as usize].upval_cells.is_empty()
                && vm.closures[c_idx as usize].env.is_empty()
            {
                let _ = vm.compile_closure_idx(c_idx as usize);
            }
        }
    }

    let mut interner = SymInterner::new();
    let mut vars = Vec::new();
    let mut fns = Vec::new();

    for idx in 0..sym_count {
        let sid = SymbolId(idx as u32);
        let info = vm.heap.symbols.get(sid);
        let val = info.value;
        let fn_val = info.function;
        let is_macro = info.is_macro;
        let is_special = info.is_special;
        let is_constant = info.is_constant;

        if idx >= vm.base_sym_count
            && val != Value::UNBOUND
            && let Ok(fv) = encode_val(vm, &mut interner, val)
        {
            vars.push(CoreVarEntry {
                sym: interner.intern(vm, sid),
                is_special,
                is_constant,
                val: fv,
            });
        }

        if let Some((tag, f_idx)) = fn_val.as_function() {
            match tag {
                2 if (f_idx as usize) >= vm.base_bc_count => {
                    if let Some(body) = encode_fn_body(vm, &mut interner, fn_val) {
                        fns.push(CoreFnEntry {
                            sym: interner.intern(vm, sid),
                            is_setf: false,
                            is_macro,
                            body,
                        });
                    }
                }
                0 if (f_idx as usize) >= vm.base_closure_count => {
                    if let Some(body) = encode_fn_body(vm, &mut interner, fn_val) {
                        fns.push(CoreFnEntry {
                            sym: interner.intern(vm, sid),
                            is_setf: false,
                            is_macro,
                            body,
                        });
                    }
                }
                3 if (f_idx as usize) >= vm.base_generic_count => {
                    fns.push(CoreFnEntry {
                        sym: interner.intern(vm, sid),
                        is_setf: false,
                        is_macro,
                        body: CoreFnBody::Generic(f_idx),
                    });
                }
                _ => {}
            }
        }
    }

    let setf_pairs: Vec<(SymbolId, Value)> =
        vm.setf_functions.iter().map(|(&k, &v)| (k, v)).collect();
    for (sid, fn_val) in setf_pairs {
        if let Some((tag, f_idx)) = fn_val.as_function() {
            let is_user = match tag {
                2 => (f_idx as usize) >= vm.base_bc_count,
                0 => (f_idx as usize) >= vm.base_closure_count,
                3 => (f_idx as usize) >= vm.base_generic_count,
                _ => false,
            };
            if is_user && let Some(body) = encode_fn_body(vm, &mut interner, fn_val) {
                fns.push(CoreFnEntry {
                    sym: interner.intern(vm, sid),
                    is_setf: true,
                    is_macro: false,
                    body,
                });
            }
        }
    }

    let mut class_defs = Vec::new();
    for cls in vm.classes.iter().skip(vm.base_class_count) {
        let metaclass_name = cls
            .class_object
            .as_instance()
            .and_then(|(meta_cid, _)| vm.classes.get(meta_cid.0 as usize))
            .map_or_else(
                || "STANDARD-CLASS".to_string(),
                |c| vm.heap.symbols.name(c.name).to_string(),
            );
        let slots = cls
            .slots
            .iter()
            .map(|(sn, ia, val)| {
                (
                    interner.intern(vm, *sn),
                    ia.map(|s| interner.intern(vm, s)),
                    encode_val(vm, &mut interner, *val).unwrap_or(FaslVal::Nil),
                )
            })
            .collect();
        let slot_initargs = cls
            .slot_initargs
            .iter()
            .map(|kws| kws.iter().map(|s| interner.intern(vm, *s)).collect())
            .collect();
        let slot_class_owner = cls
            .slot_class_owner
            .iter()
            .map(|o| o.map(|c| c.0))
            .collect();
        let mut class_slot_values = Vec::new();
        for (&k, &v) in &cls.class_slot_values {
            if let Ok(fv) = encode_val(vm, &mut interner, v) {
                class_slot_values.push((interner.intern(vm, k), fv));
            }
        }
        let slot_initfuncs = cls
            .slot_initfuncs
            .iter()
            .map(|opt_fv| opt_fv.and_then(|fv| encode_fn_body(vm, &mut interner, fv)))
            .collect();
        let struct_initforms = cls
            .struct_initforms
            .iter()
            .map(|&v| encode_val(vm, &mut interner, v).unwrap_or(FaslVal::Nil))
            .collect();
        let mut default_initargs = Vec::new();
        for &(k, fv) in &cls.default_initargs {
            if let Some(body) = encode_fn_body(vm, &mut interner, fv) {
                default_initargs.push((interner.intern(vm, k), body));
            }
        }
        class_defs.push(CoreClassDef {
            id: cls.id.0,
            name: interner.intern(vm, cls.name),
            metaclass_name,
            cpl: cls.cpl.iter().map(|c| c.0).collect(),
            slots,
            slot_initargs,
            slot_class_owner,
            class_slot_values,
            slot_initfuncs,
            struct_initforms,
            read_only_slots: cls.read_only_slots.clone(),
            default_initargs,
        });
    }

    let mut gf_appends = Vec::new();
    for (gf_idx, gf) in vm
        .generics
        .iter()
        .enumerate()
        .take(vm.base_generic_count.min(vm.generics.len()))
    {
        let start = vm
            .base_generic_method_counts
            .get(gf_idx)
            .copied()
            .unwrap_or(gf.methods.len());
        if gf.methods.len() > start {
            let mut methods = Vec::new();
            for m in &gf.methods[start..] {
                if let Some(cm) = encode_method_def(vm, &mut interner, m) {
                    methods.push(cm);
                }
            }
            if !methods.is_empty() {
                gf_appends.push(CoreGfAppend {
                    gf_idx: gf_idx as u32,
                    methods,
                });
            }
        }
    }

    let mut new_gfs = Vec::new();
    for (gf_idx, gf) in vm.generics.iter().enumerate().skip(vm.base_generic_count) {
        let methods = gf
            .methods
            .iter()
            .filter_map(|m| encode_method_def(vm, &mut interner, m))
            .collect();
        new_gfs.push(CoreNewGf {
            gf_idx: gf_idx as u32,
            name: interner.intern(vm, gf.name),
            method_combination: gf
                .method_combination
                .map(|(s, rev)| (interner.intern(vm, s), rev)),
            methods,
        });
    }

    let mut deftype_defs = Vec::new();
    for (&sid, &fn_val) in &vm.deftypes {
        if !vm.base_deftype_syms.contains(&sid)
            && let Some(expander) = encode_fn_body(vm, &mut interner, fn_val)
        {
            deftype_defs.push(CoreDeftypeDef {
                sym: interner.intern(vm, sid),
                expander,
            });
        }
    }

    let core_top = match toplevel {
        None => CoreTop::None,
        Some(v) if v.is_symbol() && !v.is_nil() => {
            let sid = SymbolId(v.as_symbol_raw().unwrap());
            CoreTop::Sym(interner.intern(vm, sid))
        }
        Some(v) => match v.as_function() {
            Some((2, bc_idx)) => {
                let chunk = vm.bytecode_chunks[bc_idx as usize].clone();
                if let Some(name_sym) = chunk.name
                    && vm.heap.symbols.get(name_sym).function == v
                {
                    CoreTop::Sym(interner.intern(vm, name_sym))
                } else {
                    CoreTop::Chunk(Box::new(
                        encode_chunk(vm, &mut interner, &chunk)
                            .map_err(|m| vm.make_error("SIMPLE-ERROR", &m, v))?,
                    ))
                }
            }
            Some((0, c_idx)) => {
                if let Some(name_sym) = vm.closures[c_idx as usize].name {
                    CoreTop::Sym(interner.intern(vm, name_sym))
                } else if let Ok(Some(bc_idx)) = vm.compile_closure_idx(c_idx as usize) {
                    let chunk = vm.bytecode_chunks[bc_idx as usize].clone();
                    CoreTop::Chunk(Box::new(
                        encode_chunk(vm, &mut interner, &chunk)
                            .map_err(|m| vm.make_error("SIMPLE-ERROR", &m, v))?,
                    ))
                } else {
                    CoreTop::None
                }
            }
            _ => CoreTop::None,
        },
    };

    let cur_pkg_name = vm
        .heap
        .symbols
        .package_name(vm.current_package_id())
        .to_string();
    let asdf_loaded: Vec<String> = vm.asdf_loaded.iter().cloned().collect();

    let mut w = BinW::new();
    w.buf.extend_from_slice(CORE_MAGIC);
    w.u32(CORE_VERSION);

    w.u32(pkg_defs.len() as u32);
    for p in &pkg_defs {
        w.str(&p.name);
        w.u32(p.nicknames.len() as u32);
        for n in &p.nicknames {
            w.str(n);
        }
        w.u32(p.uses.len() as u32);
        for u in &p.uses {
            w.str(u);
        }
        w.u32(p.exports.len() as u32);
        for e in &p.exports {
            w.str(e);
        }
    }

    write_sym_table(&mut w, &interner.entries);

    w.u32(class_defs.len() as u32);
    for c in &class_defs {
        w.u32(c.id);
        w.u32(c.name);
        w.str(&c.metaclass_name);
        w.u32(c.cpl.len() as u32);
        for &cid in &c.cpl {
            w.u32(cid);
        }
        w.u32(c.slots.len() as u32);
        for (sn, ia, val) in &c.slots {
            w.u32(*sn);
            w.opt_u32(*ia);
            write_val(&mut w, val);
        }
        w.u32(c.slot_initargs.len() as u32);
        for kws in &c.slot_initargs {
            w.u32(kws.len() as u32);
            for &kw in kws {
                w.u32(kw);
            }
        }
        w.u32(c.slot_class_owner.len() as u32);
        for o in &c.slot_class_owner {
            w.opt_u32(*o);
        }
        w.u32(c.class_slot_values.len() as u32);
        for (k, fv) in &c.class_slot_values {
            w.u32(*k);
            write_val(&mut w, fv);
        }
        w.u32(c.slot_initfuncs.len() as u32);
        for opt_b in &c.slot_initfuncs {
            match opt_b {
                None => w.u8(0),
                Some(b) => {
                    w.u8(1);
                    write_core_fn_body(&mut w, b);
                }
            }
        }
        w.u32(c.struct_initforms.len() as u32);
        for fv in &c.struct_initforms {
            write_val(&mut w, fv);
        }
        w.u32(c.read_only_slots.len() as u32);
        for &ro in &c.read_only_slots {
            w.bool(ro);
        }
        w.u32(c.default_initargs.len() as u32);
        for (k, b) in &c.default_initargs {
            w.u32(*k);
            write_core_fn_body(&mut w, b);
        }
    }

    w.u32(gf_appends.len() as u32);
    for a in &gf_appends {
        w.u32(a.gf_idx);
        w.u32(a.methods.len() as u32);
        for m in &a.methods {
            write_core_method_def(&mut w, m);
        }
    }

    w.u32(new_gfs.len() as u32);
    for gf in &new_gfs {
        w.u32(gf.gf_idx);
        w.u32(gf.name);
        match gf.method_combination {
            None => w.u8(0),
            Some((s, rev)) => {
                w.u8(1);
                w.u32(s);
                w.bool(rev);
            }
        }
        w.u32(gf.methods.len() as u32);
        for m in &gf.methods {
            write_core_method_def(&mut w, m);
        }
    }

    w.u32(vars.len() as u32);
    for var in &vars {
        w.u32(var.sym);
        w.bool(var.is_special);
        w.bool(var.is_constant);
        write_val(&mut w, &var.val);
    }

    w.u32(fns.len() as u32);
    for f in &fns {
        w.u32(f.sym);
        w.bool(f.is_setf);
        w.bool(f.is_macro);
        write_core_fn_body(&mut w, &f.body);
    }

    w.u32(deftype_defs.len() as u32);
    for dt in &deftype_defs {
        w.u32(dt.sym);
        write_core_fn_body(&mut w, &dt.expander);
    }

    w.u32(asdf_loaded.len() as u32);
    for s in &asdf_loaded {
        w.str(s);
    }
    w.str(&cur_pkg_name);

    match &core_top {
        CoreTop::None => w.u8(0),
        CoreTop::Sym(s) => {
            w.u8(1);
            w.u32(*s);
        }
        CoreTop::Chunk(fc) => {
            w.u8(2);
            write_chunk(&mut w, fc);
        }
    }

    Ok(w.buf)
}

/// Serialize a single standalone `BytecodeChunk` (and its nested `closure_protos`) into bytes
/// so OS worker threads can reconstruct arbitrary compiled lambdas safely without sharing `Rc`s.
pub(crate) fn encode_standalone_chunk_bytes(
    vm: &Vm,
    chunk: &BytecodeChunk,
) -> Result<Vec<u8>, String> {
    let mut interner = SymInterner::new();
    let fc = encode_chunk(vm, &mut interner, chunk)?;
    let mut w = BinW::new();
    write_sym_table(&mut w, &interner.entries);
    write_chunk(&mut w, &fc);
    Ok(w.buf)
}

/// Decode a standalone serialized `BytecodeChunk` into `vm.bytecode_chunks`, returning its new chunk index.
pub(crate) fn decode_standalone_chunk_bytes(vm: &mut Vm, bytes: &[u8]) -> Result<u32, String> {
    let mut r = BinR::new(bytes);
    let syms = read_sym_table(vm, &mut r).map_err(|e| e.to_string())?;
    let fc = read_chunk(&mut r)?;
    decode_chunk(vm, &syms, &fc)
}

/// Load a `RUCLCORE` binary image into `vm`, returning an optional `:toplevel` function.
pub fn load_core_bytes(vm: &mut Vm, bytes: &[u8]) -> Result<Option<Value>, ControlSignal> {
    if bytes.len() < 12 || &bytes[0..8] != CORE_MAGIC {
        return Err(vm.make_error("FILE-ERROR", "Invalid RUCLCORE header", Value::NIL));
    }
    let mut r = BinR::new(&bytes[8..]);
    let ver = r
        .u32()
        .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?;
    if ver != CORE_VERSION {
        return Err(vm.make_error(
            "FILE-ERROR",
            &format!("Unsupported RUCLCORE version {ver}"),
            Value::NIL,
        ));
    }

    let pkg_n = r
        .u32()
        .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))? as usize;
    let mut deferred_uses: Vec<(String, Vec<String>)> = Vec::with_capacity(pkg_n);
    let mut deferred_exports: Vec<(String, Vec<String>)> = Vec::with_capacity(pkg_n);
    for _ in 0..pkg_n {
        let name = r
            .str()
            .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?;
        let nick_n = r
            .u32()
            .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))? as usize;
        let mut nicks = Vec::with_capacity(nick_n);
        for _ in 0..nick_n {
            nicks.push(
                r.str()
                    .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?,
            );
        }
        let use_n = r
            .u32()
            .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))? as usize;
        let mut uses = Vec::with_capacity(use_n);
        for _ in 0..use_n {
            uses.push(
                r.str()
                    .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?,
            );
        }
        let exp_n = r
            .u32()
            .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))? as usize;
        let mut exports = Vec::with_capacity(exp_n);
        for _ in 0..exp_n {
            exports.push(
                r.str()
                    .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?,
            );
        }
        if vm.heap.symbols.find_package(&name).is_none() {
            let nick_refs: Vec<&str> = nicks.iter().map(String::as_str).collect();
            vm.heap.symbols.make_package(&name, &nick_refs, &[]);
        }
        deferred_uses.push((name.clone(), uses));
        deferred_exports.push((name, exports));
    }
    for (name, uses) in deferred_uses {
        if let Some(pid) = vm.heap.symbols.find_package(&name) {
            let use_ids: Vec<PackageId> = uses
                .iter()
                .filter_map(|u| vm.heap.symbols.find_package(u))
                .collect();
            vm.heap.symbols.set_use_list(pid, use_ids);
        }
    }
    for (name, exports) in deferred_exports {
        if let Some(pid) = vm.heap.symbols.find_package(&name) {
            for sym_name in exports {
                let sid = vm.heap.symbols.intern_in(pid, &sym_name);
                vm.heap.symbols.export(pid, sid);
            }
        }
    }

    let syms = read_sym_table(vm, &mut r)?;

    let cls_n = r
        .u32()
        .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))? as usize;
    for _ in 0..cls_n {
        let cid_raw = r
            .u32()
            .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?;
        let name_sym = syms[r
            .u32()
            .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?
            as usize];
        let metaclass_name = r
            .str()
            .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?;
        let cpl_n = r
            .u32()
            .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))? as usize;
        let mut cpl = Vec::with_capacity(cpl_n);
        for _ in 0..cpl_n {
            cpl.push(ClassId(
                r.u32()
                    .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?,
            ));
        }
        let slots_n = r
            .u32()
            .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))? as usize;
        let mut slots = Vec::with_capacity(slots_n);
        for _ in 0..slots_n {
            let sn = syms[r
                .u32()
                .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?
                as usize];
            let ia = r
                .opt_u32()
                .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?
                .map(|i| syms[i as usize]);
            let fv = read_val(&mut r).map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?;
            let dv = decode_val(vm, &syms, &fv)
                .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?;
            slots.push((sn, ia, dv));
        }
        let ia_n = r
            .u32()
            .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))? as usize;
        let mut slot_initargs = Vec::with_capacity(ia_n);
        for _ in 0..ia_n {
            let kw_n = r
                .u32()
                .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?
                as usize;
            let mut kws = Vec::with_capacity(kw_n);
            for _ in 0..kw_n {
                kws.push(
                    syms[r
                        .u32()
                        .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?
                        as usize],
                );
            }
            slot_initargs.push(kws);
        }
        let own_n = r
            .u32()
            .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))? as usize;
        let mut slot_class_owner = Vec::with_capacity(own_n);
        for _ in 0..own_n {
            slot_class_owner.push(
                r.opt_u32()
                    .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?
                    .map(ClassId),
            );
        }
        let cs_n = r
            .u32()
            .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))? as usize;
        let mut class_slot_values = HashMap::with_capacity(cs_n);
        for _ in 0..cs_n {
            let k = syms[r
                .u32()
                .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?
                as usize];
            let fv = read_val(&mut r).map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?;
            let v = decode_val(vm, &syms, &fv)
                .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?;
            class_slot_values.insert(k, v);
        }
        let sif_n = r
            .u32()
            .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))? as usize;
        let mut slot_initfuncs = Vec::with_capacity(sif_n);
        for _ in 0..sif_n {
            let has = r
                .u8()
                .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?;
            if has == 0 {
                slot_initfuncs.push(None);
            } else {
                slot_initfuncs.push(Some(read_decode_fn_body(vm, &mut r, &syms)?));
            }
        }
        let st_n = r
            .u32()
            .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))? as usize;
        let mut struct_initforms = Vec::with_capacity(st_n);
        for _ in 0..st_n {
            let fv = read_val(&mut r).map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?;
            struct_initforms.push(
                decode_val(vm, &syms, &fv)
                    .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?,
            );
        }
        let ro_n = r
            .u32()
            .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))? as usize;
        let mut read_only_slots = Vec::with_capacity(ro_n);
        for _ in 0..ro_n {
            read_only_slots.push(
                r.bool()
                    .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?,
            );
        }
        let dia_n = r
            .u32()
            .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))? as usize;
        let mut default_initargs = Vec::with_capacity(dia_n);
        for _ in 0..dia_n {
            let k = syms[r
                .u32()
                .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?
                as usize];
            let v = read_decode_fn_body(vm, &mut r, &syms)?;
            default_initargs.push((k, v));
        }
        let class_id = ClassId(cid_raw);
        let meta = ClassMeta {
            id: class_id,
            name: name_sym,
            class_object: Value::NIL,
            cpl,
            slots,
            slot_initargs,
            slot_class_owner,
            class_slot_values,
            slot_initfuncs,
            struct_initforms,
            read_only_slots,
            default_initargs,
        };
        if (cid_raw as usize) < vm.classes.len() {
            vm.classes[cid_raw as usize] = meta;
        } else {
            while vm.classes.len() < cid_raw as usize {
                let pad_id = ClassId(vm.classes.len() as u32);
                vm.classes.push(ClassMeta {
                    id: pad_id,
                    name: SymbolId(0),
                    class_object: Value::NIL,
                    cpl: vec![pad_id],
                    slots: Vec::new(),
                    slot_initargs: Vec::new(),
                    slot_class_owner: Vec::new(),
                    class_slot_values: HashMap::new(),
                    slot_initfuncs: Vec::new(),
                    struct_initforms: Vec::new(),
                    read_only_slots: Vec::new(),
                    default_initargs: Vec::new(),
                });
            }
            vm.classes.push(meta);
        }
        vm.class_by_name.insert(name_sym, class_id);
        let _ = vm.init_class_object(class_id, &metaclass_name);
    }

    let app_n = r
        .u32()
        .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))? as usize;
    for _ in 0..app_n {
        let gf_idx = r
            .u32()
            .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))? as usize;
        let m_n = r
            .u32()
            .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))? as usize;
        let mut extra_methods = Vec::with_capacity(m_n);
        for _ in 0..m_n {
            extra_methods.push(read_decode_method_def(vm, &mut r, &syms)?);
        }
        if let Some(gf) = vm.generics.get_mut(gf_idx) {
            for m in extra_methods {
                gf.max_spec_len = gf.max_spec_len.max(m.specializers.len() as u8);
                if m.eql_specializers.iter().any(Option::is_some) {
                    gf.has_eql_specializers = true;
                }
                gf.methods.push(m);
            }
            gf.dispatch_cache.clear();
            gf.gf_epoch = gf.gf_epoch.wrapping_add(1);
        }
    }

    let new_gf_n = r
        .u32()
        .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))? as usize;
    for _ in 0..new_gf_n {
        let gf_idx = r
            .u32()
            .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))? as usize;
        let name_sym = syms[r
            .u32()
            .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?
            as usize];
        let mc_tag = r
            .u8()
            .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?;
        let method_combination = if mc_tag == 0 {
            None
        } else {
            let s = syms[r
                .u32()
                .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?
                as usize];
            let rev = r
                .bool()
                .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?;
            Some((s, rev))
        };
        let m_n = r
            .u32()
            .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))? as usize;
        let mut methods = Vec::with_capacity(m_n);
        let mut max_spec_len = 0_u8;
        let mut has_eql_specializers = false;
        for _ in 0..m_n {
            let m = read_decode_method_def(vm, &mut r, &syms)?;
            max_spec_len = max_spec_len.max(m.specializers.len() as u8);
            if m.eql_specializers.iter().any(Option::is_some) {
                has_eql_specializers = true;
            }
            methods.push(m);
        }
        let gf = GenericFunction {
            name: name_sym,
            methods,
            max_spec_len,
            has_eql_specializers,
            method_combination,
            dispatch_cache: Vec::new(),
            gf_epoch: 1,
            lambda_list: None,
        };
        if gf_idx < vm.generics.len() {
            vm.generics[gf_idx] = gf;
        } else {
            while vm.generics.len() < gf_idx {
                vm.generics.push(GenericFunction {
                    name: SymbolId(0),
                    methods: Vec::new(),
                    max_spec_len: 0,
                    has_eql_specializers: false,
                    method_combination: None,
                    dispatch_cache: Vec::new(),
                    gf_epoch: 0,
                    lambda_list: None,
                });
            }
            vm.generics.push(gf);
        }
    }

    let var_n = r
        .u32()
        .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))? as usize;
    for _ in 0..var_n {
        let sym_idx = r
            .u32()
            .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?;
        let is_special = r
            .bool()
            .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?;
        let is_constant = r
            .bool()
            .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?;
        let fv = read_val(&mut r)
            .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?;
        let val = decode_val(vm, &syms, &fv)
            .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?;
        let sid = syms[sym_idx as usize];
        let entry = vm.heap.symbols.get_mut(sid);
        entry.is_special = is_special;
        entry.is_constant = is_constant;
        entry.value = val;
    }

    let fn_n = r
        .u32()
        .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))? as usize;
    for _ in 0..fn_n {
        let sym_idx = r
            .u32()
            .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?;
        let is_setf = r
            .bool()
            .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?;
        let is_macro = r
            .bool()
            .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?;
        let fn_val = read_decode_fn_body(vm, &mut r, &syms)?;
        let target_sym = syms[sym_idx as usize];
        if is_setf {
            vm.setf_functions.insert(target_sym, fn_val);
        } else {
            let entry = vm.heap.symbols.get_mut(target_sym);
            entry.function = fn_val;
            entry.is_macro = is_macro;
        }
    }

    let dt_n = r
        .u32()
        .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))? as usize;
    for _ in 0..dt_n {
        let sym_idx = r
            .u32()
            .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?;
        let expander = read_decode_fn_body(vm, &mut r, &syms)?;
        vm.deftypes.insert(syms[sym_idx as usize], expander);
    }

    let asdf_n = r
        .u32()
        .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))? as usize;
    for _ in 0..asdf_n {
        let sys_name = r
            .str()
            .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?;
        vm.asdf_loaded.insert(sys_name);
    }

    let cur_pkg_name = r
        .str()
        .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?;
    if let Some(pid) = vm.heap.symbols.find_package(&cur_pkg_name) {
        vm.heap.symbols.current_pkg = pid;
        if let Some(sp_sym) = vm.star_package_sym {
            let pkg_val = vm.package_value(pid);
            vm.heap.symbols.get_mut(sp_sym).value = pkg_val;
        }
    }

    let top_tag = r
        .u8()
        .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?;
    let toplevel = match top_tag {
        1 => {
            let sym_idx = r
                .u32()
                .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?;
            let sid = syms[sym_idx as usize];
            Some(vm.heap.symbols.get(sid).function)
        }
        2 => {
            let fc = read_chunk(&mut r)
                .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?;
            let bc_idx = decode_chunk(vm, &syms, &fc)
                .map_err(|m| vm.make_error("FILE-ERROR", &m, Value::NIL))?;
            Some(Value::from_function(2, bc_idx))
        }
        _ => None,
    };

    Ok(toplevel)
}

pub const EXE_TRAILER_MAGIC: &[u8; 8] = b"RUCLXEXE";

/// Scan the tail of `path` (up to 256 KiB from EOF) for an embedded `RUCLCORE` payload
/// marked by `[core_bytes][core_len: u64 LE][RUCLXEXE]`.
#[must_use]
pub fn extract_embedded_core(path: &Path) -> Option<Vec<u8>> {
    use std::io::{Read, Seek, SeekFrom};

    let mut f = std::fs::File::open(path).ok()?;
    let file_len = f.metadata().ok()?.len();
    if file_len < 28 {
        return None;
    }
    let tail_window = file_len.min(262_144);
    let tail_start = file_len - tail_window;
    f.seek(SeekFrom::Start(tail_start)).ok()?;
    let mut tail = Vec::with_capacity(tail_window as usize);
    f.read_to_end(&mut tail).ok()?;

    // Search backwards so embedded payloads appended right before optional signatures win.
    for pos in (8..=tail.len().saturating_sub(8)).rev() {
        if &tail[pos..pos + 8] != EXE_TRAILER_MAGIC {
            continue;
        }
        let len_bytes: [u8; 8] = tail[pos - 8..pos].try_into().ok()?;
        let core_len = u64::from_le_bytes(len_bytes);
        if !(12..=256 * 1024 * 1024).contains(&core_len) {
            continue;
        }
        let magic_file_pos = tail_start + (pos as u64);
        let len_file_pos = magic_file_pos.checked_sub(8)?;
        if core_len > len_file_pos {
            continue;
        }
        let core_start = len_file_pos - core_len;
        f.seek(SeekFrom::Start(core_start)).ok()?;
        let mut core = vec![0_u8; core_len as usize];
        f.read_exact(&mut core).ok()?;
        if core.len() >= 8 && &core[0..8] == CORE_MAGIC {
            return Some(core);
        }
    }
    None
}

#[cfg(target_os = "macos")]
fn patch_macho_linkedit(buf: &mut [u8], new_file_len: u64) -> bool {
    // 64-bit little-endian Mach-O header (`MH_MAGIC_64 = 0xfeedfacf`).
    if buf.len() < 32 || u32::from_le_bytes(buf[0..4].try_into().unwrap()) != 0xFEED_FACF {
        return false;
    }
    let ncmds = u32::from_le_bytes(buf[16..20].try_into().unwrap()) as usize;
    let mut off = 32_usize;
    for _ in 0..ncmds {
        if off + 8 > buf.len() {
            return false;
        }
        let cmd = u32::from_le_bytes(buf[off..off + 4].try_into().unwrap());
        let cmdsize = u32::from_le_bytes(buf[off + 4..off + 8].try_into().unwrap()) as usize;
        if cmdsize < 8 || off + cmdsize > buf.len() {
            return false;
        }
        // LC_SEGMENT_64 = 0x19
        if cmd == 0x19 && cmdsize >= 72 {
            let segname = &buf[off + 8..off + 24];
            if segname.starts_with(b"__LINKEDIT\0") {
                let fileoff = u64::from_le_bytes(buf[off + 40..off + 48].try_into().unwrap());
                if new_file_len < fileoff {
                    return false;
                }
                let new_filesz = new_file_len - fileoff;
                let page_align = 16_384_u64;
                let new_vmsz = new_filesz.next_multiple_of(page_align).max(page_align);
                buf[off + 32..off + 40].copy_from_slice(&new_vmsz.to_le_bytes());
                buf[off + 48..off + 56].copy_from_slice(&new_filesz.to_le_bytes());
                return true;
            }
        }
        off += cmdsize;
    }
    false
}

fn write_shell_embedded_launcher(
    output_path: &Path,
    runtime_path: Option<&Path>,
    payload: &[u8],
) -> Result<(), String> {
    use std::fmt::Write as _;
    let mut script = String::from("#!/bin/sh\n");
    if let Some(rt) = runtime_path {
        let escaped = rt.display().to_string().replace('\'', "'\\''");
        let _ = writeln!(script, "exec '{escaped}' --core-embedded \"$0\" \"$@\"");
    } else {
        script.push_str("exec rucl --core-embedded \"$0\" \"$@\"\n");
    }
    let mut bytes = script.into_bytes();
    bytes.extend_from_slice(payload);
    std::fs::write(output_path, &bytes).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(output_path, std::fs::Permissions::from_mode(0o755));
    }
    Ok(())
}

/// Save a standalone executable file at `output_path` embedding an eagerly-compiled `RUCLCORE`
/// and optional `:toplevel` entry function.
pub fn save_executable_file(
    vm: &mut Vm,
    output_path: &Path,
    toplevel: Option<Value>,
    runtime_exe: Option<&Path>,
) -> Result<(), ControlSignal> {
    let core_bytes = save_core_bytes_inner(vm, toplevel, true)?;
    if let Some(parent) = output_path.parent()
        && !parent.as_os_str().is_empty()
    {
        let _ = std::fs::create_dir_all(parent);
    }

    let mut payload = Vec::with_capacity(core_bytes.len() + 16);
    payload.extend_from_slice(&core_bytes);
    payload.extend_from_slice(&(core_bytes.len() as u64).to_le_bytes());
    payload.extend_from_slice(EXE_TRAILER_MAGIC);

    let candidate_rt = runtime_exe.map(std::path::PathBuf::from).or_else(|| {
        std::env::current_exe().ok().filter(|p| {
            let in_deps = p
                .parent()
                .and_then(|d| d.file_name())
                .is_some_and(|n| n == "deps");
            let is_rucl = p
                .file_stem()
                .and_then(|s| s.to_str())
                .is_some_and(|s| s == "rucl");
            !in_deps && is_rucl
        })
    });

    if let Some(ref rt_path) = candidate_rt
        && let Ok(mut exe_bytes) = std::fs::read(rt_path)
    {
        #[cfg(target_os = "macos")]
        {
            let total_len = (exe_bytes.len() + payload.len()) as u64;
            if patch_macho_linkedit(&mut exe_bytes, total_len) {
                exe_bytes.extend_from_slice(&payload);
                if std::fs::write(output_path, &exe_bytes).is_ok() {
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        let _ = std::fs::set_permissions(
                            output_path,
                            std::fs::Permissions::from_mode(0o755),
                        );
                    }
                    let signed = std::process::Command::new("codesign")
                        .args(["--force", "--sign", "-"])
                        .arg(output_path)
                        .output()
                        .is_ok_and(|o| o.status.success());
                    if signed && extract_embedded_core(output_path).is_some() {
                        return Ok(());
                    }
                }
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            exe_bytes.extend_from_slice(&payload);
            std::fs::write(output_path, &exe_bytes).map_err(|e| {
                let pv = vm.heap.alloc_str(&output_path.display().to_string());
                vm.make_error("FILE-ERROR", &e.to_string(), pv)
            })?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(
                    output_path,
                    std::fs::Permissions::from_mode(0o755),
                );
            }
            return Ok(());
        }
    }

    write_shell_embedded_launcher(output_path, candidate_rt.as_deref(), &payload).map_err(|e| {
        let pv = vm.heap.alloc_str(&output_path.display().to_string());
        vm.make_error("FILE-ERROR", &e, pv)
    })?;
    Ok(())
}
