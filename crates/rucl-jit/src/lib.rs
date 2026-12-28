//! `rucl-jit`: Phase 5 Typed SSA Intermediate Representation (`rucl-ir`),
//! SBCL-Style Interval & Union Type-Lattice Inference, Unboxed Specialized Executor,
//! AOT Standalone Binary / C-ABI Code Emitter, and Zero-Copy C/C++/Fortran (`BLAS`/`LAPACK`) FFI Bridge.

pub use rucl_core::{Heap, SymbolId, Tag, Value};
use rucl_reader::Reader;
use std::collections::HashMap;
use std::fmt::{self, Write as _};

pub mod ffi;

/// SBCL-inspired Type Lattice for `rucl-ir`!
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LispType {
    /// Bottom type (`NIL` type / unreachable)
    Bottom,
    /// Closed integer interval `(integer low high)` (just like SBCL's `numeric-type`!)
    IntegerInterval(i64, i64),
    /// General `fixnum` (`MOST-NEGATIVE-FIXNUM` .. `MOST-POSITIVE-FIXNUM`)
    Fixnum,
    /// Unboxed 64-bit IEEE-754 `double-float`
    DoubleFloat,
    /// Contiguous zero-copy `(simple-array double-float (*))`
    SimpleArrayF64,
    /// Exact empty list / `NIL` type
    Null,
    /// Non-empty cons pair
    Cons,
    /// Lisp string
    String,
    /// Boolean (`NIL` or `T`)
    Boolean,
    /// Tagged union `(or t1 t2 ...)`
    Union(Vec<LispType>),
    /// Multiple values `(values t1 t2 ...)`
    Values(Vec<LispType>),
    /// Top type (`T` — any Lisp value)
    Any,
}

impl LispType {
    fn sort_key(&self) -> String {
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

    /// Compute the least upper bound (join $\sqcup$) of two types in the lattice.
    #[must_use]
    pub fn join(&self, other: &Self) -> Self {
        if self == other {
            return self.clone();
        }
        match (self, other) {
            (Self::Bottom, x) | (x, Self::Bottom) => x.clone(),
            (Self::Any, _) | (_, Self::Any) => Self::Any,
            (Self::IntegerInterval(l1, h1), Self::IntegerInterval(l2, h2)) => {
                Self::IntegerInterval((*l1).min(*l2), (*h1).max(*h2))
            }
            (Self::IntegerInterval(_, _), Self::Fixnum)
            | (Self::Fixnum, Self::IntegerInterval(_, _)) => Self::Fixnum,
            (Self::Null, Self::Boolean) | (Self::Boolean, Self::Null) => Self::Boolean,
            (a, b) => {
                let mut parts = Vec::new();
                Self::flatten_into(a, &mut parts);
                Self::flatten_into(b, &mut parts);
                // Merge numeric intervals or interval+fixnum inside union parts
                let mut merged: Vec<Self> = Vec::new();
                for p in parts {
                    if let Some(pos) = merged.iter().position(|m| {
                        matches!(
                            (m, &p),
                            (Self::IntegerInterval(_, _), Self::IntegerInterval(_, _) | Self::Fixnum)
                                | (Self::Fixnum, Self::IntegerInterval(_, _))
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

    /// True if this type can be unboxed into a raw 64-bit hardware integer register!
    pub fn is_unboxed_int(&self) -> bool {
        matches!(self, Self::IntegerInterval(_, _) | Self::Fixnum)
    }
}

impl fmt::Display for LispType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bottom => write!(f, "NIL"),
            Self::IntegerInterval(lo, hi) => write!(f, "(INTEGER {lo} {hi})"),
            Self::Fixnum => write!(f, "FIXNUM"),
            Self::DoubleFloat => write!(f, "DOUBLE-FLOAT"),
            Self::SimpleArrayF64 => write!(f, "(SIMPLE-ARRAY DOUBLE-FLOAT (*))"),
            Self::Null => write!(f, "NULL"),
            Self::Cons => write!(f, "CONS"),
            Self::String => write!(f, "STRING"),
            Self::Boolean => write!(f, "BOOLEAN"),
            Self::Union(parts) => {
                write!(f, "(OR")?;
                for p in parts {
                    write!(f, " {p}")?;
                }
                write!(f, ")")
            }
            Self::Values(parts) => {
                write!(f, "(VALUES")?;
                for p in parts {
                    write!(f, " {p}")?;
                }
                write!(f, ")")
            }
            Self::Any => write!(f, "T"),
        }
    }
}

/// SSA Virtual Register ID.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct VReg(pub u32);

/// Typed SSA IR Instruction (`rucl-ir`).
#[derive(Clone, Debug, PartialEq)]
pub enum SsaInst {
    ConstInt {
        dst: VReg,
        val: i64,
    },
    ConstFloat {
        dst: VReg,
        val: f64,
    },
    Param {
        dst: VReg,
        index: usize,
        declared_ty: LispType,
    },
    /// Unboxed 64-bit integer addition (zero tag checks!)
    AddInt {
        dst: VReg,
        lhs: VReg,
        rhs: VReg,
    },
    /// Unboxed 64-bit integer subtraction
    SubInt {
        dst: VReg,
        lhs: VReg,
        rhs: VReg,
    },
    /// Unboxed 64-bit integer multiplication
    MulInt {
        dst: VReg,
        lhs: VReg,
        rhs: VReg,
    },
    /// Unboxed 64-bit IEEE-754 `f64` addition
    AddFloat {
        dst: VReg,
        lhs: VReg,
        rhs: VReg,
    },
    /// Unboxed 64-bit IEEE-754 `f64` multiplication
    MulFloat {
        dst: VReg,
        lhs: VReg,
        rhs: VReg,
    },
    Return {
        src: VReg,
    },
}

/// A compiled Typed SSA Function with inferred register types.
#[derive(Clone, Debug)]
pub struct SsaFunction {
    pub name: String,
    pub param_names: Vec<String>,
    pub insts: Vec<SsaInst>,
    pub reg_types: HashMap<VReg, LispType>,
    pub return_type: LispType,
}

impl SsaFunction {
    /// Lower a Common Lisp `(defun name (params...) (declare ...) body)` form into Typed SSA IR
    /// and run **SBCL-style Interval & Type-Lattice Propagation**!
    pub fn compile_from_sexp(src: &str) -> Result<Self, String> {
        let mut heap = Heap::new();
        let forms = Reader::read_all(src, &mut heap).map_err(|e| e.to_string())?;
        let Some(&form) = forms.first() else {
            return Err("Empty source".to_string());
        };
        let items = heap.list_to_vec(form)?;
        if items.len() < 4 {
            return Err("Expected (defun name (params...) body...)".to_string());
        }
        let fn_name = items[1].as_symbol_raw().map_or_else(
            || "ANON".to_string(),
            |s| heap.symbols.name(SymbolId(s)).to_string(),
        );

        let param_vals = heap.list_to_vec(items[2])?;
        let mut param_names = Vec::new();
        for p in param_vals {
            if let Some(s) = p.as_symbol_raw() {
                param_names.push(heap.symbols.name(SymbolId(s)).to_string());
            }
        }

        // Parse optional `(declare (type ...))` forms!
        let mut declared_types: HashMap<String, LispType> = HashMap::new();
        let mut body_start = 3;
        while body_start < items.len() {
            if let Ok(decl_list) = heap.list_to_vec(items[body_start])
                && decl_list
                    .first()
                    .and_then(|v| v.as_symbol_raw())
                    .is_some_and(|s| heap.symbols.name(SymbolId(s)) == "DECLARE")
            {
                for &spec in &decl_list[1..] {
                    Self::parse_type_declaration(spec, &heap, &mut declared_types);
                }
                body_start += 1;
            } else {
                break;
            }
        }

        let mut insts = Vec::new();
        let mut reg_types = HashMap::new();
        let mut var_to_reg = HashMap::new();
        let mut next_reg = 0_u32;

        for (idx, pname) in param_names.iter().enumerate() {
            let r = VReg(next_reg);
            next_reg += 1;
            let ty = declared_types
                .get(pname)
                .cloned()
                .unwrap_or(LispType::Fixnum);
            insts.push(SsaInst::Param {
                dst: r,
                index: idx,
                declared_ty: ty.clone(),
            });
            reg_types.insert(r, ty);
            var_to_reg.insert(pname.clone(), r);
        }

        let body_expr = items
            .get(body_start)
            .copied()
            .ok_or_else(|| "Missing function body".to_string())?;
        let ret_reg = Self::lower_expr(
            body_expr,
            &heap,
            &mut insts,
            &mut reg_types,
            &mut var_to_reg,
            &mut next_reg,
        )?;
        insts.push(SsaInst::Return { src: ret_reg });
        let return_type = reg_types.get(&ret_reg).cloned().unwrap_or(LispType::Any);

        Ok(Self {
            name: fn_name,
            param_names,
            insts,
            reg_types,
            return_type,
        })
    }

    fn parse_type_declaration(spec: Value, heap: &Heap, out: &mut HashMap<String, LispType>) {
        let Ok(parts) = heap.list_to_vec(spec) else {
            return;
        };
        if parts.len() < 3 {
            return;
        }
        let head = parts[0]
            .as_symbol_raw()
            .map_or("", |s| heap.symbols.name(SymbolId(s)));
        if head != "TYPE" {
            return;
        }
        let ty = Self::parse_lisp_type(parts[1], heap);
        for &v in &parts[2..] {
            if let Some(s) = v.as_symbol_raw() {
                out.insert(heap.symbols.name(SymbolId(s)).to_string(), ty.clone());
            }
        }
    }

    fn parse_lisp_type(ty_form: Value, heap: &Heap) -> LispType {
        if ty_form.is_nil() {
            return LispType::Bottom;
        }
        if let Some(s) = ty_form.as_symbol_raw() {
            match heap.symbols.name(SymbolId(s)) {
                "FIXNUM" | "INTEGER" => return LispType::Fixnum,
                "DOUBLE-FLOAT" | "FLOAT" => return LispType::DoubleFloat,
                "NULL" => return LispType::Null,
                "CONS" => return LispType::Cons,
                "STRING" | "SIMPLE-STRING" => return LispType::String,
                "BOOLEAN" => return LispType::Boolean,
                _ => return LispType::Any,
            }
        }
        if let Ok(items) = heap.list_to_vec(ty_form)
            && let Some(head_raw) = items.first().and_then(|v| v.as_symbol_raw())
        {
            match heap.symbols.name(SymbolId(head_raw)) {
                "INTEGER" if items.len() == 3 => {
                    if let (Some(lo), Some(hi)) = (items[1].as_fixnum(), items[2].as_fixnum()) {
                        return LispType::IntegerInterval(lo, hi);
                    }
                    return LispType::Fixnum;
                }
                "OR" => {
                    let mut acc = LispType::Bottom;
                    for &sub in &items[1..] {
                        acc = acc.join(&Self::parse_lisp_type(sub, heap));
                    }
                    return acc;
                }
                "VALUES" => {
                    let sub_tys: Vec<LispType> = items[1..]
                        .iter()
                        .map(|&s| Self::parse_lisp_type(s, heap))
                        .collect();
                    return LispType::Values(sub_tys);
                }
                _ => {}
            }
        }
        LispType::Any
    }

    fn lower_expr(
        expr: Value,
        heap: &Heap,
        insts: &mut Vec<SsaInst>,
        reg_types: &mut HashMap<VReg, LispType>,
        var_to_reg: &mut HashMap<String, VReg>,
        next_reg: &mut u32,
    ) -> Result<VReg, String> {
        if expr.is_nil() {
            let dst = VReg(*next_reg);
            *next_reg += 1;
            reg_types.insert(dst, LispType::Null);
            return Ok(dst);
        }
        match expr.tag() {
            Tag::Fixnum => {
                let n = expr.as_fixnum().unwrap();
                let dst = VReg(*next_reg);
                *next_reg += 1;
                insts.push(SsaInst::ConstInt { dst, val: n });
                // Exact singleton interval type `(integer n n)`!
                reg_types.insert(dst, LispType::IntegerInterval(n, n));
                Ok(dst)
            }
            Tag::SingleFloat | Tag::HeapNumber => {
                let f = heap.get_f64(expr).unwrap_or(0.0);
                let dst = VReg(*next_reg);
                *next_reg += 1;
                insts.push(SsaInst::ConstFloat { dst, val: f });
                reg_types.insert(dst, LispType::DoubleFloat);
                Ok(dst)
            }
            Tag::ShortStr => {
                let dst = VReg(*next_reg);
                *next_reg += 1;
                reg_types.insert(dst, LispType::String);
                Ok(dst)
            }
            Tag::Vector if expr.as_vector().is_some_and(|(k, _)| k == 1) => {
                let dst = VReg(*next_reg);
                *next_reg += 1;
                reg_types.insert(dst, LispType::String);
                Ok(dst)
            }
            Tag::Symbol => {
                let name = heap
                    .symbols
                    .name(SymbolId(expr.as_symbol_raw().unwrap()))
                    .to_string();
                if name == "T" {
                    let dst = VReg(*next_reg);
                    *next_reg += 1;
                    reg_types.insert(dst, LispType::Boolean);
                    return Ok(dst);
                }
                var_to_reg
                    .get(&name)
                    .copied()
                    .ok_or_else(|| format!("Unknown variable in SSA lowering: {name}"))
            }
            Tag::Cons => {
                let items = heap.list_to_vec(expr)?;
                let op = items
                    .first()
                    .and_then(|v| v.as_symbol_raw())
                    .map(|s| heap.symbols.name(SymbolId(s)).to_string())
                    .unwrap_or_default();
                if op == "LET" && items.len() >= 3 {
                    let mut saved = Vec::new();
                    if let Ok(bindings) = heap.list_to_vec(items[1]) {
                        for b in bindings {
                            if let Ok(pair) = heap.list_to_vec(b)
                                && pair.len() >= 2
                                && let Some(vs) = pair[0].as_symbol_raw()
                            {
                                let vname = heap.symbols.name(SymbolId(vs)).to_string();
                                let vreg = Self::lower_expr(
                                    pair[1], heap, insts, reg_types, var_to_reg, next_reg,
                                )?;
                                let prev = var_to_reg.insert(vname.clone(), vreg);
                                saved.push((vname, prev));
                            }
                        }
                    }
                    let mut last = VReg(0);
                    for &body_form in &items[2..] {
                        last = Self::lower_expr(
                            body_form, heap, insts, reg_types, var_to_reg, next_reg,
                        )?;
                    }
                    for (vname, prev) in saved.into_iter().rev() {
                        if let Some(p) = prev {
                            var_to_reg.insert(vname, p);
                        } else {
                            var_to_reg.remove(&vname);
                        }
                    }
                    return Ok(last);
                }
                if op == "IF" && (items.len() == 3 || items.len() == 4) {
                    let _cond = Self::lower_expr(
                        items[1], heap, insts, reg_types, var_to_reg, next_reg,
                    )?;
                    let then_r = Self::lower_expr(
                        items[2], heap, insts, reg_types, var_to_reg, next_reg,
                    )?;
                    let else_r = if items.len() == 4 {
                        Self::lower_expr(items[3], heap, insts, reg_types, var_to_reg, next_reg)?
                    } else {
                        let dst = VReg(*next_reg);
                        *next_reg += 1;
                        reg_types.insert(dst, LispType::Null);
                        dst
                    };
                    let then_ty = reg_types.get(&then_r).cloned().unwrap_or(LispType::Any);
                    let else_ty = reg_types.get(&else_r).cloned().unwrap_or(LispType::Any);
                    let dst = VReg(*next_reg);
                    *next_reg += 1;
                    reg_types.insert(dst, then_ty.join(&else_ty));
                    return Ok(dst);
                }
                if items.len() != 3 {
                    return Err("SSA lowering expects binary arithmetic ops".to_string());
                }
                let lhs = Self::lower_expr(items[1], heap, insts, reg_types, var_to_reg, next_reg)?;
                let rhs = Self::lower_expr(items[2], heap, insts, reg_types, var_to_reg, next_reg)?;
                let lhs_ty = reg_types.get(&lhs).cloned().unwrap_or(LispType::Any);
                let rhs_ty = reg_types.get(&rhs).cloned().unwrap_or(LispType::Any);

                let dst = VReg(*next_reg);
                *next_reg += 1;

                if lhs_ty == LispType::DoubleFloat || rhs_ty == LispType::DoubleFloat {
                    match op.as_str() {
                        "+" => insts.push(SsaInst::AddFloat { dst, lhs, rhs }),
                        "*" => insts.push(SsaInst::MulFloat { dst, lhs, rhs }),
                        _ => return Err(format!("Unsupported float op: {op}")),
                    }
                    reg_types.insert(dst, LispType::DoubleFloat);
                } else {
                    let out_ty = Self::infer_interval_arith(&op, &lhs_ty, &rhs_ty);
                    match op.as_str() {
                        "+" => insts.push(SsaInst::AddInt { dst, lhs, rhs }),
                        "-" => insts.push(SsaInst::SubInt { dst, lhs, rhs }),
                        "*" => insts.push(SsaInst::MulInt { dst, lhs, rhs }),
                        _ => return Err(format!("Unsupported int op: {op}")),
                    }
                    reg_types.insert(dst, out_ty);
                }
                Ok(dst)
            }
            _ => Err("Unsupported expression in SSA lowering".to_string()),
        }
    }

    /// SBCL-style Interval Arithmetic Type Inference!
    /// E.g., `(integer 0 100) + (integer 10 20)` -> `(integer 10 120)`.
    fn infer_interval_arith(op: &str, lhs: &LispType, rhs: &LispType) -> LispType {
        if let (LispType::IntegerInterval(l1, h1), LispType::IntegerInterval(l2, h2)) = (lhs, rhs) {
            match op {
                "+" => {
                    return LispType::IntegerInterval(
                        l1.saturating_add(*l2),
                        h1.saturating_add(*h2),
                    );
                }
                "-" => {
                    return LispType::IntegerInterval(
                        l1.saturating_sub(*h2),
                        h1.saturating_sub(*l2),
                    );
                }
                "*" => {
                    let p1 = l1.saturating_mul(*l2);
                    let p2 = l1.saturating_mul(*h2);
                    let p3 = h1.saturating_mul(*l2);
                    let p4 = h1.saturating_mul(*h2);
                    let min_p = p1.min(p2).min(p3).min(p4);
                    let max_p = p1.max(p2).max(p3).max(p4);
                    return LispType::IntegerInterval(min_p, max_p);
                }
                _ => {}
            }
        }
        LispType::Fixnum
    }

    /// Execute the unboxed SSA IR directly on 64-bit native registers!
    pub fn exec_unboxed_int(&self, args: &[i64]) -> i64 {
        let mut regs = vec![0_i64; self.reg_types.len() + 4];
        for inst in &self.insts {
            match *inst {
                SsaInst::ConstInt { dst, val } => regs[dst.0 as usize] = val,
                SsaInst::Param { dst, index, .. } => regs[dst.0 as usize] = args[index],
                SsaInst::AddInt { dst, lhs, rhs } => {
                    regs[dst.0 as usize] = regs[lhs.0 as usize].wrapping_add(regs[rhs.0 as usize]);
                }
                SsaInst::SubInt { dst, lhs, rhs } => {
                    regs[dst.0 as usize] = regs[lhs.0 as usize].wrapping_sub(regs[rhs.0 as usize]);
                }
                SsaInst::MulInt { dst, lhs, rhs } => {
                    regs[dst.0 as usize] = regs[lhs.0 as usize].wrapping_mul(regs[rhs.0 as usize]);
                }
                SsaInst::Return { src } => return regs[src.0 as usize],
                _ => {}
            }
        }
        0
    }

    /// Tier-3 AOT Compiler Backend: Emit standalone C-ABI / Rust native source for zero-overhead
    /// static linking or shared library (`.so`/`.dylib`/`.a`) generation!
    pub fn emit_c_abi_source(&self) -> String {
        let mut out = String::new();
        let c_ret = if self.return_type == LispType::DoubleFloat {
            "double"
        } else {
            "int64_t"
        };
        let params_c: Vec<String> = (0..self.param_names.len())
            .map(|i| format!("{c_ret} p{i}"))
            .collect();
        let _ = writeln!(
            out,
            "// Generated by RUCL Tier-3 AOT Compiler (Inferred Return Type: {})",
            self.return_type
        );
        let _ = writeln!(
            out,
            "extern \"C\" {c_ret} rucl_{}({}) {{",
            self.name.to_ascii_lowercase().replace('-', "_"),
            params_c.join(", ")
        );
        for inst in &self.insts {
            match *inst {
                SsaInst::ConstInt { dst, val } => {
                    let _ = writeln!(out, "    int64_t r{} = {}LL;", dst.0, val);
                }
                SsaInst::ConstFloat { dst, val } => {
                    let _ = writeln!(out, "    double r{} = {:.6};", dst.0, val);
                }
                SsaInst::Param { dst, index, .. } => {
                    let _ = writeln!(out, "    {c_ret} r{} = p{index};", dst.0);
                }
                SsaInst::AddInt { dst, lhs, rhs } | SsaInst::AddFloat { dst, lhs, rhs } => {
                    let _ = writeln!(out, "    {c_ret} r{} = r{} + r{};", dst.0, lhs.0, rhs.0);
                }
                SsaInst::SubInt { dst, lhs, rhs } => {
                    let _ = writeln!(out, "    int64_t r{} = r{} - r{};", dst.0, lhs.0, rhs.0);
                }
                SsaInst::MulInt { dst, lhs, rhs } | SsaInst::MulFloat { dst, lhs, rhs } => {
                    let _ = writeln!(out, "    {c_ret} r{} = r{} * r{};", dst.0, lhs.0, rhs.0);
                }
                SsaInst::Return { src } => {
                    let _ = writeln!(out, "    return r{};", src.0);
                }
            }
        }
        out.push_str("}\n");
        out
    }
}

/// Supported Foreign Language ABIs in RUCL's Polyglot FFI Binder.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ForeignAbi {
    /// Standard C / C++ / Zig `extern "C"` ABI (scalars passed by value, arrays by pointer).
    C,
    /// Fortran (`gfortran` / `ifort` / `F90` / `F`) ABI:
    /// ALL scalar arguments (`INTEGER`, `DOUBLE PRECISION`) are passed **by reference** (`*const i64`, `*const f64`),
    /// arrays are column-major contiguous pointers, and symbol names normalize with trailing `_`.
    Fortran,
    /// F# / .NET `NativeAOT` (`[<UnmanagedCallersOnly>]`) C-compatible ABI + `Span<T>` descriptor support.
    FSharpNativeAot,
    /// Python `PyO3` & `DLPack` / `NumPy` Zero-Copy Tensor Buffer Protocol!
    PythonDlPack,
    /// Julia (`libjulia` `jl_ptr_to_array` column-major zero-copy array bridge).
    Julia,
    /// GPU Compute Kernel (`CUDA PTX`, `ROCm HIP`, `Metal MSL`, or `WebGPU WGSL`).
    GpuKernel,
    /// WebAssembly Component Model (`WASI` / `WIT` linear memory slice).
    WasmComponent,
    /// Apache Arrow C Data Interface (Zero-copy columnar exchange with `R`, `Polars`, `DuckDB`).
    ApacheArrow,
    /// Direct zero-overhead Rust function pointer.
    Rust,
}

/// Foreign Parameter & Return Type Marshaling Descriptor.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum FfiType {
    Void,
    Int64,
    Double,
    /// Fortran pass-by-reference scalar `INTEGER*8` (`*const i64` / `*mut i64`)
    FortranIntRef,
    /// Fortran pass-by-reference scalar `DOUBLE PRECISION` (`*const f64` / `*mut f64`)
    FortranDoubleRef,
    /// Zero-copy pointer to `(simple-array double-float (*))` (`*mut f64`)
    F64ArrayPtr,
    /// UTF-8 String pointer
    CStr,
}

/// Signature of a bound foreign function (`defcfun` / `deffortran` / `deffsharp`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FfiSignature {
    pub lisp_name: String,
    pub symbol_name: String,
    pub abi: ForeignAbi,
    pub params: Vec<FfiType>,
    pub ret: FfiType,
}

impl FfiSignature {
    /// Generate the exact C / Fortran / F# header & binding stub so `ruclo build` can link
    /// any C, C++, Fortran (`.f90`), or F# (`NativeAOT`) module without `cffi-grovel`!
    pub fn emit_binding_stub(&self) -> String {
        match self.abi {
            ForeignAbi::C | ForeignAbi::Rust => {
                let ret_s = Self::c_type_name(self.ret);
                let args_s: Vec<&str> = self.params.iter().map(|&t| Self::c_type_name(t)).collect();
                format!(
                    "extern \"C\" {ret_s} {}({});",
                    self.symbol_name,
                    args_s.join(", ")
                )
            }
            ForeignAbi::Fortran => {
                // In Fortran ABI, scalars automatically become pointers (`const int64_t*`, `const double*`)!
                let ret_s = Self::c_type_name(self.ret);
                let args_s: Vec<&str> = self
                    .params
                    .iter()
                    .map(|&t| match t {
                        FfiType::Int64 | FfiType::FortranIntRef => "const int64_t*",
                        FfiType::Double | FfiType::FortranDoubleRef => "const double*",
                        FfiType::F64ArrayPtr => "double*",
                        other => Self::c_type_name(other),
                    })
                    .collect();
                let sym = if self.symbol_name.ends_with('_') {
                    self.symbol_name.clone()
                } else {
                    format!("{}_", self.symbol_name.to_ascii_lowercase())
                };
                format!(
                    "// Fortran ABI (pass-by-reference scalars, column-major arrays)\nextern \"C\" {ret_s} {sym}({});",
                    args_s.join(", ")
                )
            }
            ForeignAbi::FSharpNativeAot => {
                format!(
                    "// F# NativeAOT [<UnmanagedCallersOnly(EntryPoint = {:?})>]\nextern \"C\" {} {}({});",
                    self.symbol_name,
                    Self::c_type_name(self.ret),
                    self.symbol_name,
                    self.params
                        .iter()
                        .map(|&t| Self::c_type_name(t))
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            }
            ForeignAbi::PythonDlPack
            | ForeignAbi::Julia
            | ForeignAbi::ApacheArrow
            | ForeignAbi::WasmComponent => {
                format!(
                    "// Zero-Copy {:?} Bridge ({})\nextern \"C\" {} {}({});",
                    self.abi,
                    self.lisp_name,
                    Self::c_type_name(self.ret),
                    self.symbol_name,
                    self.params
                        .iter()
                        .map(|&t| Self::c_type_name(t))
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            }
            ForeignAbi::GpuKernel => {
                let args_s: Vec<&str> = self.params.iter().map(|&t| Self::c_type_name(t)).collect();
                format!(
                    "// GPU Compute Kernel (CUDA / Metal / WGSL)\nextern \"C\" __global__ void {}({});",
                    self.symbol_name,
                    args_s.join(", ")
                )
            }
        }
    }

    fn c_type_name(t: FfiType) -> &'static str {
        match t {
            FfiType::Void => "void",
            FfiType::Int64 => "int64_t",
            FfiType::Double => "double",
            FfiType::FortranIntRef => "const int64_t*",
            FfiType::FortranDoubleRef => "const double*",
            FfiType::F64ArrayPtr => "double*",
            FfiType::CStr => "const char*",
        }
    }
}

/// Zero-Copy Polyglot FFI Bridge for C, C++, Fortran (`BLAS`/`LAPACK`), F#, and Rust!
/// Operates directly on `Heap::as_f64_slice` (`SpecializedVector::F64`) with 0 copying and 0 boxing.
pub struct PolyglotFfi;

impl PolyglotFfi {
    /// Fortran BLAS `DDOT` equivalent: $\sum_{i=0}^{N-1} x_i y_i$ over two zero-copy Lisp `double-float` vectors!
    pub fn blas_ddot(heap: &Heap, vec_x: Value, vec_y: Value) -> Result<f64, String> {
        let xs = heap
            .as_f64_slice(vec_x)
            .ok_or_else(|| "First argument is not a (simple-array double-float (*))".to_string())?;
        let ys = heap.as_f64_slice(vec_y).ok_or_else(|| {
            "Second argument is not a (simple-array double-float (*))".to_string()
        })?;
        if xs.len() != ys.len() {
            return Err(format!(
                "BLAS DDOT length mismatch: {} vs {}",
                xs.len(),
                ys.len()
            ));
        }
        Ok(xs.iter().zip(ys.iter()).map(|(a, b)| a * b).sum())
    }

    /// Fortran BLAS `DAXPY` equivalent: $y \leftarrow a \cdot x + y$ over zero-copy Lisp arrays!
    pub fn blas_daxpy(a: f64, x: &[f64], y: &mut [f64]) {
        for (yi, &xi) in y.iter_mut().zip(x.iter()) {
            *yi = a.mul_add(xi, *yi);
        }
    }
}

#[cfg(target_arch = "aarch64")]
mod arm64;
pub mod native;
#[cfg(feature = "tier3-cranelift")]
pub mod tier3_cranelift;
pub mod x86_64;
pub use native::*;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sbcl_style_interval_type_inference_and_unboxed_ssa_execution() {
        let code = r#"
            (defun compute-score (x y)
              (declare (type (integer 0 100) x)
                       (type (integer 10 20) y))
              (+ (* x 2) y))
        "#;
        let ssa = SsaFunction::compile_from_sexp(code).unwrap();

        // Verify SBCL-grade interval propagation:
        // x in [0, 100] -> (* x 2) in [0, 200] -> (+ (* x 2) y) with y in [10, 20] -> [10, 220]!
        assert_eq!(ssa.return_type, LispType::IntegerInterval(10, 220));
        assert_eq!(ssa.return_type.to_string(), "(INTEGER 10 220)");

        // Execute unboxed SSA directly: `50 * 2 + 15 = 115`
        assert_eq!(ssa.exec_unboxed_int(&[50, 15]), 115);

        // Verify Tier-3 C-ABI AOT code generation
        let c_code = ssa.emit_c_abi_source();
        assert!(c_code.contains("extern \"C\" int64_t rucl_compute_score(int64_t p0, int64_t p1)"));
    }

    #[test]
    fn test_zero_copy_fortran_blas_ddot_and_daxpy_on_lisp_arrays() {
        let mut heap = Heap::new();
        let vx = heap.alloc_f64_vector(vec![1.0, 2.0, 3.0, 4.0]);
        let vy = heap.alloc_f64_vector(vec![10.0, 20.0, 30.0, 40.0]);

        let dot = PolyglotFfi::blas_ddot(&heap, vx, vy).unwrap();
        assert!((dot - 300.0).abs() < 1e-12);

        let mut y_buf = [1.0, 1.0, 1.0, 1.0];
        PolyglotFfi::blas_daxpy(2.5, heap.as_f64_slice(vx).unwrap(), &mut y_buf);
        assert_eq!(y_buf, [3.5, 6.0, 8.5, 11.0]);
    }

    #[test]
    fn test_polyglot_ffi_c_fortran_and_fsharp_abi_stub_generation() {
        let fortran_sig = FfiSignature {
            lisp_name: "DAXPY".to_string(),
            symbol_name: "daxpy".to_string(),
            abi: ForeignAbi::Fortran,
            params: vec![
                FfiType::FortranIntRef,
                FfiType::FortranDoubleRef,
                FfiType::F64ArrayPtr,
                FfiType::FortranIntRef,
                FfiType::F64ArrayPtr,
                FfiType::FortranIntRef,
            ],
            ret: FfiType::Void,
        };
        let stub = fortran_sig.emit_binding_stub();
        assert!(stub.contains("extern \"C\" void daxpy_(const int64_t*, const double*, double*, const int64_t*, double*, const int64_t*);"));

        let fsharp_sig = FfiSignature {
            lisp_name: "FS-PRICE-OPTION".to_string(),
            symbol_name: "fs_black_scholes".to_string(),
            abi: ForeignAbi::FSharpNativeAot,
            params: vec![FfiType::Double, FfiType::Double, FfiType::Double],
            ret: FfiType::Double,
        };
        let fs_stub = fsharp_sig.emit_binding_stub();
        assert!(fs_stub.contains("[<UnmanagedCallersOnly(EntryPoint = \"fs_black_scholes\")>]"));
        assert!(fs_stub.contains("extern \"C\" double fs_black_scholes(double, double, double);"));
    }

    #[test]
    fn rucl_jit_ssa_union_and_branch_inference() {
        let code = r#"
            (defun branch-pick (flag a)
              (declare (type (or null (integer 1 5)) a))
              (let ((b (+ 10 5)))
                (if flag
                    b
                    nil)))
        "#;
        let ssa = SsaFunction::compile_from_sexp(code).unwrap();
        assert_eq!(ssa.return_type.to_string(), "(OR (INTEGER 15 15) NULL)");
        assert_eq!(
            ssa.reg_types.get(&VReg(1)).unwrap().to_string(),
            "(OR (INTEGER 1 5) NULL)"
        );

        let val_code = r#"
            (defun multi (x)
              (declare (type (values fixnum string) x))
              x)
        "#;
        let val_ssa = SsaFunction::compile_from_sexp(val_code).unwrap();
        assert_eq!(val_ssa.return_type.to_string(), "(VALUES FIXNUM STRING)");
    }
}
