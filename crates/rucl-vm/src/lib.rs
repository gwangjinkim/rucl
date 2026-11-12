//! `rucl-vm`: ANSI Common Lisp Evaluators, All 25 Special Operators,
//! Lexical Closures, Dynamic (`special`) Variables, Multiple Return Values (`VALUES`),
//! Public-Domain/BSD Bootstrap Stdlib, Structured Agent Condition/Restart Protocol,
//! and Speculative `fork-world` Sandboxing.

use rucl_core::{Heap, HeapSnapshot, SpecializedVector, SymbolId, Tag, Value};
use rucl_reader::Reader;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

pub mod ansi_symbols;
pub mod bytecode;
pub mod ecosystem_intrinsics;
pub use bytecode::{BytecodeChunk, Op};

/// A mutable lexical binding cell so closures can mutate captured variables (`setq`)
/// with indefinite extent, as mandated by ANSI Common Lisp!
#[derive(Clone, Debug, Default)]
pub struct LexicalEnv {
    vars: Vec<(SymbolId, Rc<RefCell<Value>>)>,
    funcs: Vec<(SymbolId, Value)>,
    symbol_macros: Vec<(SymbolId, Value)>,
}

impl LexicalEnv {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn bind_var(&mut self, sym: SymbolId, val: Value) {
        self.vars.push((sym, Rc::new(RefCell::new(val))));
    }

    pub fn lookup_var(&self, sym: SymbolId) -> Option<Value> {
        for (s, cell) in self.vars.iter().rev() {
            if *s == sym {
                return Some(*cell.borrow());
            }
        }
        None
    }

    pub fn set_var(&self, sym: SymbolId, val: Value) -> bool {
        for (s, cell) in self.vars.iter().rev() {
            if *s == sym {
                *cell.borrow_mut() = val;
                return true;
            }
        }
        false
    }

    pub fn bind_func(&mut self, sym: SymbolId, func_val: Value) {
        self.funcs.push((sym, func_val));
    }

    pub fn lookup_func(&self, sym: SymbolId) -> Option<Value> {
        for (s, f) in self.funcs.iter().rev() {
            if *s == sym {
                return Some(*f);
            }
        }
        None
    }

    pub fn bind_symbol_macro(&mut self, sym: SymbolId, expansion: Value) {
        self.symbol_macros.push((sym, expansion));
    }

    pub fn lookup_symbol_macro(&self, sym: SymbolId) -> Option<Value> {
        for (s, exp) in self.symbol_macros.iter().rev() {
            if *s == sym {
                return Some(*exp);
            }
        }
        None
    }

    pub fn is_empty(&self) -> bool {
        self.vars.is_empty() && self.funcs.is_empty() && self.symbol_macros.is_empty()
    }

    pub fn var_syms(&self) -> Vec<SymbolId> {
        self.vars.iter().map(|(s, _)| *s).collect()
    }

    pub fn has_funcs_or_symbol_macros(&self) -> bool {
        !self.funcs.is_empty() || !self.symbol_macros.is_empty()
    }
}

/// Parsed Common Lisp Lambda List (`(a b &optional (c 10) &rest r &key (k 1))`),
/// including nested destructuring patterns for `defmacro` (e.g. `((var expr) &body body)`).
#[derive(Clone, Debug)]
pub enum ParamPattern {
    Symbol(SymbolId),
    Destructure(Box<LambdaList>),
}

#[derive(Clone, Debug, Default)]
pub struct LambdaList {
    pub required: Vec<ParamPattern>,
    pub optional: Vec<(SymbolId, Value, Option<SymbolId>)>,
    pub rest: Option<SymbolId>,
    pub keys: Vec<(SymbolId, SymbolId, Value)>, // (keyword_sym, var_sym, default_expr)
}

#[derive(Clone, Debug)]
pub struct Closure {
    pub name: Option<SymbolId>,
    pub params: Rc<LambdaList>,
    pub body: Rc<[Value]>,
    pub env: LexicalEnv,
    pub docstring: Option<String>,
    pub call_count: u32,
    pub compiled_bc: Option<u32>,
    /// Captured `Vm::lexical_cells` indices for Tier-1 bytecode closures.
    pub upval_cells: Vec<u32>,
}

/// CLOS / `defstruct` Class Metadata using RUCL's 24-bit inline `ClassId`.
#[derive(Clone, Debug)]
pub struct ClassMeta {
    pub id: rucl_core::ClassId,
    pub name: SymbolId,
    /// Topological Class Precedence List (CPL), starting with `self.id`, followed by superclasses.
    pub cpl: Vec<rucl_core::ClassId>,
    /// `(slot_sym, initarg_kw_opt, initform_val)`
    pub slots: Vec<(SymbolId, Option<SymbolId>, Value)>,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum MethodQualifier {
    Primary,
    Before,
    After,
    Around,
}

#[derive(Clone, Debug)]
pub struct MethodEntry {
    pub qualifier: MethodQualifier,
    pub specializer: Option<rucl_core::ClassId>,
    pub closure: Value,
}

#[derive(Clone, Debug)]
pub enum NextMethodStep {
    Closure(Value),
    CoreCombination {
        before: Vec<Value>,
        primary: Vec<Value>,
        after: Vec<Value>,
    },
}

/// CLOS Generic Function with fast inline `ClassId` method table!
#[derive(Clone, Debug)]
pub struct GenericFunction {
    pub name: SymbolId,
    pub methods: Vec<MethodEntry>,
}

pub type BuiltinFn = fn(&mut Vm, &[Value]) -> Result<Value, ControlSignal>;
pub(crate) type BcFrame = (Option<u32>, usize, usize, Option<u32>);
pub(crate) type BcStackPair = (Vec<Value>, Vec<BcFrame>);

/// Native zero-AST-overhead combinator closure (`Function` kind `4`).
#[derive(Clone, Debug)]
pub enum NativeClosure {
    Curry1 { func: Value, arg: Value },
    Curry { func: Value, fixed: Rc<[Value]> },
    RCurry1 { func: Value, arg: Value },
    RCurry { func: Value, fixed: Rc<[Value]> },
    Compose2 { outer: Value, inner: Value },
    Compose { funcs: Rc<[Value]> },
    Conjoin2 { p1: Value, p2: Value },
    Conjoin { preds: Rc<[Value]> },
    Disjoin2 { p1: Value, p2: Value },
    Disjoin { preds: Rc<[Value]> },
}

/// Non-local control transfer or structured Condition signal in the VM.
#[derive(Clone, Debug)]
pub enum ControlSignal {
    /// `(return-from block-name val)`
    ReturnFrom { name: SymbolId, value: Value },
    /// `(go tag)` inside `tagbody`
    Go { tag: Value },
    /// `(throw tag val)` inside `catch`
    Throw { tag: Value, value: Value },
    /// Structured ANSI Condition with machine-readable Restarts for AI agents!
    Condition(ConditionReport),
}

/// Machine-readable ANSI Common Lisp Condition & Restart payload.
/// Serializes directly to JSON for AI Coding Agents over MCP or `--agent-mode`!
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConditionReport {
    pub condition_type: String,
    pub message: String,
    pub form: String,
    pub restarts: Vec<RestartOption>,
    pub instance: Option<Value>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RestartOption {
    pub name: String,
    pub description: String,
}

impl ConditionReport {
    pub fn to_json(&self) -> String {
        let restarts_json: Vec<String> = self
            .restarts
            .iter()
            .map(|r| {
                format!(
                    r#"{{"id":"{}","description":"{}"}}"#,
                    r.name.replace('"', "\\\""),
                    r.description.replace('"', "\\\"")
                )
            })
            .collect();
        format!(
            r#"{{"status":"CONDITION_SIGNALED","condition_type":"{}","message":"{}","form":"{}","restarts":[{}]}}"#,
            self.condition_type.replace('"', "\\\""),
            self.message.replace('"', "\\\""),
            self.form.replace('"', "\\\""),
            restarts_json.join(",")
        )
    }
}

impl std::fmt::Display for ControlSignal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ReturnFrom { .. } => write!(f, "Unhandled RETURN-FROM"),
            Self::Go { .. } => write!(f, "Unhandled GO"),
            Self::Throw { .. } => write!(f, "Unhandled THROW"),
            Self::Condition(c) => write!(f, "{}: {}", c.condition_type, c.message),
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum SpecialOp {
    Quote,
    If,
    When,
    Unless,
    Cond,
    And,
    Or,
    Prog1,
    Return,
    Dolist,
    Dotimes,
    Progn,
    EvalWhen,
    The,
    LoadTimeValue,
    Setq,
    Let,
    LetStar,
    Lambda,
    Function,
    Defun,
    Defmacro,
    Defvar,
    Defparameter,
    Defconstant,
    Flet,
    Labels,
    Macrolet,
    SymbolMacrolet,
    Block,
    ReturnFrom,
    Tagbody,
    Go,
    Catch,
    Throw,
    UnwindProtect,
    MultipleValueCall,
    MultipleValueProg1,
    MultipleValueBind,
    MultipleValueSetq,
    MultipleValueList,
    WithSlots,
    WithInputFromString,
    WithOutputToString,
    WithOpenFile,
    Progv,
    HandlerCase,
    IgnoreErrors,
    RestartCase,
    Loop,
    Do,
    DoStar,
    Prog2,
    Psetq,
    Rotatef,
    Shiftf,
    Defstruct,
    Defclass,
    Defgeneric,
    Defmethod,
    Setf,
    Incf,
    Decf,
    Push,
    Pop,
    Case { exhaustive: bool },
    Typecase,
    DestructuringBind,
    Defpackage,
    InPackage,
    WithMutex,
    Declaim,
}

#[inline]
pub(crate) fn classify_special_op(name: &str) -> Option<SpecialOp> {
    Some(match name {
        "QUOTE" => SpecialOp::Quote,
        "IF" => SpecialOp::If,
        "WHEN" => SpecialOp::When,
        "UNLESS" => SpecialOp::Unless,
        "COND" => SpecialOp::Cond,
        "AND" => SpecialOp::And,
        "OR" => SpecialOp::Or,
        "PROG1" => SpecialOp::Prog1,
        "RETURN" => SpecialOp::Return,
        "DOLIST" => SpecialOp::Dolist,
        "DOTIMES" => SpecialOp::Dotimes,
        "PROGN" | "LOCALLY" => SpecialOp::Progn,
        "EVAL-WHEN" => SpecialOp::EvalWhen,
        "THE" => SpecialOp::The,
        "LOAD-TIME-VALUE" => SpecialOp::LoadTimeValue,
        "SETQ" => SpecialOp::Setq,
        "LET" => SpecialOp::Let,
        "LET*" => SpecialOp::LetStar,
        "LAMBDA" => SpecialOp::Lambda,
        "FUNCTION" => SpecialOp::Function,
        "DEFUN" => SpecialOp::Defun,
        "DEFMACRO" => SpecialOp::Defmacro,
        "DEFVAR" => SpecialOp::Defvar,
        "DEFPARAMETER" => SpecialOp::Defparameter,
        "DEFCONSTANT" => SpecialOp::Defconstant,
        "FLET" => SpecialOp::Flet,
        "LABELS" => SpecialOp::Labels,
        "MACROLET" => SpecialOp::Macrolet,
        "SYMBOL-MACROLET" => SpecialOp::SymbolMacrolet,
        "BLOCK" => SpecialOp::Block,
        "RETURN-FROM" => SpecialOp::ReturnFrom,
        "TAGBODY" => SpecialOp::Tagbody,
        "GO" => SpecialOp::Go,
        "CATCH" => SpecialOp::Catch,
        "THROW" => SpecialOp::Throw,
        "UNWIND-PROTECT" => SpecialOp::UnwindProtect,
        "MULTIPLE-VALUE-CALL" => SpecialOp::MultipleValueCall,
        "MULTIPLE-VALUE-PROG1" => SpecialOp::MultipleValueProg1,
        "MULTIPLE-VALUE-BIND" => SpecialOp::MultipleValueBind,
        "MULTIPLE-VALUE-SETQ" => SpecialOp::MultipleValueSetq,
        "MULTIPLE-VALUE-LIST" => SpecialOp::MultipleValueList,
        "WITH-SLOTS" => SpecialOp::WithSlots,
        "WITH-INPUT-FROM-STRING" => SpecialOp::WithInputFromString,
        "WITH-OUTPUT-TO-STRING" => SpecialOp::WithOutputToString,
        "WITH-OPEN-FILE" => SpecialOp::WithOpenFile,
        "PROGV" => SpecialOp::Progv,
        "HANDLER-CASE" => SpecialOp::HandlerCase,
        "IGNORE-ERRORS" => SpecialOp::IgnoreErrors,
        "RESTART-CASE" => SpecialOp::RestartCase,
        "LOOP" => SpecialOp::Loop,
        "DO" => SpecialOp::Do,
        "DO*" => SpecialOp::DoStar,
        "PROG2" => SpecialOp::Prog2,
        "PSETQ" | "PSETF" => SpecialOp::Psetq,
        "ROTATEF" => SpecialOp::Rotatef,
        "SHIFTF" => SpecialOp::Shiftf,
        "DEFSTRUCT" => SpecialOp::Defstruct,
        "DEFCLASS" | "DEFINE-CONDITION" => SpecialOp::Defclass,
        "DEFGENERIC" => SpecialOp::Defgeneric,
        "DEFMETHOD" => SpecialOp::Defmethod,
        "SETF" => SpecialOp::Setf,
        "INCF" => SpecialOp::Incf,
        "DECF" => SpecialOp::Decf,
        "PUSH" => SpecialOp::Push,
        "POP" => SpecialOp::Pop,
        "CASE" => SpecialOp::Case { exhaustive: false },
        "ECASE" => SpecialOp::Case { exhaustive: true },
        "TYPECASE" | "ETYPECASE" => SpecialOp::Typecase,
        "DESTRUCTURING-BIND" => SpecialOp::DestructuringBind,
        "DEFPACKAGE" => SpecialOp::Defpackage,
        "IN-PACKAGE" => SpecialOp::InPackage,
        "WITH-MUTEX" | "WITH-RECURSIVE-LOCK" => SpecialOp::WithMutex,
        "DECLAIM" => SpecialOp::Declaim,
        _ => return None,
    })
}

/// Evaluator execution policy controlled via `SB-EXT:*EVALUATOR-MODE*` and CLI flags.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum EvaluatorMode {
    /// Default RUCL hybrid mode: start closures in Tier-0 AST and auto-promote on first call.
    Auto,
    /// SBCL `:interpret`-style mode: keep uncompiled closures in Tier-0 AST without auto-promotion.
    Interpret,
    /// SBCL `:compile`-style mode: eagerly compile eligible `defun`, `lambda`, and top-level forms to Tier-1 bytecode.
    Compile,
}

/// The RUCL Virtual Machine & Compiler Environment.
#[derive(Clone)]
pub struct Vm {
    pub heap: Heap,
    pub closures: Vec<Closure>,
    pub bytecode_chunks: Vec<BytecodeChunk>,
    pub builtins: Vec<(&'static str, BuiltinFn)>,
    pub classes: Vec<ClassMeta>,
    pub class_by_name: HashMap<SymbolId, rucl_core::ClassId>,
    pub generics: Vec<GenericFunction>,
    pub accessor_slots: HashMap<SymbolId, SymbolId>,
    pub next_method_stack: Vec<(Vec<Value>, Vec<NextMethodStep>)>,
    /// User-defined reader macro character table (`set-macro-character`).
    pub reader_macros: HashMap<char, Value>,
    /// Multiple return values buffer (`(values a b c)`).
    pub multiple_values: Vec<Value>,
    /// Active dynamic restarts (`restart-case` / `with-simple-restart`).
    pub active_restarts: Vec<RestartOption>,
    /// Deterministic instruction fuel limit (`None` = unlimited, `Some(n)` = agent sandbox!).
    pub fuel_remaining: Option<u64>,
    /// Standard output capture buffer (useful for `(format nil ...)` and agent eval).
    pub stdout_capture: String,
    /// Named world snapshots for AI agent `fork-world` / `commit` / `rollback`.
    pub snapshots: HashMap<String, HeapSnapshot>,
    /// Monotonic start instant for `GET-INTERNAL-REAL-TIME` and `GET-INTERNAL-RUN-TIME`.
    pub start_instant: std::time::Instant,
    /// Cached `SB-EXT:*EVALUATOR-MODE*` symbol ID and keyword values (`:AUTO` / `:INTERPRET` / `:COMPILE`).
    evaluator_mode_sym: Option<SymbolId>,
    kw_auto: Value,
    kw_interpret: Value,
    kw_compile: Value,
    /// Packages whose pre-registered native Rust intrinsics (`kind == 1`) should not be shadowed by slow Lisp `DEFUN`s.
    pub accelerated_pkgs: Vec<rucl_core::PackageId>,
    /// Native combinator closures (`CURRY`, `RCURRY`, `COMPOSE`), indexed by `Function` kind `4`.
    pub native_closures: Vec<NativeClosure>,
    /// Cached `:SB-THREAD` keyword and `"anonymous-thread"` string for zero-alloc thread creation.
    cached_anon_thread_name: Option<Value>,
    cached_thread_tag: Option<Value>,
    /// Recycled Tier-1 VM `(stack, frames)` pairs to eliminate `Vec` heap allocation per call.
    pub(crate) bc_stack_pool: Vec<BcStackPair>,
    /// Flat internal-entry address table (`chunk_idx -> internal_entry`) for JIT `CallExtern`.
    pub(crate) jit_entries: Vec<usize>,
    /// Mutable captured lexical binding cells indexed by `BytecodeChunk` upvalues (`Op::BoxLocal`/`GetCellLocal`/`GetUpval`).
    pub(crate) lexical_cells: Vec<Value>,
}

impl Default for Vm {
    fn default() -> Self {
        Self::new()
    }
}

impl Vm {
    pub fn new() -> Self {
        let mut vm = Self {
            heap: Heap::new(),
            closures: Vec::new(),
            bytecode_chunks: Vec::new(),
            builtins: Vec::new(),
            classes: Vec::new(),
            class_by_name: HashMap::new(),
            generics: Vec::new(),
            accessor_slots: HashMap::new(),
            next_method_stack: Vec::new(),
            reader_macros: HashMap::new(),
            multiple_values: Vec::new(),
            active_restarts: vec![
                RestartOption {
                    name: "ABORT".to_string(),
                    description: "Return to top-level RUCL loop".to_string(),
                },
                RestartOption {
                    name: "USE-VALUE".to_string(),
                    description: "Supply a replacement value and resume execution".to_string(),
                },
            ],
            fuel_remaining: None,
            stdout_capture: String::new(),
            snapshots: HashMap::new(),
            start_instant: std::time::Instant::now(),
            evaluator_mode_sym: None,
            kw_auto: Value::NIL,
            kw_interpret: Value::NIL,
            kw_compile: Value::NIL,
            accelerated_pkgs: Vec::new(),
            native_closures: Vec::new(),
            cached_anon_thread_name: None,
            cached_thread_tag: None,
            bc_stack_pool: Vec::new(),
            jit_entries: Vec::new(),
            lexical_cells: Vec::new(),
        };
        vm.heap.symbols.current_pkg = vm.heap.symbols.cl_pkg;
        vm.register_core_primitives();
        vm.load_bootstrap_stdlib();
        vm.register_all_978_ansi_symbols();
        vm.heap.symbols.current_pkg = vm.heap.symbols.cl_user_pkg;
        vm
    }

    /// Return the active evaluator mode from `SB-EXT:*EVALUATOR-MODE*` (`:AUTO` default).
    #[inline]
    pub fn evaluator_mode(&self) -> EvaluatorMode {
        let Some(sym) = self.evaluator_mode_sym else {
            return EvaluatorMode::Auto;
        };
        let val = self.heap.symbols.get(sym).value;
        if val == self.kw_interpret {
            EvaluatorMode::Interpret
        } else if val == self.kw_compile {
            EvaluatorMode::Compile
        } else {
            EvaluatorMode::Auto
        }
    }

    /// Update `SB-EXT:*EVALUATOR-MODE*` programmatically (e.g. from `--interpret` / `--compile`).
    pub fn set_evaluator_mode(&mut self, mode: EvaluatorMode) {
        if let Some(sym) = self.evaluator_mode_sym {
            self.heap.symbols.get_mut(sym).value = match mode {
                EvaluatorMode::Auto => self.kw_auto,
                EvaluatorMode::Interpret => self.kw_interpret,
                EvaluatorMode::Compile => self.kw_compile,
            };
        }
    }

    /// Eagerly compile an eligible closure when `SB-EXT:*EVALUATOR-MODE*` is `:COMPILE`.
    #[inline]
    fn maybe_compile_closure_eager(&mut self, fn_val: Value) {
        if self.evaluator_mode() == EvaluatorMode::Compile
            && let Some((0, c_idx)) = fn_val.as_function()
        {
            let _ = self.compile_closure_idx(c_idx as usize);
        }
    }

    /// Compile an explicit `(compile target &optional definition)` call per ANSI CL.
    fn compile_definition(
        &mut self,
        target: Value,
        def: Option<Value>,
    ) -> Result<Value, ControlSignal> {
        if let Some(def) = def {
            let name_sym_opt = target
                .as_symbol_raw()
                .filter(|_| !target.is_nil())
                .map(SymbolId);
            let mut env = LexicalEnv::new();
            let fn_val = if let Some(cid) = def.as_cons()
                && self
                    .heap
                    .conses
                    .car(cid)
                    .as_symbol_raw()
                    .is_some_and(|s| self.heap.symbols.name(SymbolId(s)) == "LAMBDA")
            {
                self.make_closure(name_sym_opt, self.heap.conses.cdr(cid), &env)?
            } else if def.tag() == Tag::Function {
                def
            } else {
                self.eval(def, &mut env)?
            };
            let compiled_fn = if let Some((0, c_idx)) = fn_val.as_function()
                && let Some(bc_idx) = self.compile_closure_idx(c_idx as usize)?
            {
                Value::from_function(2, bc_idx)
            } else {
                fn_val
            };
            let result = if let Some(fn_sym) = name_sym_opt {
                let entry = self.heap.symbols.get_mut(fn_sym);
                entry.function = compiled_fn;
                entry.is_macro = false;
                target
            } else {
                compiled_fn
            };
            self.multiple_values = vec![result, Value::NIL, Value::NIL];
            return Ok(result);
        }
        if let Some(sym_raw) = target.as_symbol_raw() {
            let fn_val = self.heap.symbols.get(SymbolId(sym_raw)).function;
            if let Some((0, c_idx)) = fn_val.as_function() {
                let _ = self.compile_closure_idx(c_idx as usize)?;
            }
        } else if let Some((0, c_idx)) = target.as_function() {
            let _ = self.compile_closure_idx(c_idx as usize)?;
        }
        self.multiple_values = vec![target, Value::NIL, Value::NIL];
        Ok(target)
    }

    /// Expand any user-registered `set-macro-character` reader macros in `src`.
    pub fn preprocess_reader_macros(&mut self, src: &str) -> Result<String, ControlSignal> {
        if self.reader_macros.is_empty() {
            return Ok(src.to_string());
        }
        let chars: Vec<char> = src.chars().collect();
        let mut out = String::with_capacity(src.len());
        let mut i = 0;
        let mut in_string = false;
        while i < chars.len() {
            let c = chars[i];
            if in_string {
                out.push(c);
                if c == '\\' && i + 1 < chars.len() {
                    i += 1;
                    out.push(chars[i]);
                } else if c == '"' {
                    in_string = false;
                }
                i += 1;
                continue;
            }
            if c == '"' {
                in_string = true;
                out.push(c);
                i += 1;
                continue;
            }
            if c == '#' && i + 1 < chars.len() && chars[i + 1] == '\\' {
                // Character literal `#\...`: do not trigger reader macro on the literal character!
                out.push(c);
                out.push(chars[i + 1]);
                i += 2;
                if i < chars.len() {
                    out.push(chars[i]);
                    i += 1;
                }
                continue;
            }
            if let Some(&macro_fn) = self.reader_macros.get(&c) {
                i += 1;
                let start = i;
                while i < chars.len()
                    && !chars[i].is_whitespace()
                    && chars[i] != ')'
                    && chars[i] != '('
                {
                    i += 1;
                }
                let token_str: String = chars[start..i].iter().collect();
                let stream_val = self.heap.alloc_str(&token_str);
                let ch_val = Value::from_char(c);
                let mut env = LexicalEnv::new();
                let expanded = self.apply_function(macro_fn, &[stream_val, ch_val], &mut env)?;
                out.push_str(&self.heap.prin1(expanded));
                continue;
            }
            out.push(c);
            i += 1;
        }
        Ok(out)
    }

    /// Evaluate a single top-level form under the active `SB-EXT:*EVALUATOR-MODE*`.
    pub fn eval_toplevel(&mut self, raw_form: Value) -> Result<Value, ControlSignal> {
        let mut env = LexicalEnv::new();
        if self.evaluator_mode() != EvaluatorMode::Compile {
            return self.eval(raw_form, &mut env);
        }
        let form = self.macroexpand(raw_form, &mut env)?;
        if let Some(cid) = form.as_cons() {
            let head = self.heap.conses.car(cid);
            if let Some(sym_raw) = head.as_symbol_raw() {
                let name = self.heap.symbols.name(SymbolId(sym_raw));
                if name == "PROGN" {
                    let mut cur = self.heap.conses.cdr(cid);
                    let mut last = Value::NIL;
                    while let Some(sub_cid) = cur.as_cons() {
                        let sub_form = self.heap.conses.car(sub_cid);
                        last = self.eval_toplevel(sub_form)?;
                        cur = self.heap.conses.cdr(sub_cid);
                    }
                    return Ok(last);
                }
                if !matches!(
                    name,
                    "DEFUN"
                        | "DEFMACRO"
                        | "DEFVAR"
                        | "DEFPARAMETER"
                        | "DEFCONSTANT"
                        | "DEFPACKAGE"
                        | "IN-PACKAGE"
                        | "DEFSTRUCT"
                        | "DEFCLASS"
                        | "DEFINE-CONDITION"
                        | "DEFGENERIC"
                        | "DEFMETHOD"
                ) {
                    match self.compile_toplevel_form_pure(form) {
                        Ok(chunk) => return self.exec_bytecode(&chunk, &[]),
                        Err(ControlSignal::Condition(ref rep))
                            if rep.condition_type == "COMPILE-BAILOUT" => {}
                        Err(other) => return Err(other),
                    }
                }
            }
        }
        self.eval(form, &mut env)
    }

    /// Parse & evaluate a string of Common Lisp code, returning the last value.
    /// Reads and evaluates form-by-form so `(in-package ...)` and `defpackage`
    /// take effect immediately for subsequent forms in the same file/string!
    pub fn eval_str(&mut self, src: &str) -> Result<Value, ControlSignal> {
        let processed = self.preprocess_reader_macros(src)?;
        let mut reader = Reader::new(&processed);
        let mut last = Value::NIL;
        while let Some(form) = reader
            .read_next(&mut self.heap)
            .map_err(|e| self.make_error("READER-ERROR", &e.to_string(), Value::NIL))?
        {
            last = self.eval_toplevel(form)?;
        }
        Ok(last)
    }

    /// Zero-Boilerplate Rust Embedding: Register any native Rust closure or function directly
    /// as a callable Common Lisp symbol!
    pub fn register_rust_fn(&mut self, name: &'static str, func: BuiltinFn) {
        self.def_builtin(name, func);
    }

    /// Evaluate a string inside an isolated, fuel-bounded Agent Sandbox!
    /// If an error or fuel exhaustion occurs, the heap is automatically rolled back.
    pub fn eval_sandboxed(
        &mut self,
        src: &str,
        max_steps: u64,
        commit_on_success: bool,
    ) -> Result<Value, ConditionReport> {
        let snap = self.heap.snapshot();
        let prev_fuel = self.fuel_remaining;
        self.fuel_remaining = Some(max_steps);
        let res = self.eval_str(src);
        self.fuel_remaining = prev_fuel;

        match res {
            Ok(val) => {
                if !commit_on_success {
                    // Notice: if we rollback, only immediates/symbols remain valid unless promoted,
                    // so for read-only queries we format or keep immediate.
                    self.heap.rollback(snap);
                }
                Ok(val)
            }
            Err(sig) => {
                self.heap.rollback(snap);
                match sig {
                    ControlSignal::Condition(rep) => Err(rep),
                    other => Err(ConditionReport {
                        condition_type: "CONTROL-ERROR".to_string(),
                        message: other.to_string(),
                        form: src.to_string(),
                        restarts: self.active_restarts.clone(),
                        instance: None,
                    }),
                }
            }
        }
    }

    pub fn make_error(&self, kind: &str, msg: &str, form: Value) -> ControlSignal {
        ControlSignal::Condition(ConditionReport {
            condition_type: kind.to_string(),
            message: msg.to_string(),
            form: self.heap.prin1(form),
            restarts: self.active_restarts.clone(),
            instance: None,
        })
    }

    #[inline]
    fn tick_fuel(&mut self, form: Value) -> Result<(), ControlSignal> {
        if let Some(rem) = &mut self.fuel_remaining {
            if *rem == 0 {
                return Err(self.make_error(
                    "RESOURCE-LIMIT-EXCEEDED",
                    "Agent sandbox instruction fuel limit exhausted",
                    form,
                ));
            }
            *rem -= 1;
        }
        Ok(())
    }

    /// Expand macros at top level (`macroexpand-1` loop).
    pub fn macroexpand(
        &mut self,
        mut form: Value,
        env: &mut LexicalEnv,
    ) -> Result<Value, ControlSignal> {
        while let Some(cid) = form.as_cons() {
            let head = self.heap.conses.car(cid);
            if let Some(sym_raw) = head.as_symbol_raw() {
                let sym = SymbolId(sym_raw);
                let entry = self.heap.symbols.get(sym);
                if entry.is_macro && entry.function != Value::UNBOUND {
                    let macro_fn = entry.function;
                    let raw_args = self
                        .heap
                        .list_to_vec(self.heap.conses.cdr(cid))
                        .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
                    form = self.apply_function(macro_fn, &raw_args, env)?;
                    continue;
                }
            }
            break;
        }
        Ok(form)
    }

    /// Core evaluator supporting all 25 ANSI Common Lisp Special Operators + Macros + Function Calls.
    pub fn eval(&mut self, form: Value, env: &mut LexicalEnv) -> Result<Value, ControlSignal> {
        self.tick_fuel(form)?;
        // Default single-value return clears previous `multiple_values` unless a form sets them
        self.multiple_values.clear();

        match form.tag() {
            Tag::Fixnum
            | Tag::Char
            | Tag::SingleFloat
            | Tag::ShortStr
            | Tag::Vector
            | Tag::Function
            | Tag::Instance
            | Tag::HeapNumber => Ok(form),

            Tag::Symbol => {
                let sym = SymbolId(form.as_symbol_raw().unwrap());
                if sym.0 == 0 {
                    return Ok(Value::NIL);
                }
                if sym.0 == 1 {
                    return Ok(Value::T);
                }
                let entry = self.heap.symbols.get(sym);
                if entry.is_constant {
                    return Ok(entry.value);
                }
                // If NOT proclaimed special, check lexical environment and symbol-macros first
                if !entry.is_special {
                    if let Some(val) = env.lookup_var(sym) {
                        return Ok(val);
                    }
                    if let Some(exp) = env.lookup_symbol_macro(sym) {
                        return self.eval(exp, env);
                    }
                }
                let val = self.heap.symbols.get(sym).value;
                if val == Value::UNBOUND {
                    Err(self.make_error(
                        "UNBOUND-VARIABLE",
                        &format!("The variable {} is unbound.", self.heap.symbols.name(sym)),
                        form,
                    ))
                } else {
                    Ok(val)
                }
            }

            Tag::Cons => {
                let cid = form.as_cons().unwrap();
                let head = self.heap.conses.car(cid);
                let tail = self.heap.conses.cdr(cid);

                // Support `((lambda (x) ...) arg)` lambda forms directly in car position!
                if let Some(head_cid) = head.as_cons() {
                    let head_op = self.heap.conses.car(head_cid);
                    if let Some(s) = head_op.as_symbol_raw()
                        && self.heap.symbols.name(SymbolId(s)) == "LAMBDA"
                    {
                        let closure_val =
                            self.make_closure(None, self.heap.conses.cdr(head_cid), env)?;
                        self.maybe_compile_closure_eager(closure_val);
                        return self.apply_call_list(closure_val, tail, env, form);
                    }
                }

                let Some(sym_raw) = head.as_symbol_raw() else {
                    return Err(self.make_error(
                        "PROGRAM-ERROR",
                        &format!("Illegal function call head: {}", self.heap.prin1(head)),
                        form,
                    ));
                };
                let sym = SymbolId(sym_raw);
                let op_kind = classify_special_op(self.heap.symbols.name(sym));

                // 1. Check 25 ANSI Special Operators (+ essential core macros) without heap String alloc
                match op_kind {
                    Some(SpecialOp::Quote) => {
                        let args = self
                            .heap
                            .list_to_vec(tail)
                            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
                        if args.len() != 1 {
                            return Err(self.make_error(
                                "PROGRAM-ERROR",
                                "QUOTE requires exactly 1 argument",
                                form,
                            ));
                        }
                        Ok(args[0])
                    }
                    Some(SpecialOp::If) => {
                        let Some(c0) = tail.as_cons() else {
                            return Err(self.make_error(
                                "PROGRAM-ERROR",
                                "IF requires 2 or 3 arguments",
                                form,
                            ));
                        };
                        let test_expr = self.heap.conses.car(c0);
                        let r0 = self.heap.conses.cdr(c0);
                        let Some(c1) = r0.as_cons() else {
                            return Err(self.make_error(
                                "PROGRAM-ERROR",
                                "IF requires 2 or 3 arguments",
                                form,
                            ));
                        };
                        let then_expr = self.heap.conses.car(c1);
                        let r1 = self.heap.conses.cdr(c1);
                        let else_expr = if let Some(c2) = r1.as_cons() {
                            if !self.heap.conses.cdr(c2).is_nil() {
                                return Err(self.make_error(
                                    "PROGRAM-ERROR",
                                    "IF requires 2 or 3 arguments",
                                    form,
                                ));
                            }
                            Some(self.heap.conses.car(c2))
                        } else if r1.is_nil() {
                            None
                        } else {
                            return Err(self.make_error(
                                "PROGRAM-ERROR",
                                "Expected proper list",
                                form,
                            ));
                        };
                        if self.eval(test_expr, env)?.is_truthy() {
                            self.eval(then_expr, env)
                        } else if let Some(el) = else_expr {
                            self.eval(el, env)
                        } else {
                            Ok(Value::NIL)
                        }
                    }
                    Some(SpecialOp::When) => {
                        if tail.is_nil() {
                            return Ok(Value::NIL);
                        }
                        let Some(c0) = tail.as_cons() else {
                            return Err(self.make_error(
                                "PROGRAM-ERROR",
                                "Expected proper list",
                                form,
                            ));
                        };
                        let test_expr = self.heap.conses.car(c0);
                        let body = self.heap.conses.cdr(c0);
                        if self.eval(test_expr, env)?.is_truthy() {
                            self.eval_progn(body, env)
                        } else {
                            Ok(Value::NIL)
                        }
                    }
                    Some(SpecialOp::Unless) => {
                        if tail.is_nil() {
                            return Ok(Value::NIL);
                        }
                        let Some(c0) = tail.as_cons() else {
                            return Err(self.make_error(
                                "PROGRAM-ERROR",
                                "Expected proper list",
                                form,
                            ));
                        };
                        let test_expr = self.heap.conses.car(c0);
                        let body = self.heap.conses.cdr(c0);
                        if self.eval(test_expr, env)?.is_nil() {
                            self.eval_progn(body, env)
                        } else {
                            Ok(Value::NIL)
                        }
                    }
                    Some(SpecialOp::Cond) => {
                        let clauses = self
                            .heap
                            .list_to_vec(tail)
                            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
                        for clause in clauses {
                            let parts = self
                                .heap
                                .list_to_vec(clause)
                                .map_err(|m| self.make_error("PROGRAM-ERROR", &m, clause))?;
                            if parts.is_empty() {
                                continue;
                            }
                            let test_val = self.eval(parts[0], env)?;
                            if test_val.is_truthy() {
                                return if parts.len() == 1 {
                                    Ok(test_val)
                                } else {
                                    self.eval_body(&parts[1..], env)
                                };
                            }
                        }
                        Ok(Value::NIL)
                    }
                    Some(SpecialOp::And) => {
                        let args = self
                            .heap
                            .list_to_vec(tail)
                            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
                        let mut last = Value::T;
                        for a in args {
                            last = self.eval(a, env)?;
                            if last.is_nil() {
                                return Ok(Value::NIL);
                            }
                        }
                        Ok(last)
                    }
                    Some(SpecialOp::Or) => {
                        let args = self
                            .heap
                            .list_to_vec(tail)
                            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
                        for a in args {
                            let v = self.eval(a, env)?;
                            if v.is_truthy() {
                                return Ok(v);
                            }
                        }
                        Ok(Value::NIL)
                    }
                    Some(SpecialOp::Prog1) => {
                        let args = self
                            .heap
                            .list_to_vec(tail)
                            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
                        if args.is_empty() {
                            return Ok(Value::NIL);
                        }
                        let first = self.eval(args[0], env)?;
                        let _ = self.eval_body(&args[1..], env)?;
                        Ok(first)
                    }
                    Some(SpecialOp::Return) => {
                        let args = self
                            .heap
                            .list_to_vec(tail)
                            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
                        let val = if let Some(&expr) = args.first() {
                            self.eval(expr, env)?
                        } else {
                            Value::NIL
                        };
                        Err(ControlSignal::ReturnFrom {
                            name: SymbolId(0),
                            value: val,
                        })
                    }
                    Some(SpecialOp::Dolist) => {
                        let (var_sym, list_expr, result_form, body) =
                            self.unpack_loop_header(tail, form)?;
                        let list_val = self.eval(list_expr, env)?;
                        let saved_vars_len = env.vars.len();
                        let cell = Rc::new(RefCell::new(Value::NIL));
                        env.vars.push((var_sym, Rc::clone(&cell)));
                        let mut cur = list_val;
                        while let Some(cid) = cur.as_cons() {
                            let item = self.heap.conses.car(cid);
                            let next = self.heap.conses.cdr(cid);
                            *cell.borrow_mut() = item;
                            match self.eval_progn(body, env) {
                                Ok(_) => {}
                                Err(ControlSignal::ReturnFrom { name, value }) if name.0 == 0 => {
                                    env.vars.truncate(saved_vars_len);
                                    return Ok(value);
                                }
                                Err(other) => {
                                    env.vars.truncate(saved_vars_len);
                                    return Err(other);
                                }
                            }
                            cur = next;
                        }
                        if !cur.is_nil() {
                            env.vars.truncate(saved_vars_len);
                            return Err(self.make_error(
                                "TYPE-ERROR",
                                "Expected proper list",
                                list_val,
                            ));
                        }
                        *cell.borrow_mut() = Value::NIL;
                        let res = if let Some(rf) = result_form {
                            self.eval(rf, env)
                        } else {
                            Ok(Value::NIL)
                        };
                        env.vars.truncate(saved_vars_len);
                        res
                    }
                    Some(SpecialOp::Dotimes) => {
                        let (var_sym, count_expr, result_form, body) =
                            self.unpack_loop_header(tail, form)?;
                        let count = self.eval(count_expr, env)?.as_fixnum().unwrap_or(0).max(0);
                        let saved_vars_len = env.vars.len();
                        let cell = Rc::new(RefCell::new(Value::from_fixnum(0)));
                        env.vars.push((var_sym, Rc::clone(&cell)));
                        for i in 0..count {
                            *cell.borrow_mut() = Value::from_fixnum(i);
                            match self.eval_progn(body, env) {
                                Ok(_) => {}
                                Err(ControlSignal::ReturnFrom { name, value }) if name.0 == 0 => {
                                    env.vars.truncate(saved_vars_len);
                                    return Ok(value);
                                }
                                Err(other) => {
                                    env.vars.truncate(saved_vars_len);
                                    return Err(other);
                                }
                            }
                        }
                        *cell.borrow_mut() = Value::from_fixnum(count);
                        let res = if let Some(rf) = result_form {
                            self.eval(rf, env)
                        } else {
                            Ok(Value::NIL)
                        };
                        env.vars.truncate(saved_vars_len);
                        res
                    }
                    Some(SpecialOp::Progn) => self.eval_progn(tail, env),
                    Some(SpecialOp::EvalWhen) => {
                        let args = self
                            .heap
                            .list_to_vec(tail)
                            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
                        if args.is_empty() {
                            return Ok(Value::NIL);
                        }
                        self.eval_body(&args[1..], env)
                    }
                    Some(SpecialOp::The) => {
                        // `(the type-spec expr)`
                        let args = self
                            .heap
                            .list_to_vec(tail)
                            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
                        if args.len() != 2 {
                            return Err(self.make_error(
                                "PROGRAM-ERROR",
                                "THE requires 2 arguments",
                                form,
                            ));
                        }
                        self.eval(args[1], env)
                    }
                    Some(SpecialOp::LoadTimeValue) => {
                        let args = self
                            .heap
                            .list_to_vec(tail)
                            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
                        if args.is_empty() {
                            return Err(self.make_error(
                                "PROGRAM-ERROR",
                                "LOAD-TIME-VALUE requires at least 1 argument",
                                form,
                            ));
                        }
                        self.eval(args[0], env)
                    }
                    Some(SpecialOp::Setq) => self.eval_setq(tail, env, form),
                    Some(SpecialOp::Let) => self.eval_let(tail, env, false, form),
                    Some(SpecialOp::LetStar) => self.eval_let(tail, env, true, form),
                    Some(SpecialOp::Lambda) => {
                        let closure_val = self.make_closure(None, tail, env)?;
                        self.maybe_compile_closure_eager(closure_val);
                        Ok(closure_val)
                    }
                    Some(SpecialOp::Function) => self.eval_function_special(tail, env, form),
                    Some(SpecialOp::Defun) => self.eval_defun(tail, env, form),
                    Some(SpecialOp::Defmacro) => self.eval_defmacro(tail, env, form),
                    Some(SpecialOp::Defvar | SpecialOp::Defparameter) => {
                        let is_defparameter = op_kind == Some(SpecialOp::Defparameter);
                        self.eval_defvar(tail, env, is_defparameter, form)
                    }
                    Some(SpecialOp::Defconstant) => {
                        let parts = self
                            .heap
                            .list_to_vec(tail)
                            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
                        let sym = SymbolId(parts[0].as_symbol_raw().unwrap_or(0));
                        let val = self.eval(parts[1], env)?;
                        let entry = self.heap.symbols.get_mut(sym);
                        entry.value = val;
                        entry.is_constant = true;
                        entry.is_special = true;
                        Ok(parts[0])
                    }
                    Some(SpecialOp::Flet) => self.eval_flet_or_labels(tail, env, false, form),
                    Some(SpecialOp::Labels) => self.eval_flet_or_labels(tail, env, true, form),
                    Some(SpecialOp::Macrolet) => self.eval_macrolet(tail, env, form),
                    Some(SpecialOp::SymbolMacrolet) => {
                        let args = self
                            .heap
                            .list_to_vec(tail)
                            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
                        if args.is_empty() {
                            return Ok(Value::NIL);
                        }
                        let mut sub_env = env.clone();
                        let specs = self
                            .heap
                            .list_to_vec(args[0])
                            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, args[0]))?;
                        for spec in specs {
                            let pair = self
                                .heap
                                .list_to_vec(spec)
                                .map_err(|m| self.make_error("PROGRAM-ERROR", &m, spec))?;
                            if pair.len() == 2
                                && let Some(s) = pair[0].as_symbol_raw()
                            {
                                sub_env.bind_symbol_macro(SymbolId(s), pair[1]);
                            }
                        }
                        self.eval_body(&args[1..], &mut sub_env)
                    }
                    Some(SpecialOp::Block) => self.eval_block(tail, env, form),
                    Some(SpecialOp::ReturnFrom) => self.eval_return_from(tail, env, form),
                    Some(SpecialOp::Tagbody) => self.eval_tagbody(tail, env, form),
                    Some(SpecialOp::Go) => {
                        let args = self
                            .heap
                            .list_to_vec(tail)
                            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
                        if args.len() != 1 {
                            return Err(self.make_error(
                                "PROGRAM-ERROR",
                                "GO requires 1 tag",
                                form,
                            ));
                        }
                        Err(ControlSignal::Go { tag: args[0] })
                    }
                    Some(SpecialOp::Catch) => self.eval_catch(tail, env, form),
                    Some(SpecialOp::Throw) => {
                        let args = self
                            .heap
                            .list_to_vec(tail)
                            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
                        if args.len() != 2 {
                            return Err(self.make_error(
                                "PROGRAM-ERROR",
                                "THROW requires 2 arguments (tag value)",
                                form,
                            ));
                        }
                        let tag = self.eval(args[0], env)?;
                        let value = self.eval(args[1], env)?;
                        Err(ControlSignal::Throw { tag, value })
                    }
                    Some(SpecialOp::UnwindProtect) => self.eval_unwind_protect(tail, env, form),
                    Some(SpecialOp::MultipleValueCall) => {
                        self.eval_multiple_value_call(tail, env, form)
                    }
                    Some(SpecialOp::MultipleValueProg1) => {
                        self.eval_multiple_value_prog1(tail, env, form)
                    }
                    Some(SpecialOp::MultipleValueBind) => {
                        self.eval_multiple_value_bind(tail, env, form)
                    }
                    Some(SpecialOp::MultipleValueSetq) => {
                        let args = self
                            .heap
                            .list_to_vec(tail)
                            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
                        let vars = self
                            .heap
                            .list_to_vec(args[0])
                            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, args[0]))?;
                        let primary = self.eval(args[1], env)?;
                        let vals = if self.multiple_values.is_empty() {
                            vec![primary]
                        } else {
                            std::mem::take(&mut self.multiple_values)
                        };
                        let quote_sym = self.heap.symbols.intern_cl("QUOTE");
                        for (i, &v_place) in vars.iter().enumerate() {
                            let val = vals.get(i).copied().unwrap_or(Value::NIL);
                            let quoted = self.heap.list(&[quote_sym, val]);
                            let setf_tail = self.heap.list(&[v_place, quoted]);
                            let _ = self.eval_setf(setf_tail, env, form)?;
                        }
                        Ok(primary)
                    }
                    Some(SpecialOp::MultipleValueList) => {
                        let args = self
                            .heap
                            .list_to_vec(tail)
                            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
                        let primary = self.eval(args[0], env)?;
                        if self.multiple_values.is_empty() {
                            Ok(self.heap.list(&[primary]))
                        } else {
                            let vals = std::mem::take(&mut self.multiple_values);
                            Ok(self.heap.list(&vals))
                        }
                    }
                    Some(SpecialOp::WithSlots) => {
                        let args = self
                            .heap
                            .list_to_vec(tail)
                            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
                        let slot_syms = self
                            .heap
                            .list_to_vec(args[0])
                            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, args[0]))?;
                        let inst = self.eval(args[1], env)?;
                        let quote_sym = self.heap.symbols.intern_cl("QUOTE");
                        let sv_sym = self.heap.symbols.intern_cl("SLOT-VALUE");
                        let quoted_inst = self.heap.list(&[quote_sym, inst]);
                        let mut sub_env = env.clone();
                        for s_val in slot_syms {
                            if let Some(s_raw) = s_val.as_symbol_raw() {
                                let quoted_slot = self.heap.list(&[quote_sym, s_val]);
                                let expansion = self.heap.list(&[sv_sym, quoted_inst, quoted_slot]);
                                sub_env.bind_symbol_macro(SymbolId(s_raw), expansion);
                            }
                        }
                        self.eval_body(&args[2..], &mut sub_env)
                    }
                    Some(SpecialOp::WithInputFromString) => {
                        let args = self
                            .heap
                            .list_to_vec(tail)
                            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
                        let spec = self
                            .heap
                            .list_to_vec(args[0])
                            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, args[0]))?;
                        let stream_sym = SymbolId(spec[0].as_symbol_raw().unwrap_or(0));
                        let str_val = self.eval(spec[1], env)?;
                        let init_s = self.heap.get_str(str_val).unwrap_or_default();
                        let stream_idx = self.heap.vectors.len() as u32;
                        self.heap.vectors.push(SpecializedVector::String(init_s));
                        let stream_val = Value::from_vector(1, stream_idx);
                        let mut sub_env = env.clone();
                        sub_env.bind_var(stream_sym, stream_val);
                        self.eval_body(&args[1..], &mut sub_env)
                    }
                    Some(SpecialOp::WithOutputToString) => {
                        let args = self
                            .heap
                            .list_to_vec(tail)
                            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
                        let spec = self
                            .heap
                            .list_to_vec(args[0])
                            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, args[0]))?;
                        let stream_sym = SymbolId(spec[0].as_symbol_raw().unwrap_or(0));
                        let stream_idx = self.heap.vectors.len() as u32;
                        self.heap
                            .vectors
                            .push(SpecializedVector::String(String::new()));
                        let stream_val = Value::from_vector(1, stream_idx);
                        let mut sub_env = env.clone();
                        sub_env.bind_var(stream_sym, stream_val);
                        let _ = self.eval_body(&args[1..], &mut sub_env)?;
                        let content = match &self.heap.vectors[stream_idx as usize] {
                            SpecializedVector::String(s) => s.clone(),
                            _ => String::new(),
                        };
                        Ok(self.heap.alloc_str(&content))
                    }
                    Some(SpecialOp::WithOpenFile) => {
                        let args = self
                            .heap
                            .list_to_vec(tail)
                            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
                        let spec = self
                            .heap
                            .list_to_vec(args[0])
                            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, args[0]))?;
                        let stream_sym = SymbolId(spec[0].as_symbol_raw().unwrap_or(0));
                        let path_val = self.eval(spec[1], env)?;
                        let path_str = self.heap.get_str(path_val).ok_or_else(|| {
                            self.make_error("TYPE-ERROR", "Expected path string", path_val)
                        })?;
                        let mut is_output = false;
                        for pair in spec[2..].chunks(2) {
                            if pair.len() == 2 && self.designator_str(pair[0]) == "DIRECTION" {
                                is_output = self.designator_str(pair[1]) == "OUTPUT";
                            }
                        }
                        let initial_buf = if is_output {
                            String::new()
                        } else {
                            std::fs::read_to_string(&path_str)
                                .map_err(|e| self.make_error("FILE-ERROR", &e.to_string(), form))?
                        };
                        let stream_idx = self.heap.vectors.len() as u32;
                        self.heap
                            .vectors
                            .push(SpecializedVector::String(initial_buf));
                        let stream_val = Value::from_vector(1, stream_idx);
                        let mut sub_env = env.clone();
                        sub_env.bind_var(stream_sym, stream_val);
                        let res = self.eval_body(&args[1..], &mut sub_env)?;
                        if is_output
                            && let SpecializedVector::String(s) =
                                &self.heap.vectors[stream_idx as usize]
                        {
                            std::fs::write(&path_str, s)
                                .map_err(|e| self.make_error("FILE-ERROR", &e.to_string(), form))?;
                        }
                        Ok(res)
                    }
                    Some(SpecialOp::Progv) => self.eval_progv(tail, env, form),
                    Some(SpecialOp::HandlerCase) => self.eval_handler_case(tail, env, form),
                    Some(SpecialOp::IgnoreErrors) => {
                        let args = self
                            .heap
                            .list_to_vec(tail)
                            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
                        match self.eval_body(&args, env) {
                            Ok(v) => Ok(v),
                            Err(ControlSignal::Condition(_)) => Ok(Value::NIL),
                            Err(other) => Err(other),
                        }
                    }
                    Some(SpecialOp::RestartCase) => self.eval_restart_case(tail, env, form),
                    Some(SpecialOp::Loop) => self.eval_loop(tail, env, form),
                    Some(SpecialOp::Do | SpecialOp::DoStar) => {
                        let is_star = op_kind == Some(SpecialOp::DoStar);
                        self.eval_do(tail, env, is_star, form)
                    }
                    Some(SpecialOp::Prog2) => {
                        let args = self
                            .heap
                            .list_to_vec(tail)
                            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
                        if args.len() < 2 {
                            return Err(self.make_error(
                                "PROGRAM-ERROR",
                                "PROG2 requires at least 2 forms",
                                form,
                            ));
                        }
                        let _ = self.eval(args[0], env)?;
                        let second = self.eval(args[1], env)?;
                        let _ = self.eval_body(&args[2..], env)?;
                        Ok(second)
                    }
                    Some(SpecialOp::Psetq) => {
                        let args = self
                            .heap
                            .list_to_vec(tail)
                            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
                        let mut evaluated = Vec::new();
                        for pair in args.chunks(2) {
                            if pair.len() == 2 {
                                evaluated.push((pair[0], self.eval(pair[1], env)?));
                            }
                        }
                        let quote_sym = self.heap.symbols.intern_cl("QUOTE");
                        for (place, val) in evaluated {
                            let quoted = self.heap.list(&[quote_sym, val]);
                            let setf_tail = self.heap.list(&[place, quoted]);
                            let _ = self.eval_setf(setf_tail, env, form)?;
                        }
                        Ok(Value::NIL)
                    }
                    Some(SpecialOp::Rotatef) => {
                        let places = self
                            .heap
                            .list_to_vec(tail)
                            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
                        if places.len() >= 2 {
                            let mut vals = Vec::with_capacity(places.len());
                            for &p in &places {
                                vals.push(self.eval(p, env)?);
                            }
                            let quote_sym = self.heap.symbols.intern_cl("QUOTE");
                            for i in 0..places.len() {
                                let next_val = vals[(i + 1) % vals.len()];
                                let quoted = self.heap.list(&[quote_sym, next_val]);
                                let setf_tail = self.heap.list(&[places[i], quoted]);
                                let _ = self.eval_setf(setf_tail, env, form)?;
                            }
                        }
                        Ok(Value::NIL)
                    }
                    Some(SpecialOp::Shiftf) => {
                        let args = self
                            .heap
                            .list_to_vec(tail)
                            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
                        if args.len() < 2 {
                            return Err(self.make_error(
                                "PROGRAM-ERROR",
                                "SHIFTF requires at least 2 arguments",
                                form,
                            ));
                        }
                        let mut vals = Vec::with_capacity(args.len());
                        for &a in &args {
                            vals.push(self.eval(a, env)?);
                        }
                        let first_old = vals[0];
                        let quote_sym = self.heap.symbols.intern_cl("QUOTE");
                        for i in 0..args.len() - 1 {
                            let quoted = self.heap.list(&[quote_sym, vals[i + 1]]);
                            let setf_tail = self.heap.list(&[args[i], quoted]);
                            let _ = self.eval_setf(setf_tail, env, form)?;
                        }
                        Ok(first_old)
                    }
                    Some(SpecialOp::Defstruct) => self.eval_defstruct(tail, env, form),
                    Some(SpecialOp::Defclass) => self.eval_defclass(tail, env, form),
                    Some(SpecialOp::Defgeneric) => self.eval_defgeneric(tail, form),
                    Some(SpecialOp::Defmethod) => self.eval_defmethod(tail, env, form),
                    Some(SpecialOp::Setf) => self.eval_setf(tail, env, form),
                    Some(SpecialOp::Incf) => self.eval_incf_decf(tail, env, 1, form),
                    Some(SpecialOp::Decf) => self.eval_incf_decf(tail, env, -1, form),
                    Some(SpecialOp::Push) => self.eval_push(tail, env, form),
                    Some(SpecialOp::Pop) => self.eval_pop(tail, env, form),
                    Some(SpecialOp::Case { exhaustive }) => {
                        self.eval_case(tail, env, exhaustive, form)
                    }
                    Some(SpecialOp::Declaim) => Ok(Value::NIL),
                    Some(SpecialOp::Typecase) => self.eval_typecase(tail, env, form),
                    Some(SpecialOp::DestructuringBind) => {
                        self.eval_destructuring_bind(tail, env, form)
                    }
                    Some(SpecialOp::Defpackage) => self.eval_defpackage(tail, form),
                    Some(SpecialOp::InPackage) => self.eval_in_package(tail, form),
                    Some(SpecialOp::WithMutex) => {
                        if tail.is_nil() {
                            return Ok(Value::NIL);
                        }
                        let Some(c0) = tail.as_cons() else {
                            return Err(self.make_error(
                                "PROGRAM-ERROR",
                                "Expected proper list",
                                form,
                            ));
                        };
                        let spec = self.heap.conses.car(c0);
                        let body = self.heap.conses.cdr(c0);
                        if let Some(scid) = spec.as_cons() {
                            let mutex_expr = self.heap.conses.car(scid);
                            let _ = self.eval(mutex_expr, env)?;
                        } else if !spec.is_nil() {
                            return Err(self.make_error(
                                "PROGRAM-ERROR",
                                "Expected lock spec list",
                                spec,
                            ));
                        }
                        self.eval_progn(body, env)
                    }
                    None => {
                        // 2. Check if `sym` is a Macro
                        if self.heap.symbols.get(sym).is_macro {
                            let expanded = self.macroexpand(form, env)?;
                            return self.eval(expanded, env);
                        }

                        // 3. Normal function call (check lexical `flet`/`labels` first, then global `SymbolEntry::function`)
                        let func_val = if let Some(local_fn) = env.lookup_func(sym) {
                            local_fn
                        } else {
                            let g_fn = self.heap.symbols.get(sym).function;
                            if g_fn == Value::UNBOUND {
                                let missing_name = self.heap.symbols.name(sym).to_string();
                                return Err(self.make_error(
                                    "UNDEFINED-FUNCTION",
                                    &format!("The function {missing_name} is undefined."),
                                    form,
                                ));
                            }
                            g_fn
                        };

                        self.apply_call_list(func_val, tail, env, form)
                    }
                }
            }
            Tag::Unbound => Err(self.make_error("UNBOUND-VALUE", "Encountered #<UNBOUND>", form)),
        }
    }

    fn apply_call_list(
        &mut self,
        func_val: Value,
        tail: Value,
        env: &mut LexicalEnv,
        form: Value,
    ) -> Result<Value, ControlSignal> {
        let mut arg_forms = [Value::NIL; 8];
        let mut count = 0usize;
        let mut cur = tail;
        while let Some(cid) = cur.as_cons() {
            if count == 8 {
                let rest = self
                    .heap
                    .list_to_vec(tail)
                    .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
                let mut args = Vec::with_capacity(rest.len());
                for a in rest {
                    args.push(self.eval(a, env)?);
                }
                return self.apply_function(func_val, &args, env);
            }
            arg_forms[count] = self.heap.conses.car(cid);
            count += 1;
            cur = self.heap.conses.cdr(cid);
        }
        if !cur.is_nil() {
            return Err(self.make_error("PROGRAM-ERROR", "Improper argument list", form));
        }
        let mut args = [Value::NIL; 8];
        for i in 0..count {
            args[i] = self.eval(arg_forms[i], env)?;
        }
        self.apply_function(func_val, &args[..count], env)
    }

    pub fn eval_progn(
        &mut self,
        list: Value,
        env: &mut LexicalEnv,
    ) -> Result<Value, ControlSignal> {
        let forms = self
            .heap
            .list_to_vec(list)
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, list))?;
        self.eval_body(&forms, env)
    }

    pub fn eval_body(
        &mut self,
        forms: &[Value],
        env: &mut LexicalEnv,
    ) -> Result<Value, ControlSignal> {
        let mut last = Value::NIL;
        for &f in forms {
            // Skip `(declare ...)` declarations inside function/let bodies
            if let Some(cid) = f.as_cons() {
                if let Some(s) = self.heap.conses.car(cid).as_symbol_raw() {
                    if self.heap.symbols.name(SymbolId(s)) == "DECLARE" {
                        continue;
                    }
                }
            }
            last = self.eval(f, env)?;
        }
        Ok(last)
    }

    fn unpack_loop_header(
        &self,
        tail: Value,
        form: Value,
    ) -> Result<(SymbolId, Value, Option<Value>, Value), ControlSignal> {
        let Some(c0) = tail.as_cons() else {
            return Err(self.make_error("PROGRAM-ERROR", "Loop missing header spec", form));
        };
        let spec = self.heap.conses.car(c0);
        let body = self.heap.conses.cdr(c0);
        let Some(s0) = spec.as_cons() else {
            return Err(self.make_error("PROGRAM-ERROR", "Invalid loop spec", spec));
        };
        let var_sym = SymbolId(self.heap.conses.car(s0).as_symbol_raw().unwrap_or(0));
        let s_rest = self.heap.conses.cdr(s0);
        let Some(s1) = s_rest.as_cons() else {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                "Loop spec missing bound expression",
                spec,
            ));
        };
        let bound_expr = self.heap.conses.car(s1);
        let result_form = self
            .heap
            .conses
            .cdr(s1)
            .as_cons()
            .map(|s2| self.heap.conses.car(s2));
        Ok((var_sym, bound_expr, result_form, body))
    }

    fn eval_setq(
        &mut self,
        tail: Value,
        env: &mut LexicalEnv,
        form: Value,
    ) -> Result<Value, ControlSignal> {
        let mut cur = tail;
        let mut last = Value::NIL;
        while let Some(c0) = cur.as_cons() {
            let sym_val = self.heap.conses.car(c0);
            let Some(sym_raw) = sym_val.as_symbol_raw() else {
                return Err(self.make_error("PROGRAM-ERROR", "SETQ target must be a symbol", form));
            };
            let rest = self.heap.conses.cdr(c0);
            let Some(c1) = rest.as_cons() else {
                return Err(self.make_error(
                    "PROGRAM-ERROR",
                    "SETQ requires an even number of arguments",
                    form,
                ));
            };
            let sym = SymbolId(sym_raw);
            if self.heap.symbols.get(sym).is_constant {
                return Err(self.make_error(
                    "PROGRAM-ERROR",
                    &format!("Cannot modify constant {}", self.heap.symbols.name(sym)),
                    form,
                ));
            }
            let val_expr = self.heap.conses.car(c1);
            let next = self.heap.conses.cdr(c1);
            let val = self.eval(val_expr, env)?;
            self.set_symbol_var(sym, val, env);
            last = val;
            cur = next;
        }
        if !cur.is_nil() {
            return Err(self.make_error("PROGRAM-ERROR", "Expected proper list in SETQ", form));
        }
        Ok(last)
    }

    fn eval_let(
        &mut self,
        tail: Value,
        env: &mut LexicalEnv,
        sequential: bool,
        form: Value,
    ) -> Result<Value, ControlSignal> {
        let args = self
            .heap
            .list_to_vec(tail)
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
        if args.is_empty() {
            return Err(self.make_error("PROGRAM-ERROR", "LET missing bindings list", form));
        }
        let bindings = self
            .heap
            .list_to_vec(args[0])
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;

        let saved_vars_len = env.vars.len();
        let mut dynamic_restores: Vec<(SymbolId, Value)> = Vec::new();

        if sequential {
            for b in bindings {
                let (sym, init_expr) = match self.parse_let_binding(b, form) {
                    Ok(pair) => pair,
                    Err(e) => {
                        env.vars.truncate(saved_vars_len);
                        return Err(e);
                    }
                };
                let val = match self.eval(init_expr, env) {
                    Ok(v) => v,
                    Err(e) => {
                        env.vars.truncate(saved_vars_len);
                        return Err(e);
                    }
                };
                if self.heap.symbols.get(sym).is_special {
                    let old_val = self.heap.symbols.get(sym).value;
                    dynamic_restores.push((sym, old_val));
                    self.heap.symbols.get_mut(sym).value = val;
                } else {
                    env.bind_var(sym, val);
                }
            }
        } else {
            let mut evaluated = Vec::with_capacity(bindings.len());
            for b in bindings {
                let (sym, init_expr) = self.parse_let_binding(b, form)?;
                let val = self.eval(init_expr, env)?;
                evaluated.push((sym, val));
            }
            for (sym, val) in evaluated {
                if self.heap.symbols.get(sym).is_special {
                    let old_val = self.heap.symbols.get(sym).value;
                    dynamic_restores.push((sym, old_val));
                    self.heap.symbols.get_mut(sym).value = val;
                } else {
                    env.bind_var(sym, val);
                }
            }
        }

        let result = self.eval_body(&args[1..], env);
        env.vars.truncate(saved_vars_len);
        // Always unwind dynamic (`special`) variable bindings!
        for (sym, old_val) in dynamic_restores.into_iter().rev() {
            self.heap.symbols.get_mut(sym).value = old_val;
        }
        result
    }

    fn parse_let_binding(&self, b: Value, form: Value) -> Result<(SymbolId, Value), ControlSignal> {
        if let Some(s) = b.as_symbol_raw() {
            Ok((SymbolId(s), Value::NIL))
        } else if b.is_cons() {
            let parts = self
                .heap
                .list_to_vec(b)
                .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
            if parts.is_empty() || parts.len() > 2 {
                return Err(self.make_error("PROGRAM-ERROR", "Invalid LET binding", b));
            }
            let Some(s) = parts[0].as_symbol_raw() else {
                return Err(self.make_error("PROGRAM-ERROR", "LET variable must be a symbol", b));
            };
            let init = if parts.len() == 2 {
                parts[1]
            } else {
                Value::NIL
            };
            Ok((SymbolId(s), init))
        } else {
            Err(self.make_error("PROGRAM-ERROR", "Invalid LET binding", b))
        }
    }

    fn eval_function_special(
        &mut self,
        tail: Value,
        env: &mut LexicalEnv,
        form: Value,
    ) -> Result<Value, ControlSignal> {
        let args = self
            .heap
            .list_to_vec(tail)
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
        if args.len() != 1 {
            return Err(self.make_error("PROGRAM-ERROR", "FUNCTION requires 1 argument", form));
        }
        let target = args[0];
        if let Some(sym_raw) = target.as_symbol_raw() {
            let sym = SymbolId(sym_raw);
            if let Some(local_fn) = env.lookup_func(sym) {
                return Ok(local_fn);
            }
            let g_fn = self.heap.symbols.get(sym).function;
            if g_fn == Value::UNBOUND {
                return Err(self.make_error(
                    "UNDEFINED-FUNCTION",
                    &format!("The function {} is undefined.", self.heap.symbols.name(sym)),
                    form,
                ));
            }
            Ok(g_fn)
        } else if let Some(cid) = target.as_cons() {
            let head = self.heap.conses.car(cid);
            if let Some(s) = head.as_symbol_raw() {
                if self.heap.symbols.name(SymbolId(s)) == "LAMBDA" {
                    let closure_val = self.make_closure(None, self.heap.conses.cdr(cid), env)?;
                    self.maybe_compile_closure_eager(closure_val);
                    return Ok(closure_val);
                }
            }
            Err(self.make_error("PROGRAM-ERROR", "Invalid FUNCTION designator", form))
        } else {
            Err(self.make_error("PROGRAM-ERROR", "Invalid FUNCTION designator", form))
        }
    }

    fn make_closure(
        &mut self,
        name: Option<SymbolId>,
        lambda_tail: Value,
        env: &LexicalEnv,
    ) -> Result<Value, ControlSignal> {
        let Some(cid) = lambda_tail.as_cons() else {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                "LAMBDA missing parameter list",
                lambda_tail,
            ));
        };
        let params_form = self.heap.conses.car(cid);
        let params = Rc::new(self.parse_lambda_list(params_form)?);
        let mut body = self
            .heap
            .list_to_vec(self.heap.conses.cdr(cid))
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, lambda_tail))?;
        let mut docstring = None;
        if body.len() > 1
            && let Some(doc) = self.heap.get_str(body[0])
        {
            docstring = Some(doc);
            body.remove(0);
        }
        let idx = self.closures.len() as u32;
        self.closures.push(Closure {
            name,
            params,
            body: Rc::from(body),
            env: env.clone(),
            docstring,
            call_count: 0,
            compiled_bc: None,
            upval_cells: Vec::new(),
        });
        Ok(Value::from_function(0, idx))
    }

    fn parse_lambda_list(&mut self, list: Value) -> Result<LambdaList, ControlSignal> {
        if list.is_nil() {
            return Ok(LambdaList::default());
        }
        let items = self
            .heap
            .list_to_vec(list)
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, list))?;
        let mut required = Vec::new();
        let mut optional = Vec::new();
        let mut rest = None;
        let mut keys = Vec::new();

        #[derive(PartialEq)]
        enum Mode {
            Req,
            Opt,
            Rest,
            Key,
        }
        let mut mode = Mode::Req;

        for item in items {
            if let Some(s) = item.as_symbol_raw() {
                let sym = SymbolId(s);
                match self.heap.symbols.name(sym) {
                    "&OPTIONAL" => {
                        mode = Mode::Opt;
                        continue;
                    }
                    "&REST" | "&BODY" => {
                        mode = Mode::Rest;
                        continue;
                    }
                    "&KEY" => {
                        mode = Mode::Key;
                        continue;
                    }
                    "&AUX" | "&ALLOW-OTHER-KEYS" => continue,
                    _ => {}
                }
                match mode {
                    Mode::Req => required.push(ParamPattern::Symbol(sym)),
                    Mode::Opt => optional.push((sym, Value::NIL, None)),
                    Mode::Rest => {
                        rest = Some(sym);
                        mode = Mode::Key;
                    }
                    Mode::Key => {
                        let kw_name = self.heap.symbols.name(sym).to_string();
                        let kw_sym = self
                            .heap
                            .symbols
                            .intern_in(self.heap.symbols.keyword_pkg, &kw_name);
                        keys.push((kw_sym, sym, Value::NIL));
                    }
                }
            } else if item.is_cons() {
                if mode == Mode::Req {
                    // Nested macro destructuring pattern: `((var expr) &body body)`
                    let sub_ll = self.parse_lambda_list(item)?;
                    required.push(ParamPattern::Destructure(Box::new(sub_ll)));
                    continue;
                }
                let spec = self
                    .heap
                    .list_to_vec(item)
                    .map_err(|m| self.make_error("PROGRAM-ERROR", &m, item))?;
                let Some(s) = spec[0].as_symbol_raw() else {
                    return Err(self.make_error("PROGRAM-ERROR", "Invalid parameter spec", item));
                };
                let sym = SymbolId(s);
                let default_expr = if spec.len() >= 2 { spec[1] } else { Value::NIL };
                let supplied_p = if spec.len() >= 3 {
                    spec[2].as_symbol_raw().map(SymbolId)
                } else {
                    None
                };
                if mode == Mode::Opt {
                    optional.push((sym, default_expr, supplied_p));
                } else if mode == Mode::Key {
                    let kw_name = self.heap.symbols.name(sym).to_string();
                    let kw_sym = self
                        .heap
                        .symbols
                        .intern_in(self.heap.symbols.keyword_pkg, &kw_name);
                    keys.push((kw_sym, sym, default_expr));
                }
            }
        }

        Ok(LambdaList {
            required,
            optional,
            rest,
            keys,
        })
    }

    fn eval_defun(
        &mut self,
        tail: Value,
        env: &mut LexicalEnv,
        form: Value,
    ) -> Result<Value, ControlSignal> {
        let parts = self
            .heap
            .list_to_vec(tail)
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
        if parts.len() < 2 {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                "DEFUN requires name and lambda-list",
                form,
            ));
        }
        let Some(name_raw) = parts[0].as_symbol_raw() else {
            return Err(self.make_error("PROGRAM-ERROR", "DEFUN name must be a symbol", form));
        };
        let name_sym = SymbolId(name_raw);
        let existing = self.heap.symbols.get(name_sym);
        if self.accelerated_pkgs.contains(&existing.package)
            && existing.function.as_function().is_some_and(|(k, _)| k == 1)
        {
            return Ok(parts[0]);
        }
        let lambda_tail = self.heap.cdr(tail).unwrap_or(Value::NIL);
        let closure_val = self.make_closure(Some(name_sym), lambda_tail, env)?;
        let entry = self.heap.symbols.get_mut(name_sym);
        entry.function = closure_val;
        entry.is_macro = false;
        self.maybe_compile_closure_eager(closure_val);
        Ok(parts[0])
    }

    fn eval_defmacro(
        &mut self,
        tail: Value,
        env: &mut LexicalEnv,
        form: Value,
    ) -> Result<Value, ControlSignal> {
        let parts = self
            .heap
            .list_to_vec(tail)
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
        if parts.len() < 2 {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                "DEFMACRO requires name and lambda-list",
                form,
            ));
        }
        let Some(name_raw) = parts[0].as_symbol_raw() else {
            return Err(self.make_error("PROGRAM-ERROR", "DEFMACRO name must be a symbol", form));
        };
        let name_sym = SymbolId(name_raw);
        let lambda_tail = self.heap.cdr(tail).unwrap_or(Value::NIL);
        let closure_val = self.make_closure(Some(name_sym), lambda_tail, env)?;
        let entry = self.heap.symbols.get_mut(name_sym);
        entry.function = closure_val;
        entry.is_macro = true;
        Ok(parts[0])
    }

    fn eval_defvar(
        &mut self,
        tail: Value,
        env: &mut LexicalEnv,
        always_assign: bool,
        form: Value,
    ) -> Result<Value, ControlSignal> {
        let parts = self
            .heap
            .list_to_vec(tail)
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
        if parts.is_empty() {
            return Err(self.make_error("PROGRAM-ERROR", "DEFVAR requires a variable name", form));
        }
        let Some(sym_raw) = parts[0].as_symbol_raw() else {
            return Err(self.make_error("PROGRAM-ERROR", "DEFVAR target must be a symbol", form));
        };
        let sym = SymbolId(sym_raw);
        self.heap.symbols.get_mut(sym).is_special = true;
        if parts.len() >= 2 && (always_assign || self.heap.symbols.get(sym).value == Value::UNBOUND)
        {
            let val = self.eval(parts[1], env)?;
            self.heap.symbols.get_mut(sym).value = val;
        }
        Ok(parts[0])
    }

    fn eval_flet_or_labels(
        &mut self,
        tail: Value,
        env: &mut LexicalEnv,
        is_labels: bool,
        form: Value,
    ) -> Result<Value, ControlSignal> {
        let args = self
            .heap
            .list_to_vec(tail)
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
        if args.is_empty() {
            return Ok(Value::NIL);
        }
        let defs = self
            .heap
            .list_to_vec(args[0])
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;

        let mut new_env = env.clone();
        let mut created = Vec::new();

        for def in defs {
            let def_parts = self
                .heap
                .list_to_vec(def)
                .map_err(|m| self.make_error("PROGRAM-ERROR", &m, def))?;
            if def_parts.len() < 2 {
                return Err(self.make_error(
                    "PROGRAM-ERROR",
                    "Invalid FLET/LABELS definition",
                    def,
                ));
            }
            let Some(fn_sym_raw) = def_parts[0].as_symbol_raw() else {
                return Err(self.make_error(
                    "PROGRAM-ERROR",
                    "Function name must be a symbol",
                    def,
                ));
            };
            let fn_sym = SymbolId(fn_sym_raw);
            let lambda_tail = self.heap.cdr(def).unwrap_or(Value::NIL);
            let closure_val = self.make_closure(Some(fn_sym), lambda_tail, &new_env)?;
            if is_labels {
                new_env.bind_func(fn_sym, closure_val);
            }
            created.push((fn_sym, closure_val));
        }

        if is_labels {
            // Backpatch closure environments so mutually recursive `labels` functions see each other!
            for &(_, closure_val) in &created {
                if let Some((0, idx)) = closure_val.as_function() {
                    self.closures[idx as usize].env = new_env.clone();
                }
            }
        } else {
            for (fn_sym, closure_val) in created {
                new_env.bind_func(fn_sym, closure_val);
            }
        }

        self.eval_body(&args[1..], &mut new_env)
    }

    fn eval_macrolet(
        &mut self,
        tail: Value,
        env: &mut LexicalEnv,
        form: Value,
    ) -> Result<Value, ControlSignal> {
        let args = self
            .heap
            .list_to_vec(tail)
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
        if args.is_empty() {
            return Ok(Value::NIL);
        }
        let defs = self
            .heap
            .list_to_vec(args[0])
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
        let mut saved = Vec::new();
        for def in defs {
            let def_parts = self
                .heap
                .list_to_vec(def)
                .map_err(|m| self.make_error("PROGRAM-ERROR", &m, def))?;
            let Some(sym_raw) = def_parts[0].as_symbol_raw() else {
                continue;
            };
            let sym = SymbolId(sym_raw);
            let prev_fn = self.heap.symbols.get(sym).function;
            let prev_mac = self.heap.symbols.get(sym).is_macro;
            saved.push((sym, prev_fn, prev_mac));
            let lambda_tail = self.heap.cdr(def).unwrap_or(Value::NIL);
            let cval = self.make_closure(Some(sym), lambda_tail, env)?;
            let entry = self.heap.symbols.get_mut(sym);
            entry.function = cval;
            entry.is_macro = true;
        }
        let res = self.eval_body(&args[1..], env);
        for (sym, prev_fn, prev_mac) in saved.into_iter().rev() {
            let entry = self.heap.symbols.get_mut(sym);
            entry.function = prev_fn;
            entry.is_macro = prev_mac;
        }
        res
    }

    fn eval_block(
        &mut self,
        tail: Value,
        env: &mut LexicalEnv,
        form: Value,
    ) -> Result<Value, ControlSignal> {
        let args = self
            .heap
            .list_to_vec(tail)
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
        if args.is_empty() {
            return Err(self.make_error("PROGRAM-ERROR", "BLOCK requires a block name", form));
        }
        let Some(sym_raw) = args[0].as_symbol_raw() else {
            return Err(self.make_error("PROGRAM-ERROR", "BLOCK name must be a symbol", form));
        };
        let block_name = SymbolId(sym_raw);
        match self.eval_body(&args[1..], env) {
            Ok(v) => Ok(v),
            Err(ControlSignal::ReturnFrom { name, value }) if name == block_name => Ok(value),
            Err(other) => Err(other),
        }
    }

    fn eval_return_from(
        &mut self,
        tail: Value,
        env: &mut LexicalEnv,
        form: Value,
    ) -> Result<Value, ControlSignal> {
        let args = self
            .heap
            .list_to_vec(tail)
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
        if args.is_empty() || args.len() > 2 {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                "RETURN-FROM requires 1 or 2 arguments",
                form,
            ));
        }
        let Some(sym_raw) = args[0].as_symbol_raw() else {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                "RETURN-FROM block name must be a symbol",
                form,
            ));
        };
        let value = if args.len() == 2 {
            self.eval(args[1], env)?
        } else {
            Value::NIL
        };
        Err(ControlSignal::ReturnFrom {
            name: SymbolId(sym_raw),
            value,
        })
    }

    fn eval_tagbody(
        &mut self,
        tail: Value,
        env: &mut LexicalEnv,
        form: Value,
    ) -> Result<Value, ControlSignal> {
        let items = self
            .heap
            .list_to_vec(tail)
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
        let mut tag_positions = HashMap::new();
        for (idx, &item) in items.iter().enumerate() {
            if item.is_symbol() || item.is_fixnum() {
                tag_positions.insert(item, idx);
            }
        }
        let mut pc = 0;
        while pc < items.len() {
            let item = items[pc];
            if item.is_cons() {
                match self.eval(item, env) {
                    Ok(_) => pc += 1,
                    Err(ControlSignal::Go { tag }) => {
                        if let Some(&target_pc) = tag_positions.get(&tag) {
                            pc = target_pc + 1;
                        } else {
                            return Err(ControlSignal::Go { tag });
                        }
                    }
                    Err(other) => return Err(other),
                }
            } else {
                pc += 1;
            }
        }
        Ok(Value::NIL)
    }

    fn eval_catch(
        &mut self,
        tail: Value,
        env: &mut LexicalEnv,
        form: Value,
    ) -> Result<Value, ControlSignal> {
        let args = self
            .heap
            .list_to_vec(tail)
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
        if args.is_empty() {
            return Err(self.make_error("PROGRAM-ERROR", "CATCH requires a tag", form));
        }
        let catch_tag = self.eval(args[0], env)?;
        match self.eval_body(&args[1..], env) {
            Ok(v) => Ok(v),
            Err(ControlSignal::Throw { tag, value }) if tag == catch_tag => Ok(value),
            Err(other) => Err(other),
        }
    }

    fn eval_unwind_protect(
        &mut self,
        tail: Value,
        env: &mut LexicalEnv,
        form: Value,
    ) -> Result<Value, ControlSignal> {
        let args = self
            .heap
            .list_to_vec(tail)
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
        if args.is_empty() {
            return Ok(Value::NIL);
        }
        let protected_res = self.eval(args[0], env);
        let saved_mv = self.multiple_values.clone();
        // Always run cleanup forms even if `protected_res` triggered `return-from`, `go`, `throw`, or `error`!
        let _ = self.eval_body(&args[1..], env)?;
        self.multiple_values = saved_mv;
        protected_res
    }

    fn eval_multiple_value_call(
        &mut self,
        tail: Value,
        env: &mut LexicalEnv,
        form: Value,
    ) -> Result<Value, ControlSignal> {
        let args = self
            .heap
            .list_to_vec(tail)
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
        if args.is_empty() {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                "MULTIPLE-VALUE-CALL requires a function argument",
                form,
            ));
        }
        let func = self.eval(args[0], env)?;
        let mut all_args = Vec::new();
        for &arg_form in &args[1..] {
            let primary = self.eval(arg_form, env)?;
            if self.multiple_values.is_empty() {
                all_args.push(primary);
            } else {
                all_args.append(&mut self.multiple_values);
            }
        }
        self.apply_function(func, &all_args, env)
    }

    fn eval_multiple_value_prog1(
        &mut self,
        tail: Value,
        env: &mut LexicalEnv,
        form: Value,
    ) -> Result<Value, ControlSignal> {
        let args = self
            .heap
            .list_to_vec(tail)
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
        if args.is_empty() {
            return Ok(Value::NIL);
        }
        let first = self.eval(args[0], env)?;
        let saved_mv = self.multiple_values.clone();
        let _ = self.eval_body(&args[1..], env)?;
        self.multiple_values = saved_mv;
        Ok(first)
    }

    fn eval_multiple_value_bind(
        &mut self,
        tail: Value,
        env: &mut LexicalEnv,
        form: Value,
    ) -> Result<Value, ControlSignal> {
        let args = self
            .heap
            .list_to_vec(tail)
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
        if args.len() < 2 {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                "MULTIPLE-VALUE-BIND requires vars and values-form",
                form,
            ));
        }
        let var_list = self
            .heap
            .list_to_vec(args[0])
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
        let primary = self.eval(args[1], env)?;
        let vals = if self.multiple_values.is_empty() {
            vec![primary]
        } else {
            std::mem::take(&mut self.multiple_values)
        };

        let saved_vars_len = env.vars.len();
        for (i, v_sym) in var_list.iter().enumerate() {
            if let Some(s) = v_sym.as_symbol_raw() {
                let bound_val = vals.get(i).copied().unwrap_or(Value::NIL);
                env.bind_var(SymbolId(s), bound_val);
            }
        }
        let res = self.eval_body(&args[2..], env);
        env.vars.truncate(saved_vars_len);
        res
    }

    fn eval_progv(
        &mut self,
        tail: Value,
        env: &mut LexicalEnv,
        form: Value,
    ) -> Result<Value, ControlSignal> {
        let args = self
            .heap
            .list_to_vec(tail)
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
        if args.len() < 2 {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                "PROGV requires symbols and values",
                form,
            ));
        }
        let syms_list = self.eval(args[0], env)?;
        let vals_list = self.eval(args[1], env)?;
        let syms = self
            .heap
            .list_to_vec(syms_list)
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
        let vals = self
            .heap
            .list_to_vec(vals_list)
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;

        let mut saved = Vec::new();
        for (i, s_val) in syms.iter().enumerate() {
            if let Some(s_raw) = s_val.as_symbol_raw() {
                let sym = SymbolId(s_raw);
                let prev_val = self.heap.symbols.get(sym).value;
                let prev_spec = self.heap.symbols.get(sym).is_special;
                saved.push((sym, prev_val, prev_spec));
                let entry = self.heap.symbols.get_mut(sym);
                entry.is_special = true;
                entry.value = vals.get(i).copied().unwrap_or(Value::UNBOUND);
            }
        }
        let res = self.eval_body(&args[2..], env);
        for (sym, prev_val, prev_spec) in saved.into_iter().rev() {
            let entry = self.heap.symbols.get_mut(sym);
            entry.value = prev_val;
            entry.is_special = prev_spec;
        }
        res
    }

    fn eval_handler_case(
        &mut self,
        tail: Value,
        env: &mut LexicalEnv,
        form: Value,
    ) -> Result<Value, ControlSignal> {
        let args = self
            .heap
            .list_to_vec(tail)
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
        if args.is_empty() {
            return Ok(Value::NIL);
        }
        match self.eval(args[0], env) {
            Ok(v) => Ok(v),
            Err(ControlSignal::Condition(rep)) => {
                for &clause in &args[1..] {
                    let parts = self
                        .heap
                        .list_to_vec(clause)
                        .map_err(|m| self.make_error("PROGRAM-ERROR", &m, clause))?;
                    if parts.len() < 2 {
                        continue;
                    }
                    let Some(type_raw) = parts[0].as_symbol_raw() else {
                        continue;
                    };
                    let type_name = self.heap.symbols.name(SymbolId(type_raw));
                    if type_name == "ERROR"
                        || type_name == "CONDITION"
                        || type_name == "T"
                        || type_name == rep.condition_type
                    {
                        let mut handler_env = env.clone();
                        let var_list = self.heap.list_to_vec(parts[1]).unwrap_or_default();
                        if let Some(first_var) = var_list.first() {
                            if let Some(vs) = first_var.as_symbol_raw() {
                                let bound_val = rep
                                    .instance
                                    .unwrap_or_else(|| self.heap.alloc_str(&rep.message));
                                handler_env.bind_var(SymbolId(vs), bound_val);
                            }
                        }
                        return self.eval_body(&parts[2..], &mut handler_env);
                    }
                }
                Err(ControlSignal::Condition(rep))
            }
            Err(other) => Err(other),
        }
    }

    fn eval_restart_case(
        &mut self,
        tail: Value,
        env: &mut LexicalEnv,
        form: Value,
    ) -> Result<Value, ControlSignal> {
        let args = self
            .heap
            .list_to_vec(tail)
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
        if args.is_empty() {
            return Ok(Value::NIL);
        }
        let saved_restarts_len = self.active_restarts.len();
        for &clause in &args[1..] {
            if let Ok(parts) = self.heap.list_to_vec(clause) {
                if let Some(s) = parts.first().and_then(|v| v.as_symbol_raw()) {
                    let rname = self.heap.symbols.name(SymbolId(s)).to_string();
                    self.active_restarts.push(RestartOption {
                        name: rname.clone(),
                        description: format!("Invoke restart {rname}"),
                    });
                }
            }
        }
        let res = self.eval(args[0], env);
        self.active_restarts.truncate(saved_restarts_len);
        res
    }

    fn eval_loop(
        &mut self,
        tail: Value,
        env: &mut LexicalEnv,
        form: Value,
    ) -> Result<Value, ControlSignal> {
        let tokens = self
            .heap
            .list_to_vec(tail)
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;

        // Simple infinite `(loop (form1) (form2))` when all items are lists
        if tokens.iter().all(|t| t.is_cons()) {
            let nil_sym = SymbolId(0);
            loop {
                self.tick_fuel(form)?;
                match self.eval_body(&tokens, env) {
                    Ok(_) => {}
                    Err(ControlSignal::ReturnFrom { name, value }) if name == nil_sym => {
                        return Ok(value);
                    }
                    Err(other) => return Err(other),
                }
            }
        }

        // `(loop while <cond> do <body...>)` or `(loop until <cond> do <body...>)`
        if let Some(first_sym) = tokens.first().and_then(|v| v.as_symbol_raw()) {
            let first_kw = self.heap.symbols.name(SymbolId(first_sym));
            if (first_kw == "WHILE" || first_kw == "UNTIL") && tokens.len() >= 3 {
                let is_while = first_kw == "WHILE";
                let cond_form = tokens[1];
                let body_start = if tokens
                    .get(2)
                    .and_then(|v| v.as_symbol_raw())
                    .is_some_and(|s| {
                        let n = self.heap.symbols.name(SymbolId(s));
                        n == "DO" || n == "DOING"
                    }) {
                    3
                } else {
                    2
                };
                let body_forms = &tokens[body_start..];
                loop {
                    self.tick_fuel(form)?;
                    let c_val = self.eval(cond_form, env)?;
                    if c_val.is_truthy() != is_while {
                        return Ok(Value::NIL);
                    }
                    match self.eval_body(body_forms, env) {
                        Ok(_) => {}
                        Err(ControlSignal::ReturnFrom { name, value }) if name.0 == 0 => {
                            return Ok(value);
                        }
                        Err(other) => return Err(other),
                    }
                }
            }
        }

        // Extended ANSI `LOOP`: parse `for var in list` or `for var from a to b`, `when`/`unless`, `do`/`collect`/`sum`
        let mut idx = 0;
        let mut var_sym = SymbolId(0);
        let mut iter_values = Vec::new();

        if idx < tokens.len()
            && tokens[idx]
                .as_symbol_raw()
                .is_some_and(|s| self.heap.symbols.name(SymbolId(s)) == "FOR")
        {
            idx += 1;
            var_sym = SymbolId(tokens[idx].as_symbol_raw().unwrap_or(0));
            idx += 1;
            let mode_kw = tokens[idx]
                .as_symbol_raw()
                .map(|s| self.heap.symbols.name(SymbolId(s)).to_string())
                .unwrap_or_default();
            idx += 1;
            if mode_kw == "IN" {
                let list_val = self.eval(tokens[idx], env)?;
                idx += 1;
                iter_values = self
                    .heap
                    .list_to_vec(list_val)
                    .map_err(|m| self.make_error("TYPE-ERROR", &m, list_val))?;
            } else if mode_kw == "ACROSS" {
                let vec_val = self.eval(tokens[idx], env)?;
                idx += 1;
                if let Some(s) = self.heap.get_str(vec_val) {
                    iter_values = s.chars().map(Value::from_char).collect();
                } else if let Some((_, v_idx)) = vec_val.as_vector() {
                    if let SpecializedVector::General(items) = &self.heap.vectors[v_idx as usize] {
                        iter_values.clone_from(items);
                    }
                }
            } else if mode_kw == "FROM" {
                let start_n = self.eval(tokens[idx], env)?.as_fixnum().unwrap_or(0);
                idx += 1;
                let dir_kw = tokens[idx]
                    .as_symbol_raw()
                    .map(|s| self.heap.symbols.name(SymbolId(s)).to_string())
                    .unwrap_or_default();
                idx += 1;
                let end_n = self.eval(tokens[idx], env)?.as_fixnum().unwrap_or(0);
                idx += 1;
                if dir_kw == "BELOW" {
                    for n in start_n..end_n {
                        iter_values.push(Value::from_fixnum(n));
                    }
                } else {
                    for n in start_n..=end_n {
                        iter_values.push(Value::from_fixnum(n));
                    }
                }
            }
        }

        let mut cond_expr: Option<(bool, Value)> = None;
        if idx < tokens.len()
            && let Some(s) = tokens[idx].as_symbol_raw()
        {
            let kw = self.heap.symbols.name(SymbolId(s));
            if kw == "WHEN" || kw == "IF" {
                cond_expr = Some((true, tokens[idx + 1]));
                idx += 2;
            } else if kw == "UNLESS" {
                cond_expr = Some((false, tokens[idx + 1]));
                idx += 2;
            }
        }

        let action_kw = tokens
            .get(idx)
            .and_then(|v| v.as_symbol_raw())
            .map(|s| self.heap.symbols.name(SymbolId(s)).to_string())
            .unwrap_or_default();
        let body_expr = tokens.get(idx + 1).copied().unwrap_or(Value::NIL);

        let saved_vars_len = env.vars.len();
        let cell = Rc::new(RefCell::new(Value::NIL));
        env.vars.push((var_sym, Rc::clone(&cell)));
        let mut collected = Vec::new();
        let mut sum_acc = 0_i64;
        let mut count_acc = 0_i64;
        let mut max_acc: Option<i64> = None;
        let mut min_acc: Option<i64> = None;

        for item in iter_values {
            *cell.borrow_mut() = item;
            if let Some((expect_truthy, c_expr)) = cond_expr {
                let c_val = match self.eval(c_expr, env) {
                    Ok(v) => v,
                    Err(e) => {
                        env.vars.truncate(saved_vars_len);
                        return Err(e);
                    }
                };
                if c_val.is_truthy() != expect_truthy {
                    continue;
                }
            }
            let step_res: Result<Option<Value>, ControlSignal> = (|| match action_kw.as_str() {
                "COLLECT" | "COLLECTING" => {
                    collected.push(self.eval(body_expr, env)?);
                    Ok(None)
                }
                "APPEND" | "APPENDING" | "NCONC" | "NCONCING" => {
                    let sub_val = self.eval(body_expr, env)?;
                    if let Ok(sub_items) = self.heap.list_to_vec(sub_val) {
                        collected.extend(sub_items);
                    }
                    Ok(None)
                }
                "SUM" | "SUMMING" => {
                    let v = self.eval(body_expr, env)?;
                    sum_acc += v.as_fixnum().unwrap_or(0);
                    Ok(None)
                }
                "COUNT" | "COUNTING" => {
                    let v = self.eval(body_expr, env)?;
                    if v.is_truthy() {
                        count_acc += 1;
                    }
                    Ok(None)
                }
                "MAXIMIZE" | "MAXIMIZING" => {
                    let n = self.eval(body_expr, env)?.as_fixnum().unwrap_or(0);
                    max_acc = Some(max_acc.map_or(n, |m| m.max(n)));
                    Ok(None)
                }
                "MINIMIZE" | "MINIMIZING" => {
                    let n = self.eval(body_expr, env)?.as_fixnum().unwrap_or(0);
                    min_acc = Some(min_acc.map_or(n, |m| m.min(n)));
                    Ok(None)
                }
                "ALWAYS" => {
                    let v = self.eval(body_expr, env)?;
                    if v.is_nil() {
                        return Ok(Some(Value::NIL));
                    }
                    Ok(None)
                }
                "NEVER" => {
                    let v = self.eval(body_expr, env)?;
                    if v.is_truthy() {
                        return Ok(Some(Value::NIL));
                    }
                    Ok(None)
                }
                "THEREIS" => {
                    let v = self.eval(body_expr, env)?;
                    if v.is_truthy() {
                        return Ok(Some(v));
                    }
                    Ok(None)
                }
                "DO" | "DOING" => {
                    for &e in &tokens[idx + 1..] {
                        match self.eval(e, env) {
                            Ok(_) => {}
                            Err(ControlSignal::ReturnFrom { name, value }) if name.0 == 0 => {
                                return Ok(Some(value));
                            }
                            Err(other) => return Err(other),
                        }
                    }
                    Ok(None)
                }
                _ => Ok(None),
            })();
            match step_res {
                Ok(Some(early_val)) => {
                    env.vars.truncate(saved_vars_len);
                    return Ok(early_val);
                }
                Ok(None) => {}
                Err(e) => {
                    env.vars.truncate(saved_vars_len);
                    return Err(e);
                }
            }
        }
        env.vars.truncate(saved_vars_len);

        match action_kw.as_str() {
            "COLLECT" | "COLLECTING" | "APPEND" | "APPENDING" | "NCONC" | "NCONCING" => {
                Ok(self.heap.list(&collected))
            }
            "SUM" | "SUMMING" => Ok(Value::from_fixnum(sum_acc)),
            "COUNT" | "COUNTING" => Ok(Value::from_fixnum(count_acc)),
            "MAXIMIZE" | "MAXIMIZING" => Ok(Value::from_fixnum(max_acc.unwrap_or(0))),
            "MINIMIZE" | "MINIMIZING" => Ok(Value::from_fixnum(min_acc.unwrap_or(0))),
            "ALWAYS" | "NEVER" => Ok(Value::T),
            _ => Ok(Value::NIL),
        }
    }

    fn eval_defstruct(
        &mut self,
        tail: Value,
        _env: &mut LexicalEnv,
        form: Value,
    ) -> Result<Value, ControlSignal> {
        let parts = self
            .heap
            .list_to_vec(tail)
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
        if parts.is_empty() {
            return Err(self.make_error("PROGRAM-ERROR", "DEFSTRUCT missing name", form));
        }
        let struct_sym = SymbolId(parts[0].as_symbol_raw().unwrap_or(0));
        let struct_name = self.heap.symbols.name(struct_sym).to_string();
        let class_id = rucl_core::ClassId(self.classes.len() as u32);

        let mut slots = Vec::new();
        for &s_val in &parts[1..] {
            if let Some(s_raw) = s_val.as_symbol_raw() {
                let s_sym = SymbolId(s_raw);
                let s_name = self.heap.symbols.name(s_sym).to_string();
                let kw_sym = self
                    .heap
                    .symbols
                    .intern_in(self.heap.symbols.keyword_pkg, &s_name);
                slots.push((s_sym, Some(kw_sym), Value::NIL));
            }
        }

        self.classes.push(ClassMeta {
            id: class_id,
            name: struct_sym,
            cpl: vec![class_id],
            slots: slots.clone(),
        });
        self.class_by_name.insert(struct_sym, class_id);

        // 1. Define `MAKE-<NAME>` constructor macro/function via CLOS `MAKE-INSTANCE`
        let make_name = format!("MAKE-{struct_name}");
        let make_sym_val = self.heap.symbols.intern(&make_name);
        let make_sym = SymbolId(make_sym_val.as_symbol_raw().unwrap());
        let rest_sym_val = self.heap.symbols.intern("ARGS");
        let rest_sym = SymbolId(rest_sym_val.as_symbol_raw().unwrap());
        let apply_sym = self.heap.symbols.intern_cl("APPLY");
        let make_inst_sym = self.heap.symbols.intern_cl("MAKE-INSTANCE");
        let quote_sym = self.heap.symbols.intern_cl("QUOTE");
        let quoted_struct = self.heap.list(&[quote_sym, parts[0]]);
        let quoted_mi = self.heap.list(&[quote_sym, make_inst_sym]);
        let body_form = self
            .heap
            .list(&[apply_sym, quoted_mi, quoted_struct, rest_sym_val]);
        let c_idx = self.closures.len() as u32;
        self.closures.push(Closure {
            name: Some(make_sym),
            params: Rc::new(LambdaList {
                required: Vec::new(),
                optional: Vec::new(),
                rest: Some(rest_sym),
                keys: Vec::new(),
            }),
            body: Rc::from([body_form]),
            env: LexicalEnv::new(),
            docstring: None,
            call_count: 0,
            compiled_bc: None,
            upval_cells: Vec::new(),
        });
        self.heap.symbols.get_mut(make_sym).function = Value::from_function(0, c_idx);

        // 2. Define `<NAME>-P` 1-cycle inline `ClassId` predicate!
        let pred_name = format!("{struct_name}-P");
        let pred_sym_val = self.heap.symbols.intern(&pred_name);
        let pred_sym = SymbolId(pred_sym_val.as_symbol_raw().unwrap());
        let obj_sym_val = self.heap.symbols.intern("OBJ");
        let obj_sym = SymbolId(obj_sym_val.as_symbol_raw().unwrap());
        let class_eq_sym = self.heap.symbols.intern_cl("RUCL-INSTANCE-OF-P");
        let pred_body = self.heap.list(&[
            class_eq_sym,
            obj_sym_val,
            Value::from_fixnum(class_id.0 as i64),
        ]);
        let p_idx = self.closures.len() as u32;
        self.closures.push(Closure {
            name: Some(pred_sym),
            params: Rc::new(LambdaList {
                required: vec![ParamPattern::Symbol(obj_sym)],
                optional: Vec::new(),
                rest: None,
                keys: Vec::new(),
            }),
            body: Rc::from([pred_body]),
            env: LexicalEnv::new(),
            docstring: None,
            call_count: 0,
            compiled_bc: None,
            upval_cells: Vec::new(),
        });
        self.heap.symbols.get_mut(pred_sym).function = Value::from_function(0, p_idx);

        // 3. Define `<NAME>-<SLOT>` accessors!
        for (slot_idx, &(slot_sym, _, _)) in slots.iter().enumerate() {
            let slot_name = self.heap.symbols.name(slot_sym).to_string();
            let acc_name = format!("{struct_name}-{slot_name}");
            let acc_sym_val = self.heap.symbols.intern(&acc_name);
            let acc_sym = SymbolId(acc_sym_val.as_symbol_raw().unwrap());
            self.accessor_slots.insert(acc_sym, slot_sym);
            let slot_ref_sym = self.heap.symbols.intern_cl("RUCL-SLOT-REF");
            let acc_body = self.heap.list(&[
                slot_ref_sym,
                obj_sym_val,
                Value::from_fixnum(slot_idx as i64),
            ]);
            let a_idx = self.closures.len() as u32;
            self.closures.push(Closure {
                name: Some(acc_sym),
                params: Rc::new(LambdaList {
                    required: vec![ParamPattern::Symbol(obj_sym)],
                    optional: Vec::new(),
                    rest: None,
                    keys: Vec::new(),
                }),
                body: Rc::from([acc_body]),
                env: LexicalEnv::new(),
                docstring: None,
                call_count: 0,
                compiled_bc: None,
                upval_cells: Vec::new(),
            });
            self.heap.symbols.get_mut(acc_sym).function = Value::from_function(0, a_idx);
        }

        Ok(parts[0])
    }

    fn eval_defclass(
        &mut self,
        tail: Value,
        env: &mut LexicalEnv,
        form: Value,
    ) -> Result<Value, ControlSignal> {
        let parts = self
            .heap
            .list_to_vec(tail)
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
        if parts.len() < 3 {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                "DEFCLASS requires name, superclasses, and slots",
                form,
            ));
        }
        let class_sym = SymbolId(parts[0].as_symbol_raw().unwrap_or(0));
        let class_id = rucl_core::ClassId(self.classes.len() as u32);

        // Compute topological Class Precedence List (CPL) and inherit parent slots!
        let super_syms = self
            .heap
            .list_to_vec(parts[1])
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, parts[1]))?;
        let mut cpl = vec![class_id];
        let mut slots = Vec::new();
        for s_val in super_syms {
            if let Some(s_raw) = s_val.as_symbol_raw()
                && let Some(&parent_cid) = self.class_by_name.get(&SymbolId(s_raw))
            {
                let parent_meta = self.classes[parent_cid.0 as usize].clone();
                for &anc in &parent_meta.cpl {
                    if !cpl.contains(&anc) {
                        cpl.push(anc);
                    }
                }
                for &(ps, pi, pv) in &parent_meta.slots {
                    if !slots.iter().any(|(existing_s, _, _)| *existing_s == ps) {
                        slots.push((ps, pi, pv));
                    }
                }
            }
        }

        let slot_specs = self
            .heap
            .list_to_vec(parts[2])
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, parts[2]))?;

        for spec in slot_specs {
            if let Some(s_raw) = spec.as_symbol_raw() {
                let s_sym = SymbolId(s_raw);
                if !slots.iter().any(|(existing, _, _)| *existing == s_sym) {
                    slots.push((s_sym, None, Value::UNBOUND));
                }
            } else if let Ok(s_parts) = self.heap.list_to_vec(spec) {
                let s_sym = SymbolId(s_parts[0].as_symbol_raw().unwrap_or(0));
                let mut initarg = None;
                let mut initform = Value::UNBOUND;
                let mut accessors = Vec::new();
                for pair in s_parts[1..].chunks(2) {
                    if pair.len() == 2
                        && let Some(k_raw) = pair[0].as_symbol_raw()
                    {
                        match self.heap.symbols.name(SymbolId(k_raw)) {
                            "INITARG" => {
                                initarg = pair[1].as_symbol_raw().map(SymbolId);
                            }
                            "INITFORM" => {
                                initform = self.eval(pair[1], env)?;
                            }
                            "ACCESSOR" | "READER" => {
                                if let Some(acc_raw) = pair[1].as_symbol_raw() {
                                    accessors.push(SymbolId(acc_raw));
                                }
                            }
                            _ => {}
                        }
                    }
                }
                if let Some(existing) = slots.iter_mut().find(|(es, _, _)| *es == s_sym) {
                    if initarg.is_some() {
                        existing.1 = initarg;
                    }
                    if initform != Value::UNBOUND {
                        existing.2 = initform;
                    }
                } else {
                    slots.push((s_sym, initarg, initform));
                }

                // Register `:accessor` / `:reader` functions and SETF places!
                let obj_sym_val = self.heap.symbols.intern("OBJ");
                let obj_sym = SymbolId(obj_sym_val.as_symbol_raw().unwrap());
                let sv_sym = self.heap.symbols.intern_cl("SLOT-VALUE");
                let quote_sym = self.heap.symbols.intern_cl("QUOTE");
                let quoted_slot = self
                    .heap
                    .list(&[quote_sym, Value::from_symbol_raw(s_sym.0)]);
                let reader_body = self.heap.list(&[sv_sym, obj_sym_val, quoted_slot]);
                for acc_sym in accessors {
                    self.accessor_slots.insert(acc_sym, s_sym);
                    let a_idx = self.closures.len() as u32;
                    self.closures.push(Closure {
                        name: Some(acc_sym),
                        params: Rc::new(LambdaList {
                            required: vec![ParamPattern::Symbol(obj_sym)],
                            optional: Vec::new(),
                            rest: None,
                            keys: Vec::new(),
                        }),
                        body: Rc::from([reader_body]),
                        env: LexicalEnv::new(),
                        docstring: None,
                        call_count: 0,
                        compiled_bc: None,
                        upval_cells: Vec::new(),
                    });
                    self.heap.symbols.get_mut(acc_sym).function = Value::from_function(0, a_idx);
                }
            }
        }

        self.classes.push(ClassMeta {
            id: class_id,
            name: class_sym,
            cpl,
            slots,
        });
        self.class_by_name.insert(class_sym, class_id);
        Ok(parts[0])
    }

    fn eval_defgeneric(&mut self, tail: Value, form: Value) -> Result<Value, ControlSignal> {
        let parts = self
            .heap
            .list_to_vec(tail)
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
        if parts.is_empty() {
            return Err(self.make_error("PROGRAM-ERROR", "DEFGENERIC missing name", form));
        }
        let gf_sym = SymbolId(parts[0].as_symbol_raw().unwrap_or(0));
        if !matches!(
            self.heap.symbols.get(gf_sym).function.as_function(),
            Some((3, _))
        ) {
            let gf_idx = self.generics.len() as u32;
            self.generics.push(GenericFunction {
                name: gf_sym,
                methods: Vec::new(),
            });
            self.heap.symbols.get_mut(gf_sym).function = Value::from_function(3, gf_idx);
        }
        Ok(parts[0])
    }

    fn eval_defmethod(
        &mut self,
        tail: Value,
        env: &mut LexicalEnv,
        form: Value,
    ) -> Result<Value, ControlSignal> {
        let parts = self
            .heap
            .list_to_vec(tail)
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
        if parts.len() < 2 {
            return Err(self.make_error("PROGRAM-ERROR", "DEFMETHOD missing args", form));
        }
        let gf_sym = SymbolId(parts[0].as_symbol_raw().unwrap_or(0));
        if !matches!(
            self.heap.symbols.get(gf_sym).function.as_function(),
            Some((3, _))
        ) {
            let _ = self.eval_defgeneric(tail, form)?;
        }
        let Some((3, gf_idx)) = self.heap.symbols.get(gf_sym).function.as_function() else {
            unreachable!()
        };

        // Check for optional method qualifier (`:BEFORE`, `:AFTER`, `:AROUND`)
        let (qualifier, ll_idx) = if let Some(q_raw) = parts[1].as_symbol_raw() {
            match self.heap.symbols.name(SymbolId(q_raw)) {
                "BEFORE" => (MethodQualifier::Before, 2),
                "AFTER" => (MethodQualifier::After, 2),
                "AROUND" => (MethodQualifier::Around, 2),
                _ => (MethodQualifier::Primary, 1),
            }
        } else {
            (MethodQualifier::Primary, 1)
        };

        // Parse specialized lambda list `((s circle) ...)`
        let raw_params = self
            .heap
            .list_to_vec(parts[ll_idx])
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, parts[ll_idx]))?;
        let mut specializer_class = None;
        let mut clean_params = Vec::new();
        for (i, p) in raw_params.into_iter().enumerate() {
            if let Ok(spec_pair) = self.heap.list_to_vec(p)
                && spec_pair.len() == 2
            {
                clean_params.push(spec_pair[0]);
                if i == 0
                    && let Some(cls_raw) = spec_pair[1].as_symbol_raw()
                {
                    specializer_class = self.class_by_name.get(&SymbolId(cls_raw)).copied();
                }
            } else {
                clean_params.push(p);
            }
        }
        let clean_param_list = self.heap.list(&clean_params);
        let mut lambda_parts = vec![clean_param_list];
        lambda_parts.extend_from_slice(&parts[ll_idx + 1..]);
        let lambda_tail = self.heap.list(&lambda_parts);
        let closure_val = self.make_closure(Some(gf_sym), lambda_tail, env)?;

        let gf = &mut self.generics[gf_idx as usize];
        if let Some(existing) = gf
            .methods
            .iter_mut()
            .find(|m| m.qualifier == qualifier && m.specializer == specializer_class)
        {
            existing.closure = closure_val;
        } else {
            gf.methods.push(MethodEntry {
                qualifier,
                specializer: specializer_class,
                closure: closure_val,
            });
        }
        Ok(parts[0])
    }

    #[inline]
    fn set_symbol_var(&mut self, sym: SymbolId, val: Value, env: &mut LexicalEnv) {
        if !self.heap.symbols.get(sym).is_special && env.set_var(sym, val) {
            // updated lexical variable
        } else {
            self.heap.symbols.get_mut(sym).value = val;
        }
    }

    fn eval_setf(
        &mut self,
        tail: Value,
        env: &mut LexicalEnv,
        form: Value,
    ) -> Result<Value, ControlSignal> {
        let args = self
            .heap
            .list_to_vec(tail)
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
        if args.len() % 2 != 0 {
            return Err(self.make_error("PROGRAM-ERROR", "SETF requires place/value pairs", form));
        }
        let mut last = Value::NIL;
        for pair in args.as_chunks::<2>().0 {
            let place = pair[0];
            let new_val = self.eval(pair[1], env)?;
            if place.is_symbol() {
                let sym = SymbolId(place.as_symbol_raw().unwrap());
                self.set_symbol_var(sym, new_val, env);
            } else if let Ok(p_items) = self.heap.list_to_vec(place)
                && !p_items.is_empty()
                && let Some(op_raw) = p_items[0].as_symbol_raw()
            {
                let op_sym = SymbolId(op_raw);
                let op = self.heap.symbols.name(op_sym).to_string();
                match op.as_str() {
                    "CAR" | "FIRST" => {
                        let target = self.eval(p_items[1], env)?;
                        let Some(cid) = target.as_cons() else {
                            return Err(self.make_error(
                                "TYPE-ERROR",
                                "SETF CAR expects CONS",
                                target,
                            ));
                        };
                        self.heap.conses.set_car(cid, new_val);
                    }
                    "CDR" | "REST" => {
                        let target = self.eval(p_items[1], env)?;
                        let Some(cid) = target.as_cons() else {
                            return Err(self.make_error(
                                "TYPE-ERROR",
                                "SETF CDR expects CONS",
                                target,
                            ));
                        };
                        self.heap.conses.set_cdr(cid, new_val);
                    }
                    "AREF" => {
                        let arr = self.eval(p_items[1], env)?;
                        let idx = self.eval(p_items[2], env)?.as_fixnum().unwrap_or(0) as usize;
                        let f_opt = new_val
                            .as_fixnum()
                            .map(|n| n as f64)
                            .or_else(|| new_val.as_f32().map(|f| f as f64))
                            .or_else(|| self.heap.get_f64(new_val));
                        if let Some((_, v_idx)) = arr.as_vector() {
                            match &mut self.heap.vectors[v_idx as usize] {
                                SpecializedVector::General(vec) => {
                                    if idx < vec.len() {
                                        vec[idx] = new_val;
                                    }
                                }
                                SpecializedVector::F64(vec) => {
                                    if idx < vec.len() {
                                        vec[idx] = f_opt.unwrap_or(0.0);
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    "GETHASH" => {
                        let key = self.eval(p_items[1], env)?;
                        let ht = self.eval(p_items[2], env)?;
                        let Some(ht_id) = self.heap.hash_table_id(ht) else {
                            return Err(self.make_error("TYPE-ERROR", "Expected HASH-TABLE", ht));
                        };
                        self.heap.hash_table_set(ht_id, key, new_val);
                    }
                    "SLOT-VALUE" => {
                        let inst = self.eval(p_items[1], env)?;
                        let slot_val = self.eval(p_items[2], env)?;
                        let (class_id, _) = inst.as_instance().ok_or_else(|| {
                            self.make_error("TYPE-ERROR", "Expected INSTANCE", inst)
                        })?;
                        let slot_sym = SymbolId(slot_val.as_symbol_raw().unwrap_or(0));
                        let meta = &self.classes[class_id.0 as usize];
                        if let Some(slot_idx) =
                            meta.slots.iter().position(|(s, _, _)| *s == slot_sym)
                        {
                            self.heap.set_instance_slot(inst, slot_idx, new_val);
                        }
                    }
                    "GET" => {
                        let sym_val = self.eval(p_items[1], env)?;
                        let indicator = self.eval(p_items[2], env)?;
                        let sym = SymbolId(sym_val.as_symbol_raw().unwrap_or(0));
                        let old_plist = self.heap.symbols.get(sym).plist;
                        let mut items = self.heap.list_to_vec(old_plist).unwrap_or_default();
                        let mut updated = false;
                        for pair in items.chunks_mut(2) {
                            if pair.len() == 2 && pair[0] == indicator {
                                pair[1] = new_val;
                                updated = true;
                                break;
                            }
                        }
                        if !updated {
                            items.push(indicator);
                            items.push(new_val);
                        }
                        let new_plist = self.heap.list(&items);
                        self.heap.symbols.get_mut(sym).plist = new_plist;
                    }
                    "SYMBOL-VALUE" => {
                        let sym_val = self.eval(p_items[1], env)?;
                        let sym = SymbolId(sym_val.as_symbol_raw().unwrap_or(0));
                        self.heap.symbols.get_mut(sym).value = new_val;
                    }
                    "SYMBOL-FUNCTION" | "FDEFINITION" => {
                        let sym_val = self.eval(p_items[1], env)?;
                        let sym = SymbolId(sym_val.as_symbol_raw().unwrap_or(0));
                        self.heap.symbols.get_mut(sym).function = new_val;
                    }
                    _ => {
                        if let Some(&slot_sym) = self.accessor_slots.get(&op_sym) {
                            let inst = self.eval(p_items[1], env)?;
                            let (class_id, _) = inst.as_instance().ok_or_else(|| {
                                self.make_error("TYPE-ERROR", "Expected INSTANCE", inst)
                            })?;
                            let meta = &self.classes[class_id.0 as usize];
                            if let Some(slot_idx) =
                                meta.slots.iter().position(|(s, _, _)| *s == slot_sym)
                            {
                                self.heap.set_instance_slot(inst, slot_idx, new_val);
                            }
                        } else {
                            return Err(self.make_error(
                                "PROGRAM-ERROR",
                                &format!("Unsupported SETF place: {op}"),
                                place,
                            ));
                        }
                    }
                }
            }
            last = new_val;
        }
        Ok(last)
    }

    fn eval_incf_decf(
        &mut self,
        tail: Value,
        env: &mut LexicalEnv,
        sign: i64,
        form: Value,
    ) -> Result<Value, ControlSignal> {
        let Some(c0) = tail.as_cons() else {
            return Err(self.make_error("PROGRAM-ERROR", "INCF/DECF requires place", form));
        };
        let place = self.heap.conses.car(c0);
        let rest = self.heap.conses.cdr(c0);
        let delta = if let Some(c1) = rest.as_cons() {
            self.eval(self.heap.conses.car(c1), env)?
                .as_fixnum()
                .unwrap_or(1)
        } else {
            1
        };
        if let Some(sym_raw) = place.as_symbol_raw() {
            let sym = SymbolId(sym_raw);
            let cur = self.eval(place, env)?.as_fixnum().unwrap_or(0);
            let next = Value::from_fixnum(cur + sign * delta);
            self.set_symbol_var(sym, next, env);
            return Ok(next);
        }
        let cur = self.eval(place, env)?.as_fixnum().unwrap_or(0);
        let next = Value::from_fixnum(cur + sign * delta);
        let pair = self.heap.list(&[place, next]);
        self.eval_setf(pair, env, form)
    }

    fn eval_push(
        &mut self,
        tail: Value,
        env: &mut LexicalEnv,
        form: Value,
    ) -> Result<Value, ControlSignal> {
        let Some(c0) = tail.as_cons() else {
            return Err(self.make_error("PROGRAM-ERROR", "PUSH requires (item place)", form));
        };
        let item_expr = self.heap.conses.car(c0);
        let rest = self.heap.conses.cdr(c0);
        let Some(c1) = rest.as_cons() else {
            return Err(self.make_error("PROGRAM-ERROR", "PUSH requires (item place)", form));
        };
        let item = self.eval(item_expr, env)?;
        let place = self.heap.conses.car(c1);
        let cur_list = self.eval(place, env)?;
        let new_list = self.heap.cons(item, cur_list);
        if let Some(sym_raw) = place.as_symbol_raw() {
            self.set_symbol_var(SymbolId(sym_raw), new_list, env);
            return Ok(new_list);
        }
        let quote_sym = self.heap.symbols.intern_cl("QUOTE");
        let quoted_new = self.heap.list(&[quote_sym, new_list]);
        let setf_tail = self.heap.list(&[place, quoted_new]);
        self.eval_setf(setf_tail, env, form)
    }

    fn eval_pop(
        &mut self,
        tail: Value,
        env: &mut LexicalEnv,
        form: Value,
    ) -> Result<Value, ControlSignal> {
        let args = self
            .heap
            .list_to_vec(tail)
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
        let place = args[0];
        let cur_list = self.eval(place, env)?;
        let first = self.heap.car(cur_list).unwrap_or(Value::NIL);
        let rest = self.heap.cdr(cur_list).unwrap_or(Value::NIL);
        let quote_sym = self.heap.symbols.intern_cl("QUOTE");
        let quoted_rest = self.heap.list(&[quote_sym, rest]);
        let setf_tail = self.heap.list(&[place, quoted_rest]);
        let _ = self.eval_setf(setf_tail, env, form)?;
        Ok(first)
    }

    fn eval_case(
        &mut self,
        tail: Value,
        env: &mut LexicalEnv,
        exhaustive: bool,
        form: Value,
    ) -> Result<Value, ControlSignal> {
        let args = self
            .heap
            .list_to_vec(tail)
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
        let key_val = self.eval(args[0], env)?;
        for &clause in &args[1..] {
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
                    let n = self.heap.symbols.name(SymbolId(s));
                    n == "OTHERWISE" || n == "T"
                });
            let matched = if is_otherwise {
                true
            } else if keys.is_cons() {
                let klist = self.heap.list_to_vec(keys).unwrap_or_default();
                klist.iter().any(|&k| self.values_eql(k, key_val))
            } else {
                self.values_eql(keys, key_val)
            };
            if matched {
                return self.eval_body(&parts[1..], env);
            }
        }
        if exhaustive {
            return Err(self.make_error(
                "TYPE-ERROR",
                &format!("{} fell through ECASE expression", self.heap.prin1(key_val)),
                key_val,
            ));
        }
        Ok(Value::NIL)
    }

    #[inline]
    pub(crate) fn values_eql(&self, a: Value, b: Value) -> bool {
        a == b
            || (self.heap.get_double_f64(a).is_some()
                && self.heap.get_double_f64(a) == self.heap.get_double_f64(b))
    }

    fn eval_typecase(
        &mut self,
        tail: Value,
        env: &mut LexicalEnv,
        form: Value,
    ) -> Result<Value, ControlSignal> {
        let args = self
            .heap
            .list_to_vec(tail)
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
        let target = self.eval(args[0], env)?;
        for &clause in &args[1..] {
            let parts = self
                .heap
                .list_to_vec(clause)
                .map_err(|m| self.make_error("PROGRAM-ERROR", &m, clause))?;
            if parts.is_empty() {
                continue;
            }
            let Some(ty_raw) = parts[0].as_symbol_raw() else {
                continue;
            };
            let ty_name = self.heap.symbols.name(SymbolId(ty_raw));
            let matched = match ty_name {
                "T" | "OTHERWISE" => true,
                "INTEGER" | "FIXNUM" => target.is_fixnum(),
                "FLOAT" => self.heap.get_f64(target).is_some(),
                "DOUBLE-FLOAT" => self.heap.get_double_f64(target).is_some(),
                "SINGLE-FLOAT" => target.as_f32().is_some(),
                "NUMBER" => target.is_fixnum() || self.heap.get_f64(target).is_some(),
                "STRING" => self.heap.get_str(target).is_some(),
                "SYMBOL" => target.is_symbol(),
                "CONS" => target.is_cons(),
                "LIST" => target.is_list(),
                "VECTOR" => target.as_vector().is_some(),
                _ => false,
            };
            if matched {
                return self.eval_body(&parts[1..], env);
            }
        }
        Ok(Value::NIL)
    }

    fn eval_destructuring_bind(
        &mut self,
        tail: Value,
        env: &mut LexicalEnv,
        form: Value,
    ) -> Result<Value, ControlSignal> {
        let args = self
            .heap
            .list_to_vec(tail)
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
        if args.len() < 2 {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                "DESTRUCTURING-BIND requires pattern and expression",
                form,
            ));
        }
        let pattern = self.parse_lambda_list(args[0])?;
        let list_val = self.eval(args[1], env)?;
        let list_items = self
            .heap
            .list_to_vec(list_val)
            .map_err(|m| self.make_error("TYPE-ERROR", &m, list_val))?;

        let mut new_env = env.clone();
        let mut dynamic_restores = Vec::new();
        self.bind_lambda_list(
            &pattern,
            &list_items,
            &mut new_env,
            &mut dynamic_restores,
            form,
        )?;
        let res = self.eval_body(&args[2..], &mut new_env);
        for (sym, old_val) in dynamic_restores.into_iter().rev() {
            self.heap.symbols.get_mut(sym).value = old_val;
        }
        res
    }

    fn eval_defpackage(&mut self, tail: Value, form: Value) -> Result<Value, ControlSignal> {
        let parts = self
            .heap
            .list_to_vec(tail)
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
        if parts.is_empty() {
            return Err(self.make_error("PROGRAM-ERROR", "DEFPACKAGE missing name", form));
        }
        let pkg_name = self.designator_str(parts[0]);
        let cl_pkg = self.heap.symbols.cl_pkg;
        let pkg_id = self.heap.symbols.make_package(&pkg_name, &[], &[cl_pkg]);

        for &opt in &parts[1..] {
            if let Ok(opt_items) = self.heap.list_to_vec(opt)
                && !opt_items.is_empty()
            {
                let head = self.designator_str(opt_items[0]);
                match head.as_str() {
                    "NICKNAMES" => {
                        let nicks: Vec<String> = opt_items[1..]
                            .iter()
                            .map(|&x| self.designator_str(x))
                            .collect();
                        self.heap.symbols.add_nicknames(pkg_id, &nicks);
                    }
                    "USE" => {
                        for &u in &opt_items[1..] {
                            let u_name = self.designator_str(u);
                            if let Some(u_id) = self.heap.symbols.find_package(&u_name) {
                                self.heap.symbols.use_package(pkg_id, u_id);
                            }
                        }
                    }
                    "EXPORT" => {
                        for &exp in &opt_items[1..] {
                            let s_name = self.designator_str(exp);
                            let sym_id = self.heap.symbols.intern_in(pkg_id, &s_name);
                            self.heap.symbols.export(pkg_id, sym_id);
                        }
                    }
                    _ => {}
                }
            }
        }
        Ok(self.heap.alloc_str(&pkg_name))
    }

    fn eval_in_package(&mut self, tail: Value, form: Value) -> Result<Value, ControlSignal> {
        let parts = self
            .heap
            .list_to_vec(tail)
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
        if parts.is_empty() {
            return Err(self.make_error("PROGRAM-ERROR", "IN-PACKAGE missing name", form));
        }
        let pkg_name = self.designator_str(parts[0]);
        if let Some(pkg_id) = self.heap.symbols.find_package(&pkg_name) {
            self.heap.symbols.current_pkg = pkg_id;
        }
        Ok(self.heap.alloc_str(&pkg_name))
    }

    fn eval_do(
        &mut self,
        tail: Value,
        env: &mut LexicalEnv,
        is_star: bool,
        form: Value,
    ) -> Result<Value, ControlSignal> {
        let args = self
            .heap
            .list_to_vec(tail)
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, form))?;
        if args.len() < 2 {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                "DO requires var-specs and end-spec",
                form,
            ));
        }
        let var_specs_raw = self
            .heap
            .list_to_vec(args[0])
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, args[0]))?;
        let end_spec = self
            .heap
            .list_to_vec(args[1])
            .map_err(|m| self.make_error("PROGRAM-ERROR", &m, args[1]))?;
        let end_test = end_spec.first().copied().unwrap_or(Value::NIL);
        let result_forms = if end_spec.len() > 1 {
            &end_spec[1..]
        } else {
            &[]
        };
        let body = &args[2..];

        // Parse `(var init-form [step-form])`
        let mut specs: Vec<(SymbolId, Value, Option<Value>)> =
            Vec::with_capacity(var_specs_raw.len());
        for vs in var_specs_raw {
            if let Some(s) = vs.as_symbol_raw() {
                specs.push((SymbolId(s), Value::NIL, None));
            } else {
                let parts = self
                    .heap
                    .list_to_vec(vs)
                    .map_err(|m| self.make_error("PROGRAM-ERROR", &m, vs))?;
                let sym = SymbolId(parts[0].as_symbol_raw().unwrap_or(0));
                let init = parts.get(1).copied().unwrap_or(Value::NIL);
                let step = parts.get(2).copied();
                specs.push((sym, init, step));
            }
        }

        let mut loop_env = env.clone();
        if is_star {
            for &(sym, init, _) in &specs {
                let v = self.eval(init, &mut loop_env)?;
                loop_env.bind_var(sym, v);
            }
        } else {
            let mut inits = Vec::with_capacity(specs.len());
            for &(sym, init, _) in &specs {
                inits.push((sym, self.eval(init, env)?));
            }
            for (sym, v) in inits {
                loop_env.bind_var(sym, v);
            }
        }

        loop {
            self.tick_fuel(form)?;
            if self.eval(end_test, &mut loop_env)?.is_truthy() {
                return if result_forms.is_empty() {
                    Ok(Value::NIL)
                } else {
                    self.eval_body(result_forms, &mut loop_env)
                };
            }
            match self.eval_body(body, &mut loop_env) {
                Ok(_) => {}
                Err(ControlSignal::ReturnFrom { name, value }) if name.0 == 0 => {
                    return Ok(value);
                }
                Err(other) => return Err(other),
            }
            if is_star {
                for &(sym, _, step_opt) in &specs {
                    if let Some(step) = step_opt {
                        let next_v = self.eval(step, &mut loop_env)?;
                        loop_env.set_var(sym, next_v);
                    }
                }
            } else {
                let mut steps = Vec::new();
                for &(sym, _, step_opt) in &specs {
                    if let Some(step) = step_opt {
                        steps.push((sym, self.eval(step, &mut loop_env)?));
                    }
                }
                for (sym, next_v) in steps {
                    loop_env.set_var(sym, next_v);
                }
            }
        }
    }

    fn designator_str(&self, val: Value) -> String {
        if let Some(s) = self.heap.get_str(val) {
            return s.to_ascii_uppercase();
        }
        if let Some(sym_raw) = val.as_symbol_raw() {
            let raw = self.heap.symbols.name(SymbolId(sym_raw));
            let stripped = raw
                .strip_prefix(':')
                .or_else(|| raw.strip_prefix("GENSYM::"))
                .unwrap_or(raw);
            return stripped.to_ascii_uppercase();
        }
        self.heap.princ(val).to_ascii_uppercase()
    }

    /// Allocate a native combinator closure (`Function` kind `4`).
    pub(crate) fn alloc_native_closure(&mut self, nc: NativeClosure) -> Value {
        let idx = self.native_closures.len() as u32;
        self.native_closures.push(nc);
        Value::from_function(4, idx)
    }

    /// Resolve a symbol or function object to a callable `Function` `Value`.
    #[inline]
    pub(crate) fn resolve_callable(&self, func: Value) -> Result<Value, ControlSignal> {
        if let Some(sym_raw) = func.as_symbol_raw() {
            let sym = SymbolId(sym_raw);
            let f = self.heap.symbols.get(sym).function;
            if f == Value::UNBOUND {
                return Err(self.make_error(
                    "UNDEFINED-FUNCTION",
                    &format!("The function {} is undefined.", self.heap.symbols.name(sym)),
                    func,
                ));
            }
            Ok(f)
        } else {
            Ok(func)
        }
    }

    fn apply_native_closure(
        &mut self,
        idx: u32,
        args: &[Value],
        caller_env: &mut LexicalEnv,
    ) -> Result<Value, ControlSignal> {
        match self.native_closures[idx as usize].clone() {
            NativeClosure::Curry1 { func, arg } => {
                if args.len() == 1 {
                    let pair = [arg, args[0]];
                    return self.apply_function(func, &pair, caller_env);
                }
                if args.len() <= 15 {
                    let mut buf = [Value::NIL; 16];
                    buf[0] = arg;
                    buf[1..=args.len()].copy_from_slice(args);
                    return self.apply_function(func, &buf[..=args.len()], caller_env);
                }
                let mut combined = Vec::with_capacity(1 + args.len());
                combined.push(arg);
                combined.extend_from_slice(args);
                self.apply_function(func, &combined, caller_env)
            }
            NativeClosure::RCurry1 { func, arg } => {
                if args.len() == 1 {
                    let pair = [args[0], arg];
                    return self.apply_function(func, &pair, caller_env);
                }
                if args.len() <= 15 {
                    let mut buf = [Value::NIL; 16];
                    buf[..args.len()].copy_from_slice(args);
                    buf[args.len()] = arg;
                    return self.apply_function(func, &buf[..=args.len()], caller_env);
                }
                let mut combined = Vec::with_capacity(args.len() + 1);
                combined.extend_from_slice(args);
                combined.push(arg);
                self.apply_function(func, &combined, caller_env)
            }
            NativeClosure::Compose2 { outer, inner } => {
                let first = self.apply_function(inner, args, caller_env)?;
                self.apply_function(outer, &[first], caller_env)
            }
            NativeClosure::Curry { func, fixed } => {
                let total = fixed.len() + args.len();
                if total <= 16 {
                    let mut buf = [Value::NIL; 16];
                    buf[..fixed.len()].copy_from_slice(&fixed);
                    buf[fixed.len()..total].copy_from_slice(args);
                    self.apply_function(func, &buf[..total], caller_env)
                } else {
                    let mut combined = Vec::with_capacity(total);
                    combined.extend_from_slice(&fixed);
                    combined.extend_from_slice(args);
                    self.apply_function(func, &combined, caller_env)
                }
            }
            NativeClosure::RCurry { func, fixed } => {
                let total = args.len() + fixed.len();
                if total <= 16 {
                    let mut buf = [Value::NIL; 16];
                    buf[..args.len()].copy_from_slice(args);
                    buf[args.len()..total].copy_from_slice(&fixed);
                    self.apply_function(func, &buf[..total], caller_env)
                } else {
                    let mut combined = Vec::with_capacity(total);
                    combined.extend_from_slice(args);
                    combined.extend_from_slice(&fixed);
                    self.apply_function(func, &combined, caller_env)
                }
            }
            NativeClosure::Compose { funcs } => {
                let Some((&last_fn, init_fns)) = funcs.split_last() else {
                    return Ok(args.first().copied().unwrap_or(Value::NIL));
                };
                let mut acc = self.apply_function(last_fn, args, caller_env)?;
                for &f in init_fns.iter().rev() {
                    acc = self.apply_function(f, &[acc], caller_env)?;
                }
                Ok(acc)
            }
            NativeClosure::Conjoin2 { p1, p2 } => {
                let v = self.apply_function(p1, args, caller_env)?;
                if v.is_nil() {
                    Ok(Value::NIL)
                } else {
                    self.apply_function(p2, args, caller_env)
                }
            }
            NativeClosure::Disjoin2 { p1, p2 } => {
                let v = self.apply_function(p1, args, caller_env)?;
                if v.is_truthy() {
                    Ok(v)
                } else {
                    self.apply_function(p2, args, caller_env)
                }
            }
            NativeClosure::Conjoin { preds } => {
                let mut last = Value::T;
                for &p in preds.iter() {
                    last = self.apply_function(p, args, caller_env)?;
                    if last.is_nil() {
                        return Ok(Value::NIL);
                    }
                }
                Ok(last)
            }
            NativeClosure::Disjoin { preds } => {
                for &p in preds.iter() {
                    let v = self.apply_function(p, args, caller_env)?;
                    if v.is_truthy() {
                        return Ok(v);
                    }
                }
                Ok(Value::NIL)
            }
        }
    }

    /// Apply a `Function` value (either a compiled/interpreted `Closure` or a Rust `BuiltinFn`).
    pub fn apply_function(
        &mut self,
        func: Value,
        args: &[Value],
        caller_env: &mut LexicalEnv,
    ) -> Result<Value, ControlSignal> {
        let resolved_func = self.resolve_callable(func)?;

        let Some((kind, idx)) = resolved_func.as_function() else {
            return Err(self.make_error(
                "TYPE-ERROR",
                &format!("{} is not a FUNCTION", self.heap.prin1(func)),
                func,
            ));
        };

        match kind {
            0 => {
                // Automatic Hot-Function Tier Promotion (Tier-0 AST -> Tier-1 Bytecode on 1st call)
                let c_idx = idx as usize;
                if let Some(bc_idx) = self.closures[c_idx].compiled_bc {
                    return self.exec_bytecode_closure_idx(idx, bc_idx, args);
                }
                if self.evaluator_mode() != EvaluatorMode::Interpret {
                    self.closures[c_idx].call_count += 1;
                    if self.closures[c_idx].call_count == 1
                        && let Ok(Some(bc_idx)) = self.compile_closure_idx(c_idx)
                    {
                        return self.exec_bytecode_closure_idx(idx, bc_idx, args);
                    }
                }

                // Lexical Closure (Tier-0 AST Interpreter)
                let closure_name = self.closures[c_idx].name;
                let closure_body = Rc::clone(&self.closures[c_idx].body);
                let mut call_env = self.closures[c_idx].env.clone();
                let nullary = self.closures[c_idx].params.required.is_empty()
                    && self.closures[c_idx].params.optional.is_empty()
                    && self.closures[c_idx].params.rest.is_none()
                    && self.closures[c_idx].params.keys.is_empty();
                let res = if nullary {
                    if !args.is_empty() {
                        return Err(self.make_error(
                            "PROGRAM-ERROR",
                            &format!(
                                "Too many arguments ({}) supplied to 0-arg function",
                                args.len()
                            ),
                            func,
                        ));
                    }
                    self.eval_body(&closure_body, &mut call_env)
                } else {
                    let params = Rc::clone(&self.closures[c_idx].params);
                    let mut dynamic_restores = Vec::new();
                    self.bind_lambda_list(
                        &params,
                        args,
                        &mut call_env,
                        &mut dynamic_restores,
                        func,
                    )?;
                    let r = self.eval_body(&closure_body, &mut call_env);
                    for (sym, old_val) in dynamic_restores.into_iter().rev() {
                        self.heap.symbols.get_mut(sym).value = old_val;
                    }
                    r
                };
                match res {
                    Ok(v) => Ok(v),
                    Err(ControlSignal::ReturnFrom { name, value })
                        if closure_name == Some(name) =>
                    {
                        Ok(value)
                    }
                    Err(other) => Err(other),
                }
            }
            1 => {
                // Builtin Rust Primitive
                let (_, f) = self.builtins[idx as usize];
                let _ = caller_env;
                f(self, args)
            }
            2 => {
                // Compiled Tier-1 Bytecode Function!
                self.exec_bytecode_idx(idx, args)
            }
            3 => {
                // Full CLOS Generic Function Dispatch with CPL, :around/:before/:after, and call-next-method!
                let mut cpl_specs: Vec<Option<rucl_core::ClassId>> = Vec::new();
                if let Some((cid, _)) = args.first().and_then(|v| v.as_instance()) {
                    for &anc in &self.classes[cid.0 as usize].cpl {
                        cpl_specs.push(Some(anc));
                    }
                }
                cpl_specs.push(None);

                let gf = self.generics[idx as usize].clone();
                let mut around = Vec::new();
                let mut before = Vec::new();
                let mut primary = Vec::new();
                let mut after = Vec::new();

                for spec in &cpl_specs {
                    for m in &gf.methods {
                        if m.specializer == *spec {
                            match m.qualifier {
                                MethodQualifier::Around => around.push(m.closure),
                                MethodQualifier::Before => before.push(m.closure),
                                MethodQualifier::Primary => primary.push(m.closure),
                                MethodQualifier::After => after.push(m.closure),
                            }
                        }
                    }
                }
                // ANSI CL: `:after` methods run least-specific first!
                after.reverse();

                if primary.is_empty() && around.is_empty() {
                    return Err(self.make_error(
                        "NO-APPLICABLE-METHOD",
                        &format!(
                            "No applicable method for generic function {}",
                            self.heap.symbols.name(gf.name)
                        ),
                        func,
                    ));
                }

                let mut steps: Vec<NextMethodStep> =
                    around.into_iter().map(NextMethodStep::Closure).collect();
                steps.push(NextMethodStep::CoreCombination {
                    before,
                    primary,
                    after,
                });
                self.exec_next_method_chain(args, &steps, caller_env, func)
            }
            4 => self.apply_native_closure(idx, args, caller_env),
            _ => Err(self.make_error("PROGRAM-ERROR", "Unknown function kind", func)),
        }
    }

    pub fn exec_next_method_chain(
        &mut self,
        args: &[Value],
        steps: &[NextMethodStep],
        caller_env: &mut LexicalEnv,
        func: Value,
    ) -> Result<Value, ControlSignal> {
        let Some((first, rest)) = steps.split_first() else {
            return Err(self.make_error(
                "NO-NEXT-METHOD",
                "CALL-NEXT-METHOD invoked when no next method exists",
                func,
            ));
        };
        match first {
            NextMethodStep::Closure(closure_val) => {
                self.next_method_stack.push((args.to_vec(), rest.to_vec()));
                let res = self.apply_function(*closure_val, args, caller_env);
                self.next_method_stack.pop();
                res
            }
            NextMethodStep::CoreCombination {
                before,
                primary,
                after,
            } => {
                for &b_fn in before {
                    self.apply_function(b_fn, args, caller_env)?;
                }
                let prim_steps: Vec<NextMethodStep> = primary
                    .iter()
                    .copied()
                    .map(NextMethodStep::Closure)
                    .collect();
                let primary_val =
                    self.exec_next_method_chain(args, &prim_steps, caller_env, func)?;
                for &a_fn in after {
                    self.apply_function(a_fn, args, caller_env)?;
                }
                Ok(primary_val)
            }
        }
    }

    fn bind_lambda_list(
        &mut self,
        params: &LambdaList,
        args: &[Value],
        call_env: &mut LexicalEnv,
        dynamic_restores: &mut Vec<(SymbolId, Value)>,
        func: Value,
    ) -> Result<(), ControlSignal> {
        let mut arg_idx = 0;

        // 1. Bind required parameters (including recursive destructuring patterns!)
        if args.len() < params.required.len() {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                &format!(
                    "Too few arguments (expected at least {}, got {})",
                    params.required.len(),
                    args.len()
                ),
                func,
            ));
        }
        for req_pat in &params.required {
            let val = args[arg_idx];
            arg_idx += 1;
            match req_pat {
                ParamPattern::Symbol(req_sym) => {
                    self.bind_param(*req_sym, val, call_env, dynamic_restores);
                }
                ParamPattern::Destructure(sub_ll) => {
                    let sub_args = self
                        .heap
                        .list_to_vec(val)
                        .map_err(|m| self.make_error("PROGRAM-ERROR", &m, val))?;
                    self.bind_lambda_list(sub_ll, &sub_args, call_env, dynamic_restores, func)?;
                }
            }
        }

        // 2. Bind `&optional` parameters
        for &(opt_sym, default_expr, supplied_p) in &params.optional {
            let (val, was_supplied) = if arg_idx < args.len() {
                let v = args[arg_idx];
                arg_idx += 1;
                (v, Value::T)
            } else {
                let v = self.eval(default_expr, call_env)?;
                (v, Value::NIL)
            };
            self.bind_param(opt_sym, val, call_env, dynamic_restores);
            if let Some(sp_sym) = supplied_p {
                self.bind_param(sp_sym, was_supplied, call_env, dynamic_restores);
            }
        }

        // 3. Bind `&rest` parameter
        if let Some(rest_sym) = params.rest {
            let rest_list = self.heap.list(&args[arg_idx..]);
            self.bind_param(rest_sym, rest_list, call_env, dynamic_restores);
        }

        // 4. Bind `&key` parameters
        if !params.keys.is_empty() {
            let key_slice = &args[arg_idx..];
            for &(kw_sym, var_sym, default_expr) in &params.keys {
                let kw_val = Value::from_symbol_raw(kw_sym.0);
                let mut found = None;
                for pair in key_slice.chunks(2) {
                    if pair.len() == 2 && pair[0] == kw_val {
                        found = Some(pair[1]);
                        break;
                    }
                }
                let val = if let Some(v) = found {
                    v
                } else {
                    self.eval(default_expr, call_env)?
                };
                self.bind_param(var_sym, val, call_env, dynamic_restores);
            }
        } else if params.rest.is_none() && arg_idx < args.len() {
            return Err(self.make_error(
                "PROGRAM-ERROR",
                &format!("Too many arguments: got {}", args.len()),
                func,
            ));
        }

        Ok(())
    }

    fn bind_param(
        &mut self,
        sym: SymbolId,
        val: Value,
        env: &mut LexicalEnv,
        dynamic_restores: &mut Vec<(SymbolId, Value)>,
    ) {
        if self.heap.symbols.get(sym).is_special {
            let old = self.heap.symbols.get(sym).value;
            dynamic_restores.push((sym, old));
            self.heap.symbols.get_mut(sym).value = val;
        } else {
            env.bind_var(sym, val);
        }
    }

    pub fn num_to_f64(&self, val: Value) -> Result<f64, ControlSignal> {
        if let Some(f) = val.as_f32() {
            return Ok(f as f64);
        }
        if let Some(f) = self.heap.get_f64(val) {
            return Ok(f);
        }
        if let Some((num, den)) = self.heap.get_rational(val) {
            return Ok((num as f64) / (den as f64));
        }
        Err(self.make_error("TYPE-ERROR", "Expected a REAL NUMBER", val))
    }

    #[inline]
    fn use_single_float(&self, a: Value, b: Value) -> bool {
        self.heap.get_double_f64(a).is_none()
            && self.heap.get_double_f64(b).is_none()
            && (a.as_f32().is_some() || b.as_f32().is_some())
    }

    fn float_bin_op<F32, F64>(
        &mut self,
        a: Value,
        b: Value,
        op32: F32,
        op64: F64,
    ) -> Result<Value, ControlSignal>
    where
        F32: FnOnce(f32, f32) -> f32,
        F64: FnOnce(f64, f64) -> f64,
    {
        if self.use_single_float(a, b) {
            let fa = self.num_to_f64(a)? as f32;
            let fb = self.num_to_f64(b)? as f32;
            return Ok(Value::from_f32(op32(fa, fb)));
        }
        let fa = self.num_to_f64(a)?;
        let fb = self.num_to_f64(b)?;
        Ok(self.heap.alloc_f64(op64(fa, fb)))
    }

    pub fn num_add(&mut self, a: Value, b: Value) -> Result<Value, ControlSignal> {
        // Fast path: Fixnum + Fixnum without overflow
        if let (Some(x), Some(y)) = (a.as_fixnum(), b.as_fixnum()) {
            return Ok(self.heap.alloc_int((x as i128) + (y as i128)));
        }
        // Complex contagion
        if self.heap.get_complex(a).is_some() || self.heap.get_complex(b).is_some() {
            let (ar, ai) = self
                .heap
                .get_complex(a)
                .unwrap_or((a, Value::from_fixnum(0)));
            let (br, bi) = self
                .heap
                .get_complex(b)
                .unwrap_or((b, Value::from_fixnum(0)));
            let r = self.num_add(ar, br)?;
            let i = self.num_add(ai, bi)?;
            return Ok(self.heap.alloc_complex(r, i));
        }
        // Exact Rational (Fixnum / Bignum / Ratio)
        if let (Some((n1, d1)), Some((n2, d2))) =
            (self.heap.get_rational(a), self.heap.get_rational(b))
        {
            if d1 == 1 && d2 == 1 {
                return Ok(self.heap.alloc_int(n1 + n2));
            }
            return self
                .heap
                .alloc_ratio(n1 * d2 + n2 * d1, d1 * d2)
                .map_err(|m| self.make_error("ARITHMETIC-ERROR", &m, a));
        }
        // Float contagion
        self.float_bin_op(a, b, |x, y| x + y, |x, y| x + y)
    }

    pub fn num_sub(&mut self, a: Value, b: Value) -> Result<Value, ControlSignal> {
        if let (Some(x), Some(y)) = (a.as_fixnum(), b.as_fixnum()) {
            return Ok(self.heap.alloc_int((x as i128) - (y as i128)));
        }
        if self.heap.get_complex(a).is_some() || self.heap.get_complex(b).is_some() {
            let (ar, ai) = self
                .heap
                .get_complex(a)
                .unwrap_or((a, Value::from_fixnum(0)));
            let (br, bi) = self
                .heap
                .get_complex(b)
                .unwrap_or((b, Value::from_fixnum(0)));
            let r = self.num_sub(ar, br)?;
            let i = self.num_sub(ai, bi)?;
            return Ok(self.heap.alloc_complex(r, i));
        }
        if let (Some((n1, d1)), Some((n2, d2))) =
            (self.heap.get_rational(a), self.heap.get_rational(b))
        {
            if d1 == 1 && d2 == 1 {
                return Ok(self.heap.alloc_int(n1 - n2));
            }
            return self
                .heap
                .alloc_ratio(n1 * d2 - n2 * d1, d1 * d2)
                .map_err(|m| self.make_error("ARITHMETIC-ERROR", &m, a));
        }
        self.float_bin_op(a, b, |x, y| x - y, |x, y| x - y)
    }

    pub fn num_mul(&mut self, a: Value, b: Value) -> Result<Value, ControlSignal> {
        if let (Some(x), Some(y)) = (a.as_fixnum(), b.as_fixnum()) {
            return Ok(self.heap.alloc_int((x as i128) * (y as i128)));
        }
        if self.heap.get_complex(a).is_some() || self.heap.get_complex(b).is_some() {
            // (ar + ai*i) * (br + bi*i) = (ar*br - ai*bi) + (ar*bi + ai*br)*i
            let (ar, ai) = self
                .heap
                .get_complex(a)
                .unwrap_or((a, Value::from_fixnum(0)));
            let (br, bi) = self
                .heap
                .get_complex(b)
                .unwrap_or((b, Value::from_fixnum(0)));
            let ar_br = self.num_mul(ar, br)?;
            let ai_bi = self.num_mul(ai, bi)?;
            let ar_bi = self.num_mul(ar, bi)?;
            let ai_br = self.num_mul(ai, br)?;
            let r = self.num_sub(ar_br, ai_bi)?;
            let i = self.num_add(ar_bi, ai_br)?;
            return Ok(self.heap.alloc_complex(r, i));
        }
        if let (Some((n1, d1)), Some((n2, d2))) =
            (self.heap.get_rational(a), self.heap.get_rational(b))
        {
            if d1 == 1 && d2 == 1 {
                return Ok(self.heap.alloc_int(n1 * n2));
            }
            return self
                .heap
                .alloc_ratio(n1 * n2, d1 * d2)
                .map_err(|m| self.make_error("ARITHMETIC-ERROR", &m, a));
        }
        self.float_bin_op(a, b, |x, y| x * y, |x, y| x * y)
    }

    pub fn num_div(&mut self, a: Value, b: Value) -> Result<Value, ControlSignal> {
        // Exact rational division produces exact Ratios (or demotes to Integer when divisible)!
        if let (Some((n1, d1)), Some((n2, d2))) =
            (self.heap.get_rational(a), self.heap.get_rational(b))
        {
            if n2 == 0 {
                return Err(self.make_error(
                    "DIVISION-BY-ZERO",
                    "Arithmetic error DIVISION-BY-ZERO",
                    b,
                ));
            }
            return self
                .heap
                .alloc_ratio(n1 * d2, d1 * n2)
                .map_err(|m| self.make_error("DIVISION-BY-ZERO", &m, b));
        }
        let fa = self.num_to_f64(a)?;
        let fb = self.num_to_f64(b)?;
        if fb == 0.0 {
            return Err(self.make_error(
                "DIVISION-BY-ZERO",
                "Arithmetic error DIVISION-BY-ZERO",
                b,
            ));
        }
        if self.use_single_float(a, b) {
            Ok(Value::from_f32((fa as f32) / (fb as f32)))
        } else {
            Ok(self.heap.alloc_f64(fa / fb))
        }
    }

    pub fn num_partial_cmp(
        &self,
        a: Value,
        b: Value,
    ) -> Result<Option<std::cmp::Ordering>, ControlSignal> {
        if let (Some(x), Some(y)) = (a.as_fixnum(), b.as_fixnum()) {
            return Ok(Some(x.cmp(&y)));
        }
        if let (Some((n1, d1)), Some((n2, d2))) =
            (self.heap.get_rational(a), self.heap.get_rational(b))
        {
            return Ok(Some((n1 * d2).cmp(&(n2 * d1))));
        }
        let fa = self.num_to_f64(a)?;
        let fb = self.num_to_f64(b)?;
        Ok(fa.partial_cmp(&fb))
    }

    pub fn num_cmp(&self, a: Value, b: Value) -> Result<std::cmp::Ordering, ControlSignal> {
        Ok(self
            .num_partial_cmp(a, b)?
            .unwrap_or(std::cmp::Ordering::Equal))
    }

    /// Recursive ANSI Common Lisp `FORMAT` engine supporting `~A`, `~S`, `~D`, `~X`, `~B`, `~O`,
    /// `~{...~^...~}` iteration, `~:[false~;true~]` / `~[...~]` conditionals, `~%`, `~&`, and `~~`.
    pub fn format_control(&self, fmt_str: &str, args: &[Value]) -> (String, usize, bool) {
        use std::fmt::Write as _;
        let mut out = String::new();
        let bytes = fmt_str.as_bytes();
        let mut pos = 0;
        let mut arg_idx = 0;

        while pos < bytes.len() {
            let ch = fmt_str[pos..].chars().next().unwrap_or('\0');
            pos += ch.len_utf8();
            if ch != '~' {
                out.push(ch);
                continue;
            }
            if pos >= bytes.len() {
                break;
            }
            let mut colon_mod = false;
            if bytes[pos] == b':' {
                colon_mod = true;
                pos += 1;
            }
            if pos >= bytes.len() {
                break;
            }
            let dir = fmt_str[pos..].chars().next().unwrap_or('\0');
            pos += dir.len_utf8();

            match dir {
                'a' | 'A' | 'd' | 'D' => {
                    if let Some(&v) = args.get(arg_idx) {
                        out.push_str(&self.heap.princ(v));
                        arg_idx += 1;
                    }
                }
                's' | 'S' => {
                    if let Some(&v) = args.get(arg_idx) {
                        out.push_str(&self.heap.prin1(v));
                        arg_idx += 1;
                    }
                }
                'x' | 'X' => {
                    if let Some(&v) = args.get(arg_idx) {
                        let n = self.heap.get_int(v).unwrap_or(0);
                        let _ = write!(out, "{n:X}");
                        arg_idx += 1;
                    }
                }
                'b' | 'B' => {
                    if let Some(&v) = args.get(arg_idx) {
                        let n = self.heap.get_int(v).unwrap_or(0);
                        let _ = write!(out, "{n:b}");
                        arg_idx += 1;
                    }
                }
                'o' | 'O' => {
                    if let Some(&v) = args.get(arg_idx) {
                        let n = self.heap.get_int(v).unwrap_or(0);
                        let _ = write!(out, "{n:o}");
                        arg_idx += 1;
                    }
                }
                '%' => out.push('\n'),
                '&' => {
                    if !out.is_empty() && !out.ends_with('\n') {
                        out.push('\n');
                    }
                }
                '~' => out.push('~'),
                '^' => {
                    if arg_idx >= args.len() {
                        return (out, arg_idx, true);
                    }
                }
                '{' => {
                    // Find matching `~}`
                    if let Some(end_rel) = fmt_str[pos..].find("~}") {
                        let body = &fmt_str[pos..pos + end_rel];
                        pos += end_rel + 2;
                        if let Some(&list_arg) = args.get(arg_idx) {
                            arg_idx += 1;
                            let items = self.heap.list_to_vec(list_arg).unwrap_or_default();
                            let mut sub_idx = 0;
                            while sub_idx < items.len() {
                                let (chunk, consumed, escaped) =
                                    self.format_control(body, &items[sub_idx..]);
                                out.push_str(&chunk);
                                if consumed == 0 {
                                    break;
                                }
                                sub_idx += consumed;
                                if escaped {
                                    break;
                                }
                            }
                        }
                    }
                }
                '[' => {
                    // Find matching `~]` and split clauses by `~;`
                    if let Some(end_rel) = fmt_str[pos..].find("~]") {
                        let body = &fmt_str[pos..pos + end_rel];
                        pos += end_rel + 2;
                        let clauses: Vec<&str> = body.split("~;").collect();
                        if let Some(&cond_arg) = args.get(arg_idx) {
                            arg_idx += 1;
                            let branch_idx = if colon_mod {
                                usize::from(cond_arg.is_truthy())
                            } else {
                                cond_arg.as_fixnum().unwrap_or(0) as usize
                            };
                            if let Some(&chosen) = clauses.get(branch_idx) {
                                let (chunk, consumed, _) =
                                    self.format_control(chosen, &args[arg_idx..]);
                                out.push_str(&chunk);
                                arg_idx += consumed;
                            }
                        }
                    }
                }
                other => out.push(other),
            }
        }
        (out, arg_idx, false)
    }

    fn def_builtin_in_pkg(&mut self, pkg: &str, name: &'static str, func: BuiltinFn) {
        let idx = self.builtins.len() as u32;
        self.builtins.push((name, func));
        let pkg_id = self
            .heap
            .symbols
            .find_package(pkg)
            .unwrap_or_else(|| self.heap.symbols.make_package(pkg, &[], &[]));
        let sym = self.heap.symbols.intern_in(pkg_id, name);
        self.heap.symbols.export(pkg_id, sym);
        self.heap.symbols.get_mut(sym).function = Value::from_function(1, idx);
    }

    fn def_builtin(&mut self, name: &'static str, func: BuiltinFn) {
        let idx = self.builtins.len() as u32;
        self.builtins.push((name, func));
        let sym_val = self.heap.symbols.intern_cl(name);
        let sym = SymbolId(sym_val.as_symbol_raw().unwrap());
        self.heap.symbols.get_mut(sym).function = Value::from_function(1, idx);
    }

    #[allow(clippy::too_many_lines)]
    fn register_core_primitives(&mut self) {
        // Cons & List Primitives
        self.def_builtin("CONS", |vm, args| {
            if args.len() != 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "CONS requires 2 arguments",
                    Value::NIL,
                ));
            }
            Ok(vm.heap.cons(args[0], args[1]))
        });
        self.def_builtin("CAR", |vm, args| {
            vm.heap
                .car(args[0])
                .map_err(|m| vm.make_error("TYPE-ERROR", &m, args[0]))
        });
        self.def_builtin("CDR", |vm, args| {
            vm.heap
                .cdr(args[0])
                .map_err(|m| vm.make_error("TYPE-ERROR", &m, args[0]))
        });
        self.def_builtin("FIRST", |vm, args| {
            vm.heap
                .car(args[0])
                .map_err(|m| vm.make_error("TYPE-ERROR", &m, args[0]))
        });
        self.def_builtin("REST", |vm, args| {
            vm.heap
                .cdr(args[0])
                .map_err(|m| vm.make_error("TYPE-ERROR", &m, args[0]))
        });
        self.def_builtin("RPLACA", |vm, args| {
            let Some(cid) = args[0].as_cons() else {
                return Err(vm.make_error("TYPE-ERROR", "RPLACA requires a CONS", args[0]));
            };
            vm.heap.conses.set_car(cid, args[1]);
            Ok(args[0])
        });
        self.def_builtin("RPLACD", |vm, args| {
            let Some(cid) = args[0].as_cons() else {
                return Err(vm.make_error("TYPE-ERROR", "RPLACD requires a CONS", args[0]));
            };
            vm.heap.conses.set_cdr(cid, args[1]);
            Ok(args[0])
        });
        self.def_builtin("LIST", |vm, args| Ok(vm.heap.list(args)));
        self.def_builtin("APPEND", |vm, args| {
            if args.is_empty() {
                return Ok(Value::NIL);
            }
            let mut prefix = Vec::new();
            for &list in &args[..args.len() - 1] {
                let items = vm
                    .heap
                    .list_to_vec(list)
                    .map_err(|m| vm.make_error("TYPE-ERROR", &m, list))?;
                prefix.extend(items);
            }
            let mut acc = args[args.len() - 1];
            for &item in prefix.iter().rev() {
                acc = vm.heap.cons(item, acc);
            }
            Ok(acc)
        });
        self.def_builtin("REVERSE", |vm, args| {
            let items = vm
                .heap
                .list_to_vec(args[0])
                .map_err(|m| vm.make_error("TYPE-ERROR", &m, args[0]))?;
            let mut acc = Value::NIL;
            for item in items {
                acc = vm.heap.cons(item, acc);
            }
            Ok(acc)
        });
        self.def_builtin("LENGTH", |vm, args| {
            let v = args[0];
            if v.is_list() {
                let items = vm
                    .heap
                    .list_to_vec(v)
                    .map_err(|m| vm.make_error("TYPE-ERROR", &m, v))?;
                Ok(Value::from_fixnum(items.len() as i64))
            } else if let Some(s) = vm.heap.get_str(v) {
                Ok(Value::from_fixnum(s.chars().count() as i64))
            } else if let Some((_, idx)) = v.as_vector() {
                let len = match &vm.heap.vectors[idx as usize] {
                    SpecializedVector::General(vec) => vec.len(),
                    SpecializedVector::String(s) => s.len(),
                    SpecializedVector::F64(vec) => vec.len(),
                    SpecializedVector::I32(vec) => vec.len(),
                    SpecializedVector::U8(vec) => vec.len(),
                };
                Ok(Value::from_fixnum(len as i64))
            } else {
                Err(vm.make_error("TYPE-ERROR", "Not a sequence", v))
            }
        });
        self.def_builtin("NTH", |vm, args| {
            let n = args[0]
                .as_fixnum()
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected integer index", args[0]))?;
            let items = vm
                .heap
                .list_to_vec(args[1])
                .map_err(|m| vm.make_error("TYPE-ERROR", &m, args[1]))?;
            Ok(items.get(n as usize).copied().unwrap_or(Value::NIL))
        });

        // Type Predicates & Equality
        self.def_builtin("EQ", |_, args| {
            Ok(if args[0] == args[1] {
                Value::T
            } else {
                Value::NIL
            })
        });
        self.def_builtin("EQL", |vm, args| {
            let eq = args[0] == args[1]
                || (vm.heap.get_double_f64(args[0]).is_some()
                    && vm.heap.get_double_f64(args[0]) == vm.heap.get_double_f64(args[1]));
            Ok(if eq { Value::T } else { Value::NIL })
        });
        self.def_builtin("EQUAL", |vm, args| {
            Ok(if vm.heap.prin1(args[0]) == vm.heap.prin1(args[1]) {
                Value::T
            } else {
                Value::NIL
            })
        });
        self.def_builtin("NULL", |_, args| {
            Ok(if args[0].is_nil() {
                Value::T
            } else {
                Value::NIL
            })
        });
        self.def_builtin("NOT", |_, args| {
            Ok(if args[0].is_nil() {
                Value::T
            } else {
                Value::NIL
            })
        });
        self.def_builtin("ATOM", |_, args| {
            Ok(if args[0].is_atom() {
                Value::T
            } else {
                Value::NIL
            })
        });
        self.def_builtin("CONSP", |_, args| {
            Ok(if args[0].is_cons() {
                Value::T
            } else {
                Value::NIL
            })
        });
        self.def_builtin("LISTP", |_, args| {
            Ok(if args[0].is_list() {
                Value::T
            } else {
                Value::NIL
            })
        });
        self.def_builtin("SYMBOLP", |_, args| {
            Ok(if args[0].is_symbol() {
                Value::T
            } else {
                Value::NIL
            })
        });
        self.def_builtin("NUMBERP", |_, args| {
            let is_num = matches!(
                args[0].tag(),
                Tag::Fixnum | Tag::SingleFloat | Tag::HeapNumber
            );
            Ok(if is_num { Value::T } else { Value::NIL })
        });
        self.def_builtin("INTEGERP", |vm, args| {
            Ok(if vm.heap.get_int(args[0]).is_some() {
                Value::T
            } else {
                Value::NIL
            })
        });
        self.def_builtin("RATIONALP", |vm, args| {
            Ok(if vm.heap.get_rational(args[0]).is_some() {
                Value::T
            } else {
                Value::NIL
            })
        });
        self.def_builtin("FLOATP", |vm, args| {
            Ok(
                if args[0].as_f32().is_some() || vm.heap.get_f64(args[0]).is_some() {
                    Value::T
                } else {
                    Value::NIL
                },
            )
        });
        self.def_builtin("REALP", |vm, args| {
            let is_real = args[0].as_f32().is_some()
                || vm.heap.get_rational(args[0]).is_some()
                || vm.heap.get_f64(args[0]).is_some();
            Ok(if is_real { Value::T } else { Value::NIL })
        });
        self.def_builtin("COMPLEXP", |vm, args| {
            Ok(if vm.heap.get_complex(args[0]).is_some() {
                Value::T
            } else {
                Value::NIL
            })
        });
        self.def_builtin("STRINGP", |vm, args| {
            Ok(if vm.heap.get_str(args[0]).is_some() {
                Value::T
            } else {
                Value::NIL
            })
        });
        self.def_builtin("FUNCTIONP", |_, args| {
            Ok(if args[0].tag() == Tag::Function {
                Value::T
            } else {
                Value::NIL
            })
        });

        // Full ANSI Numerical Tower Arithmetic (`+`, `-`, `*`, `/`)
        self.def_builtin("+", |vm, args| {
            let mut acc = Value::from_fixnum(0);
            for &a in args {
                acc = vm.num_add(acc, a)?;
            }
            Ok(acc)
        });

        self.def_builtin("-", |vm, args| {
            if args.is_empty() {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "- requires at least 1 argument",
                    Value::NIL,
                ));
            }
            if args.len() == 1 {
                return vm.num_sub(Value::from_fixnum(0), args[0]);
            }
            let mut acc = args[0];
            for &a in &args[1..] {
                acc = vm.num_sub(acc, a)?;
            }
            Ok(acc)
        });

        self.def_builtin("*", |vm, args| {
            let mut acc = Value::from_fixnum(1);
            for &a in args {
                acc = vm.num_mul(acc, a)?;
            }
            Ok(acc)
        });

        self.def_builtin("/", |vm, args| {
            if args.is_empty() {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "/ requires at least 1 argument",
                    Value::NIL,
                ));
            }
            if args.len() == 1 {
                return vm.num_div(Value::from_fixnum(1), args[0]);
            }
            let mut acc = args[0];
            for &a in &args[1..] {
                acc = vm.num_div(acc, a)?;
            }
            Ok(acc)
        });

        self.def_builtin("NUMERATOR", |vm, args| {
            let (num, _) = vm
                .heap
                .get_rational(args[0])
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected a RATIONAL", args[0]))?;
            Ok(vm.heap.alloc_int(num))
        });

        self.def_builtin("DENOMINATOR", |vm, args| {
            let (_, den) = vm
                .heap
                .get_rational(args[0])
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected a RATIONAL", args[0]))?;
            Ok(vm.heap.alloc_int(den))
        });

        self.def_builtin("COMPLEX", |vm, args| {
            let real = args[0];
            let imag = args.get(1).copied().unwrap_or(Value::from_fixnum(0));
            Ok(vm.heap.alloc_complex(real, imag))
        });

        self.def_builtin("REALPART", |vm, args| {
            if let Some((r, _)) = vm.heap.get_complex(args[0]) {
                Ok(r)
            } else {
                Ok(args[0])
            }
        });

        self.def_builtin("IMAGPART", |vm, args| {
            if let Some((_, i)) = vm.heap.get_complex(args[0]) {
                Ok(i)
            } else {
                Ok(Value::from_fixnum(0))
            }
        });

        self.def_builtin("CONJUGATE", |vm, args| {
            if let Some((r, i)) = vm.heap.get_complex(args[0]) {
                let neg_i = vm.num_sub(Value::from_fixnum(0), i)?;
                Ok(vm.heap.alloc_complex(r, neg_i))
            } else {
                Ok(args[0])
            }
        });

        self.def_builtin("EXPT", |vm, args| {
            let base = args[0];
            let power = args[1];
            if let (Some(b), Some(p)) = (vm.heap.get_int(base), vm.heap.get_int(power)) {
                if p >= 0 {
                    let res = b.pow(p as u32);
                    return Ok(vm.heap.alloc_int(res));
                }
                let den = b.pow((-p) as u32);
                return vm
                    .heap
                    .alloc_ratio(1, den)
                    .map_err(|m| vm.make_error("DIVISION-BY-ZERO", &m, power));
            }
            let bf = vm.num_to_f64(base)?;
            let pf = vm.num_to_f64(power)?;
            Ok(vm.heap.alloc_f64(bf.powf(pf)))
        });

        self.def_builtin("SQRT", |vm, args| {
            let f = vm.num_to_f64(args[0])?;
            Ok(vm.heap.alloc_f64(f.sqrt()))
        });
        self.def_builtin("SIN", |vm, args| {
            let f = vm.num_to_f64(args[0])?;
            Ok(vm.heap.alloc_f64(f.sin()))
        });
        self.def_builtin("COS", |vm, args| {
            let f = vm.num_to_f64(args[0])?;
            Ok(vm.heap.alloc_f64(f.cos()))
        });
        self.def_builtin("EXP", |vm, args| {
            let f = vm.num_to_f64(args[0])?;
            Ok(vm.heap.alloc_f64(f.exp()))
        });
        self.def_builtin("LOG", |vm, args| {
            let f = vm.num_to_f64(args[0])?;
            let res = if let Some(&base) = args.get(1) {
                f.log(vm.num_to_f64(base)?)
            } else {
                f.ln()
            };
            Ok(vm.heap.alloc_f64(res))
        });

        self.def_builtin("ABS", |vm, args| {
            if let Some(n) = vm.heap.get_int(args[0]) {
                return Ok(vm.heap.alloc_int(n.abs()));
            }
            if let Some((num, den)) = vm.heap.get_ratio(args[0]) {
                return vm
                    .heap
                    .alloc_ratio(num.abs(), den)
                    .map_err(|m| vm.make_error("ARITHMETIC-ERROR", &m, args[0]));
            }
            let f = vm.num_to_f64(args[0])?;
            Ok(vm.heap.alloc_f64(f.abs()))
        });

        self.def_builtin("MIN", |vm, args| {
            let mut best = args[0];
            for &a in &args[1..] {
                if vm.num_cmp(a, best)? == std::cmp::Ordering::Less {
                    best = a;
                }
            }
            Ok(best)
        });

        self.def_builtin("MAX", |vm, args| {
            let mut best = args[0];
            for &a in &args[1..] {
                if vm.num_cmp(a, best)? == std::cmp::Ordering::Greater {
                    best = a;
                }
            }
            Ok(best)
        });

        self.def_builtin("GCD", |vm, args| {
            let mut acc = 0_u128;
            for &a in args {
                let n = vm
                    .heap
                    .get_int(a)
                    .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected INTEGER", a))?;
                acc = Heap::gcd_u128(acc, n.unsigned_abs());
            }
            Ok(vm.heap.alloc_int(acc as i128))
        });

        self.def_builtin("LCM", |vm, args| {
            if args.is_empty() {
                return Ok(Value::from_fixnum(1));
            }
            let mut acc = 1_u128;
            for &a in args {
                let n = vm
                    .heap
                    .get_int(a)
                    .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected INTEGER", a))?
                    .unsigned_abs();
                if n == 0 {
                    return Ok(Value::from_fixnum(0));
                }
                let g = Heap::gcd_u128(acc, n);
                acc = (acc / g) * n;
            }
            Ok(vm.heap.alloc_int(acc as i128))
        });

        self.def_builtin("FLOOR", |vm, args| {
            let a = vm
                .heap
                .get_int(args[0])
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected INTEGER", args[0]))?;
            let b = args
                .get(1)
                .map_or(Some(1), |&v| vm.heap.get_int(v))
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected INTEGER", args[1]))?;
            if b == 0 {
                return Err(vm.make_error("DIVISION-BY-ZERO", "FLOOR by zero", args[0]));
            }
            let q = a.div_euclid(b);
            let r = a.rem_euclid(b);
            let qv = vm.heap.alloc_int(q);
            let rv = vm.heap.alloc_int(r);
            vm.multiple_values = vec![qv, rv];
            Ok(qv)
        });

        self.def_builtin("TRUNCATE", |vm, args| {
            let a = vm
                .heap
                .get_int(args[0])
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected INTEGER", args[0]))?;
            let b = args
                .get(1)
                .map_or(Some(1), |&v| vm.heap.get_int(v))
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected INTEGER", args[1]))?;
            if b == 0 {
                return Err(vm.make_error("DIVISION-BY-ZERO", "TRUNCATE by zero", args[0]));
            }
            let q = a / b;
            let r = a % b;
            let qv = vm.heap.alloc_int(q);
            let rv = vm.heap.alloc_int(r);
            vm.multiple_values = vec![qv, rv];
            Ok(qv)
        });

        self.def_builtin("CEILING", |vm, args| {
            let a = vm
                .heap
                .get_int(args[0])
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected INTEGER", args[0]))?;
            let b = args
                .get(1)
                .map_or(Some(1), |&v| vm.heap.get_int(v))
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected INTEGER", args[1]))?;
            if b == 0 {
                return Err(vm.make_error("DIVISION-BY-ZERO", "CEILING by zero", args[0]));
            }
            let mut q = a / b;
            let r_trunc = a % b;
            if r_trunc != 0 && ((a > 0) == (b > 0)) {
                q += 1;
            }
            let r = a - q * b;
            let qv = vm.heap.alloc_int(q);
            let rv = vm.heap.alloc_int(r);
            vm.multiple_values = vec![qv, rv];
            Ok(qv)
        });

        self.def_builtin("MOD", |vm, args| {
            let a = vm.heap.get_int(args[0]).unwrap_or(0);
            let b = vm.heap.get_int(args[1]).unwrap_or(1);
            if b == 0 {
                return Err(vm.make_error("DIVISION-BY-ZERO", "MOD by zero", args[1]));
            }
            Ok(vm.heap.alloc_int(a.rem_euclid(b)))
        });

        self.def_builtin("REM", |vm, args| {
            let a = vm.heap.get_int(args[0]).unwrap_or(0);
            let b = vm.heap.get_int(args[1]).unwrap_or(1);
            if b == 0 {
                return Err(vm.make_error("DIVISION-BY-ZERO", "REM by zero", args[1]));
            }
            Ok(vm.heap.alloc_int(a % b))
        });

        // Bitwise Integer Operations (`LOGAND`, `LOGIOR`, `LOGXOR`, `LOGNOT`, `ASH`)
        self.def_builtin("LOGAND", |vm, args| {
            let mut acc = -1_i128;
            for &a in args {
                acc &= vm.heap.get_int(a).unwrap_or(0);
            }
            Ok(vm.heap.alloc_int(acc))
        });
        self.def_builtin("LOGIOR", |vm, args| {
            let mut acc = 0_i128;
            for &a in args {
                acc |= vm.heap.get_int(a).unwrap_or(0);
            }
            Ok(vm.heap.alloc_int(acc))
        });
        self.def_builtin("LOGXOR", |vm, args| {
            let mut acc = 0_i128;
            for &a in args {
                acc ^= vm.heap.get_int(a).unwrap_or(0);
            }
            Ok(vm.heap.alloc_int(acc))
        });
        self.def_builtin("LOGNOT", |vm, args| {
            let n = vm.heap.get_int(args[0]).unwrap_or(0);
            Ok(vm.heap.alloc_int(!n))
        });
        self.def_builtin("ASH", |vm, args| {
            let n = vm.heap.get_int(args[0]).unwrap_or(0);
            let shift = vm.heap.get_int(args[1]).unwrap_or(0);
            let res = if shift >= 0 {
                n << (shift as u32)
            } else {
                n >> ((-shift) as u32)
            };
            Ok(vm.heap.alloc_int(res))
        });

        self.def_builtin("1+", |vm, args| vm.num_add(args[0], Value::from_fixnum(1)));
        self.def_builtin("1-", |vm, args| vm.num_sub(args[0], Value::from_fixnum(1)));

        // Numeric Comparisons (`=`, `/=`, `<`, `<=`, `>`, `>=`) across the entire Numerical Tower!
        self.def_builtin("=", |vm, args| {
            for w in args.windows(2) {
                if let (Some((r1, i1)), Some((r2, i2))) =
                    (vm.heap.get_complex(w[0]), vm.heap.get_complex(w[1]))
                {
                    if vm.num_partial_cmp(r1, r2)? != Some(std::cmp::Ordering::Equal)
                        || vm.num_partial_cmp(i1, i2)? != Some(std::cmp::Ordering::Equal)
                    {
                        return Ok(Value::NIL);
                    }
                } else if vm.heap.get_complex(w[0]).is_some()
                    || vm.heap.get_complex(w[1]).is_some()
                    || vm.num_partial_cmp(w[0], w[1])? != Some(std::cmp::Ordering::Equal)
                {
                    return Ok(Value::NIL);
                }
            }
            Ok(Value::T)
        });
        self.def_builtin("<", |vm, args| {
            for w in args.windows(2) {
                if vm.num_partial_cmp(w[0], w[1])? != Some(std::cmp::Ordering::Less) {
                    return Ok(Value::NIL);
                }
            }
            Ok(Value::T)
        });
        self.def_builtin("<=", |vm, args| {
            for w in args.windows(2) {
                if !matches!(
                    vm.num_partial_cmp(w[0], w[1])?,
                    Some(std::cmp::Ordering::Less | std::cmp::Ordering::Equal)
                ) {
                    return Ok(Value::NIL);
                }
            }
            Ok(Value::T)
        });
        self.def_builtin(">", |vm, args| {
            for w in args.windows(2) {
                if vm.num_partial_cmp(w[0], w[1])? != Some(std::cmp::Ordering::Greater) {
                    return Ok(Value::NIL);
                }
            }
            Ok(Value::T)
        });
        self.def_builtin(">=", |vm, args| {
            for w in args.windows(2) {
                if !matches!(
                    vm.num_partial_cmp(w[0], w[1])?,
                    Some(std::cmp::Ordering::Greater | std::cmp::Ordering::Equal)
                ) {
                    return Ok(Value::NIL);
                }
            }
            Ok(Value::T)
        });

        // Higher-Order Functions & Dynamic Evaluation (`FUNCALL`, `APPLY`, `EVAL`, `VALUES`)
        self.def_builtin("FUNCALL", |vm, args| {
            if args.is_empty() {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "FUNCALL requires a function",
                    Value::NIL,
                ));
            }
            let mut env = LexicalEnv::new();
            vm.apply_function(args[0], &args[1..], &mut env)
        });
        self.def_builtin("APPLY", |vm, args| {
            if args.len() < 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "APPLY requires function and argument list",
                    Value::NIL,
                ));
            }
            let mut call_args = args[1..args.len() - 1].to_vec();
            let tail_items = vm
                .heap
                .list_to_vec(args[args.len() - 1])
                .map_err(|m| vm.make_error("TYPE-ERROR", &m, args[args.len() - 1]))?;
            call_args.extend(tail_items);
            let mut env = LexicalEnv::new();
            vm.apply_function(args[0], &call_args, &mut env)
        });
        self.def_builtin("EVAL", |vm, args| {
            let form = args.first().copied().unwrap_or(Value::NIL);
            vm.eval_toplevel(form)
        });
        self.def_builtin("PROCLAIM", |vm, args| {
            if let Some(&spec) = args.first()
                && spec.is_cons()
                && let Ok(items) = vm.heap.list_to_vec(spec)
                && let Some(sr) = items.first().and_then(|v| v.as_symbol_raw())
                && vm.heap.symbols.name(SymbolId(sr)) == "SPECIAL"
            {
                for &v in &items[1..] {
                    if let Some(s) = v.as_symbol_raw() {
                        vm.heap.symbols.get_mut(SymbolId(s)).is_special = true;
                    }
                }
            }
            Ok(Value::NIL)
        });
        self.def_builtin("VALUES", |vm, args| {
            vm.multiple_values = args.to_vec();
            Ok(args.first().copied().unwrap_or(Value::NIL))
        });
        self.def_builtin("ERROR", |vm, args| {
            if let Some(&first) = args.first()
                && let Some(sym_raw) = first.as_symbol_raw()
                && let Some(&class_id) = vm.class_by_name.get(&SymbolId(sym_raw))
            {
                let cond_name = vm.heap.symbols.name(SymbolId(sym_raw)).to_string();
                let meta = vm.classes[class_id.0 as usize].clone();
                let mut slot_vals = Vec::with_capacity(meta.slots.len());
                let kw_args = &args[1..];
                for &(_, initarg_opt, default_val) in &meta.slots {
                    let mut found = None;
                    if let Some(init_kw) = initarg_opt {
                        let kw_val = Value::from_symbol_raw(init_kw.0);
                        for pair in kw_args.chunks(2) {
                            if pair.len() == 2 && pair[0] == kw_val {
                                found = Some(pair[1]);
                                break;
                            }
                        }
                    }
                    slot_vals.push(found.unwrap_or(default_val));
                }
                let inst = vm.heap.alloc_instance(class_id, slot_vals);
                return Err(ControlSignal::Condition(ConditionReport {
                    condition_type: cond_name.clone(),
                    message: cond_name,
                    form: "NIL".to_string(),
                    restarts: vm.active_restarts.clone(),
                    instance: Some(inst),
                }));
            }
            let msg = if let Some(first) = args.first() {
                vm.heap.princ(*first)
            } else {
                "Error signaled".to_string()
            };
            Err(vm.make_error("SIMPLE-ERROR", &msg, Value::NIL))
        });

        // Rich `FORMAT` (supports `nil`, `t`, or string-stream, `~A`, `~S`, `~D`, `~X`, `~B`, `~O`, `~{...~^...~}`, `~[...~]`, `~%`, `~~`)
        self.def_builtin("FORMAT", |vm, args| {
            if args.len() < 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "FORMAT requires destination and control-string",
                    Value::NIL,
                ));
            }
            let dest = args[0];
            let fmt_str = vm.heap.get_str(args[1]).ok_or_else(|| {
                vm.make_error("TYPE-ERROR", "FORMAT control must be a string", args[1])
            })?;
            let (out, _, _) = vm.format_control(&fmt_str, &args[2..]);
            if dest.is_nil() {
                Ok(vm.heap.alloc_str(&out))
            } else if let Some((1, s_idx)) = dest.as_vector() {
                if let SpecializedVector::String(buf) = &mut vm.heap.vectors[s_idx as usize] {
                    buf.push_str(&out);
                }
                Ok(Value::NIL)
            } else {
                vm.stdout_capture.push_str(&out);
                Ok(Value::NIL)
            }
        });

        // Stream & String I/O (`PRINC`, `PRIN1`, `PRINT`, `TERPRI`, `PRIN1-TO-STRING`, `PRINC-TO-STRING`, `WRITE-TO-STRING`, `READ-FROM-STRING`)
        self.def_builtin("PRINC", |vm, args| {
            let val = args[0];
            let s = vm.heap.princ(val);
            if let Some(stream) = args.get(1)
                && let Some((1, s_idx)) = stream.as_vector()
            {
                if let SpecializedVector::String(buf) = &mut vm.heap.vectors[s_idx as usize] {
                    buf.push_str(&s);
                }
            } else {
                vm.stdout_capture.push_str(&s);
            }
            Ok(val)
        });
        self.def_builtin("PRIN1", |vm, args| {
            let val = args[0];
            let s = vm.heap.prin1(val);
            if let Some(stream) = args.get(1)
                && let Some((1, s_idx)) = stream.as_vector()
            {
                if let SpecializedVector::String(buf) = &mut vm.heap.vectors[s_idx as usize] {
                    buf.push_str(&s);
                }
            } else {
                vm.stdout_capture.push_str(&s);
            }
            Ok(val)
        });
        self.def_builtin("PRINT", |vm, args| {
            let val = args[0];
            let s = format!("\n{} ", vm.heap.prin1(val));
            if let Some(stream) = args.get(1)
                && let Some((1, s_idx)) = stream.as_vector()
            {
                if let SpecializedVector::String(buf) = &mut vm.heap.vectors[s_idx as usize] {
                    buf.push_str(&s);
                }
            } else {
                vm.stdout_capture.push_str(&s);
            }
            Ok(val)
        });
        self.def_builtin("TERPRI", |vm, args| {
            if let Some(stream) = args.first()
                && let Some((1, s_idx)) = stream.as_vector()
            {
                if let SpecializedVector::String(buf) = &mut vm.heap.vectors[s_idx as usize] {
                    buf.push('\n');
                }
            } else {
                vm.stdout_capture.push('\n');
            }
            Ok(Value::NIL)
        });
        self.def_builtin("PRIN1-TO-STRING", |vm, args| {
            let s = vm.heap.prin1(args[0]);
            Ok(vm.heap.alloc_str(&s))
        });
        self.def_builtin("PRINC-TO-STRING", |vm, args| {
            let s = vm.heap.princ(args[0]);
            Ok(vm.heap.alloc_str(&s))
        });
        self.def_builtin("WRITE-TO-STRING", |vm, args| {
            let s = vm.heap.prin1(args[0]);
            Ok(vm.heap.alloc_str(&s))
        });
        self.def_builtin("READ-FROM-STRING", |vm, args| {
            let raw_s = vm
                .heap
                .get_str(args[0])
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected a STRING", args[0]))?;
            let s = vm.preprocess_reader_macros(&raw_s)?;
            let mut reader = Reader::new(&s);
            let val = reader
                .read_next(&mut vm.heap)
                .map_err(|e| vm.make_error("READER-ERROR", &e.to_string(), args[0]))?
                .unwrap_or(Value::NIL);
            Ok(val)
        });
        self.def_builtin("SET-MACRO-CHARACTER", |vm, args| {
            let ch = args[0]
                .as_char()
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected CHARACTER", args[0]))?;
            vm.reader_macros.insert(ch, args[1]);
            Ok(Value::T)
        });
        self.def_builtin("GET-MACRO-CHARACTER", |vm, args| {
            let ch = args[0]
                .as_char()
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected CHARACTER", args[0]))?;
            Ok(vm.reader_macros.get(&ch).copied().unwrap_or(Value::NIL))
        });
        self.def_builtin("COMPILE", |vm, args| {
            let target = args.first().copied().unwrap_or(Value::NIL);
            vm.compile_definition(target, args.get(1).copied())
        });
        self.def_builtin("COMPILED-FUNCTION-P", |vm, args| {
            let target = args.first().copied().unwrap_or(Value::NIL);
            let is_compiled = match target.as_function() {
                Some((1 | 2 | 4, _)) => true,
                Some((0, c_idx)) => vm.closures[c_idx as usize].compiled_bc.is_some(),
                _ => false,
            };
            Ok(if is_compiled { Value::T } else { Value::NIL })
        });
        self.def_builtin("DISASSEMBLE", |vm, args| {
            let target = args.first().copied().unwrap_or(Value::NIL);
            let fn_val = if let Some(sym_raw) = target.as_symbol_raw() {
                vm.heap.symbols.get(SymbolId(sym_raw)).function
            } else {
                target
            };
            let bc_idx_opt = match fn_val.as_function() {
                Some((2, bc_idx)) => Some(bc_idx),
                Some((0, c_idx)) => vm.compile_closure_idx(c_idx as usize)?,
                _ => None,
            };
            if let Some(bc_idx) = bc_idx_opt {
                let chunk = vm.bytecode_chunks[bc_idx as usize].clone();
                let asm = vm.disassemble_chunk(&chunk);
                vm.stdout_capture.push_str(&asm);
                Ok(vm.heap.alloc_str(&asm))
            } else {
                let asm = "; Native Builtin Function\n";
                vm.stdout_capture.push_str(asm);
                Ok(vm.heap.alloc_str(asm))
            }
        });
        self.def_builtin("MAKE-ARRAY", |vm, args| {
            let dim_arg = args.first().copied().unwrap_or(Value::from_fixnum(0));
            let total_len = if let Some(n) = dim_arg.as_fixnum() {
                n.max(0) as usize
            } else if dim_arg.is_list() {
                let dims = vm
                    .heap
                    .list_to_vec(dim_arg)
                    .map_err(|m| vm.make_error("TYPE-ERROR", &m, dim_arg))?;
                dims.iter()
                    .map(|v| v.as_fixnum().unwrap_or(1).max(0) as usize)
                    .product()
            } else {
                0
            };
            let mut init_elem = Value::NIL;
            for pair in args[1..].chunks(2) {
                if pair.len() == 2 && vm.designator_str(pair[0]) == "INITIAL-ELEMENT" {
                    init_elem = pair[1];
                }
            }
            Ok(vm.heap.alloc_vector(vec![init_elem; total_len]))
        });
        self.def_builtin("PROBE-FILE", |vm, args| {
            let p = vm
                .heap
                .get_str(args[0])
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected path string", args[0]))?;
            if std::path::Path::new(&p).exists() {
                Ok(vm.heap.alloc_str(&p))
            } else {
                Ok(Value::NIL)
            }
        });
        self.def_builtin("LOAD", |vm, args| {
            let p = vm
                .heap
                .get_str(args[0])
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected path string", args[0]))?;
            let src = std::fs::read_to_string(&p)
                .map_err(|e| vm.make_error("FILE-ERROR", &e.to_string(), args[0]))?;
            vm.eval_str(&src)?;
            Ok(Value::T)
        });
        self.def_builtin("COMPILE-FILE", |vm, args| {
            let p = vm
                .heap
                .get_str(args[0])
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected path string", args[0]))?;
            let src = std::fs::read_to_string(&p)
                .map_err(|e| vm.make_error("FILE-ERROR", &e.to_string(), args[0]))?;
            let prev_mode = vm.evaluator_mode_sym.map(|s| vm.heap.symbols.get(s).value);
            vm.set_evaluator_mode(EvaluatorMode::Compile);
            let eval_res = vm.eval_str(&src);
            if let (Some(sym), Some(val)) = (vm.evaluator_mode_sym, prev_mode) {
                vm.heap.symbols.get_mut(sym).value = val;
            }
            eval_res?;
            let fasl_path = format!("{p}.fasl");
            let out_val = vm.heap.alloc_str(&fasl_path);
            vm.multiple_values = vec![out_val, Value::NIL, Value::NIL];
            Ok(out_val)
        });

        // Vector & FFI Array Primitives
        self.def_builtin("VECTOR", |vm, args| Ok(vm.heap.alloc_vector(args.to_vec())));
        self.def_builtin("MAKE-F64-ARRAY", |vm, args| {
            let mut elems = Vec::with_capacity(args.len());
            for &a in args {
                let f = a
                    .as_fixnum()
                    .map(|n| n as f64)
                    .or_else(|| a.as_f32().map(|v| v as f64))
                    .or_else(|| vm.heap.get_f64(a))
                    .ok_or_else(|| {
                        vm.make_error("TYPE-ERROR", "Expected number for F64 array", a)
                    })?;
                elems.push(f);
            }
            Ok(vm.heap.alloc_f64_vector(elems))
        });
        self.def_builtin("BLAS-DDOT", |vm, args| {
            if args.len() != 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "BLAS-DDOT requires 2 F64 vectors",
                    Value::NIL,
                ));
            }
            let xs = vm
                .heap
                .as_f64_slice(args[0])
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected F64 vector", args[0]))?;
            let ys = vm
                .heap
                .as_f64_slice(args[1])
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected F64 vector", args[1]))?;
            let dot: f64 = xs.iter().zip(ys.iter()).map(|(a, b)| a * b).sum();
            Ok(vm.heap.alloc_f64(dot))
        });
        self.def_builtin("AREF", |vm, args| {
            let idx = args[1].as_fixnum().unwrap_or(0) as usize;
            if let Some((_, v_idx)) = args[0].as_vector() {
                match &vm.heap.vectors[v_idx as usize] {
                    SpecializedVector::General(vec) => {
                        Ok(vec.get(idx).copied().unwrap_or(Value::NIL))
                    }
                    SpecializedVector::F64(vec) => {
                        let f = vec.get(idx).copied().unwrap_or(0.0);
                        Ok(vm.heap.alloc_f64(f))
                    }
                    _ => Err(vm.make_error("TYPE-ERROR", "Unsupported AREF vector", args[0])),
                }
            } else {
                Err(vm.make_error("TYPE-ERROR", "Expected an ARRAY", args[0]))
            }
        });

        // AI-Agent & World-Branching Primitives (`FORK-WORLD`, `ROLLBACK-WORLD`)
        self.def_builtin("FORK-WORLD", |vm, args| {
            let name = args
                .first()
                .map_or_else(|| "DEFAULT".to_string(), |v| vm.heap.princ(*v));
            let snap = vm.heap.snapshot();
            vm.snapshots.insert(name.clone(), snap);
            Ok(vm.heap.alloc_str(&name))
        });

        // CLOS & `defstruct` Primitives (`MAKE-INSTANCE`, `SLOT-VALUE`, `RUCL-INSTANCE-OF-P`, `RUCL-SLOT-REF`)
        self.def_builtin("MAKE-INSTANCE", |vm, args| {
            let class_sym = SymbolId(args[0].as_symbol_raw().unwrap_or(0));
            let Some(&class_id) = vm.class_by_name.get(&class_sym) else {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "Unknown class in MAKE-INSTANCE",
                    args[0],
                ));
            };
            let meta = vm.classes[class_id.0 as usize].clone();
            let mut slot_vals = Vec::with_capacity(meta.slots.len());
            let kw_args = &args[1..];
            for &(_, initarg_opt, default_val) in &meta.slots {
                let mut found = None;
                if let Some(init_kw) = initarg_opt {
                    let kw_val = Value::from_symbol_raw(init_kw.0);
                    for pair in kw_args.chunks(2) {
                        if pair.len() == 2 && pair[0] == kw_val {
                            found = Some(pair[1]);
                            break;
                        }
                    }
                }
                slot_vals.push(found.unwrap_or(default_val));
            }
            Ok(vm.heap.alloc_instance(class_id, slot_vals))
        });

        self.def_builtin("SLOT-VALUE", |vm, args| {
            let (class_id, _) = args[0]
                .as_instance()
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected an INSTANCE", args[0]))?;
            let slot_sym = SymbolId(args[1].as_symbol_raw().unwrap_or(0));
            let meta = &vm.classes[class_id.0 as usize];
            let slot_idx = meta
                .slots
                .iter()
                .position(|(s, _, _)| *s == slot_sym)
                .ok_or_else(|| {
                    vm.make_error("SLOT-MISSING", "Missing slot on instance", args[1])
                })?;
            Ok(vm
                .heap
                .instance_slot(args[0], slot_idx)
                .unwrap_or(Value::NIL))
        });

        self.def_builtin("RUCL-INSTANCE-OF-P", |_, args| {
            let expected_cid = args[1].as_fixnum().unwrap_or(-1) as u32;
            let matched = args[0]
                .as_instance()
                .is_some_and(|(cid, _)| cid.0 == expected_cid);
            Ok(if matched { Value::T } else { Value::NIL })
        });

        self.def_builtin("RUCL-SLOT-REF", |vm, args| {
            let slot_idx = args[1].as_fixnum().unwrap_or(0) as usize;
            Ok(vm
                .heap
                .instance_slot(args[0], slot_idx)
                .unwrap_or(Value::NIL))
        });

        self.def_builtin("SLOT-BOUNDP", |vm, args| {
            let (class_id, _) = args[0]
                .as_instance()
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected an INSTANCE", args[0]))?;
            let slot_sym = SymbolId(args[1].as_symbol_raw().unwrap_or(0));
            let meta = &vm.classes[class_id.0 as usize];
            let Some(slot_idx) = meta.slots.iter().position(|(s, _, _)| *s == slot_sym) else {
                return Ok(Value::NIL);
            };
            let val = vm
                .heap
                .instance_slot(args[0], slot_idx)
                .unwrap_or(Value::UNBOUND);
            Ok(if val != Value::UNBOUND {
                Value::T
            } else {
                Value::NIL
            })
        });

        self.def_builtin("NEXT-METHOD-P", |vm, _| {
            let has_next = vm
                .next_method_stack
                .last()
                .is_some_and(|(_, steps)| !steps.is_empty());
            Ok(if has_next { Value::T } else { Value::NIL })
        });

        self.def_builtin("CALL-NEXT-METHOD", |vm, override_args| {
            let Some((default_args, steps)) = vm.next_method_stack.last().cloned() else {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "CALL-NEXT-METHOD called outside of a method",
                    Value::NIL,
                ));
            };
            let call_args = if override_args.is_empty() {
                default_args
            } else {
                override_args.to_vec()
            };
            let mut env = LexicalEnv::new();
            vm.exec_next_method_chain(&call_args, &steps, &mut env, Value::NIL)
        });

        self.def_builtin("TYPEP", |vm, args| {
            let target = args[0];
            let Some(ty_raw) = args[1].as_symbol_raw() else {
                return Ok(Value::NIL);
            };
            let ty_sym = SymbolId(ty_raw);
            let ty_name = vm.heap.symbols.name(ty_sym);
            let matched = match ty_name {
                "T" => true,
                "NIL" => false,
                "NULL" => target.is_nil(),
                "INTEGER" => vm.heap.get_int(target).is_some(),
                "FIXNUM" => target.is_fixnum(),
                "RATIONAL" => vm.heap.get_rational(target).is_some(),
                "FLOAT" => vm.heap.get_f64(target).is_some(),
                "SINGLE-FLOAT" => target.as_f32().is_some(),
                "DOUBLE-FLOAT" => vm.heap.get_double_f64(target).is_some(),
                "COMPLEX" => vm.heap.get_complex(target).is_some(),
                "NUMBER" => {
                    vm.heap.get_rational(target).is_some()
                        || vm.heap.get_f64(target).is_some()
                        || vm.heap.get_complex(target).is_some()
                }
                "STRING" => vm.heap.get_str(target).is_some(),
                "SYMBOL" => target.is_symbol(),
                "CONS" => target.is_cons(),
                "LIST" => target.is_list(),
                "VECTOR" => target.as_vector().is_some(),
                "FUNCTION" => target.tag() == Tag::Function,
                _ => {
                    if let Some((inst_cid, _)) = target.as_instance()
                        && let Some(&expected_cid) = vm.class_by_name.get(&ty_sym)
                    {
                        vm.classes[inst_cid.0 as usize].cpl.contains(&expected_cid)
                    } else {
                        false
                    }
                }
            };
            Ok(if matched { Value::T } else { Value::NIL })
        });

        // Hash Table Primitives (`MAKE-HASH-TABLE`, `GETHASH`, `REMHASH`, `HASH-TABLE-COUNT`)
        self.def_builtin("MAKE-HASH-TABLE", |vm, _| Ok(vm.heap.alloc_hash_table()));
        self.def_builtin("GETHASH", |vm, args| {
            let key = args[0];
            let ht = args[1];
            let default_val = args.get(2).copied().unwrap_or(Value::NIL);
            let Some(ht_id) = vm.heap.hash_table_id(ht) else {
                return Err(vm.make_error("TYPE-ERROR", "Expected HASH-TABLE", ht));
            };
            if let Some(val) = vm.heap.hash_table_get(ht_id, key) {
                vm.multiple_values.clear();
                vm.multiple_values.push(val);
                vm.multiple_values.push(Value::T);
                Ok(val)
            } else {
                vm.multiple_values.clear();
                vm.multiple_values.push(default_val);
                vm.multiple_values.push(Value::NIL);
                Ok(default_val)
            }
        });
        self.def_builtin("REMHASH", |vm, args| {
            let key = args[0];
            let ht = args[1];
            let Some(ht_id) = vm.heap.hash_table_id(ht) else {
                return Err(vm.make_error("TYPE-ERROR", "Expected HASH-TABLE", ht));
            };
            Ok(if vm.heap.hash_table_rem(ht_id, key) {
                Value::T
            } else {
                Value::NIL
            })
        });
        self.def_builtin("HASH-TABLE-COUNT", |vm, args| {
            let Some(ht_id) = vm.heap.hash_table_id(args[0]) else {
                return Err(vm.make_error("TYPE-ERROR", "Expected HASH-TABLE", args[0]));
            };
            Ok(Value::from_fixnum(vm.heap.hash_tables[ht_id].len() as i64))
        });

        // Sequence & Alist Primitives (`ASSOC`, `MEMBER`, `FIND`, `POSITION`, `COUNT`, `EVERY`, `SOME`, `SORT`)
        self.def_builtin("ASSOC", |vm, args| {
            let key = args[0];
            let alist = vm
                .heap
                .list_to_vec(args[1])
                .map_err(|m| vm.make_error("TYPE-ERROR", &m, args[1]))?;
            for pair in alist {
                if let Ok(car) = vm.heap.car(pair)
                    && vm.heap.prin1(car) == vm.heap.prin1(key)
                {
                    return Ok(pair);
                }
            }
            Ok(Value::NIL)
        });
        self.def_builtin("MEMBER", |vm, args| {
            let item = args[0];
            let mut cur = args[1];
            while let Some(cid) = cur.as_cons() {
                if vm.heap.conses.car(cid) == item {
                    return Ok(cur);
                }
                cur = vm.heap.conses.cdr(cid);
            }
            Ok(Value::NIL)
        });
        self.def_builtin("FIND", |vm, args| {
            let target = args[0];
            let items = vm
                .heap
                .list_to_vec(args[1])
                .map_err(|m| vm.make_error("TYPE-ERROR", &m, args[1]))?;
            Ok(items
                .into_iter()
                .find(|&x| x == target)
                .unwrap_or(Value::NIL))
        });
        self.def_builtin("POSITION", |vm, args| {
            let target = args[0];
            let items = vm
                .heap
                .list_to_vec(args[1])
                .map_err(|m| vm.make_error("TYPE-ERROR", &m, args[1]))?;
            Ok(items
                .iter()
                .position(|&x| x == target)
                .map_or(Value::NIL, |i| Value::from_fixnum(i as i64)))
        });
        self.def_builtin("COUNT", |vm, args| {
            let target = args[0];
            let items = vm
                .heap
                .list_to_vec(args[1])
                .map_err(|m| vm.make_error("TYPE-ERROR", &m, args[1]))?;
            let cnt = items.iter().filter(|&&x| x == target).count();
            Ok(Value::from_fixnum(cnt as i64))
        });
        self.def_builtin("EVERY", |vm, args| {
            let pred = args[0];
            let items = vm
                .heap
                .list_to_vec(args[1])
                .map_err(|m| vm.make_error("TYPE-ERROR", &m, args[1]))?;
            let mut env = LexicalEnv::new();
            for item in items {
                let res = vm.apply_function(pred, &[item], &mut env)?;
                if res.is_nil() {
                    return Ok(Value::NIL);
                }
            }
            Ok(Value::T)
        });
        self.def_builtin("SOME", |vm, args| {
            let pred = args[0];
            let items = vm
                .heap
                .list_to_vec(args[1])
                .map_err(|m| vm.make_error("TYPE-ERROR", &m, args[1]))?;
            let mut env = LexicalEnv::new();
            for item in items {
                let res = vm.apply_function(pred, &[item], &mut env)?;
                if res.is_truthy() {
                    return Ok(res);
                }
            }
            Ok(Value::NIL)
        });
        self.def_builtin("SORT", |vm, args| {
            let mut items = vm
                .heap
                .list_to_vec(args[0])
                .map_err(|m| vm.make_error("TYPE-ERROR", &m, args[0]))?;
            let pred = args[1];
            let mut env = LexicalEnv::new();
            for i in 1..items.len() {
                let mut j = i;
                while j > 0 {
                    let cmp = vm.apply_function(pred, &[items[j], items[j - 1]], &mut env)?;
                    if cmp.is_truthy() {
                        items.swap(j, j - 1);
                        j -= 1;
                    } else {
                        break;
                    }
                }
            }
            Ok(vm.heap.list(&items))
        });

        fn nth_cdr_car(vm: &Vm, mut cur: Value, cdrs: usize) -> Result<Value, ControlSignal> {
            for _ in 0..cdrs {
                cur = vm
                    .heap
                    .cdr(cur)
                    .map_err(|m| vm.make_error("TYPE-ERROR", &m, cur))?;
            }
            vm.heap
                .car(cur)
                .map_err(|m| vm.make_error("TYPE-ERROR", &m, cur))
        }
        let cadr_fn: BuiltinFn = |vm, args| nth_cdr_car(vm, args[0], 1);
        let caddr_fn: BuiltinFn = |vm, args| nth_cdr_car(vm, args[0], 2);
        self.def_builtin("CADR", cadr_fn);
        self.def_builtin("SECOND", cadr_fn);
        self.def_builtin("CDDR", |vm, args| {
            let d = vm
                .heap
                .cdr(args[0])
                .map_err(|m| vm.make_error("TYPE-ERROR", &m, args[0]))?;
            vm.heap
                .cdr(d)
                .map_err(|m| vm.make_error("TYPE-ERROR", &m, d))
        });
        self.def_builtin("CADDR", caddr_fn);
        self.def_builtin("THIRD", caddr_fn);
        self.def_builtin("IDENTITY", |_, args| Ok(args[0]));
        self.def_builtin("ZEROP", |vm, args| {
            let v = args[0];
            if let Some(n) = v.as_fixnum() {
                return Ok(if n == 0 { Value::T } else { Value::NIL });
            }
            Ok(
                if vm.num_partial_cmp(v, Value::from_fixnum(0))? == Some(std::cmp::Ordering::Equal)
                {
                    Value::T
                } else {
                    Value::NIL
                },
            )
        });
        self.def_builtin("PLUSP", |vm, args| {
            let v = args[0];
            if let Some(n) = v.as_fixnum() {
                return Ok(if n > 0 { Value::T } else { Value::NIL });
            }
            Ok(
                if vm.num_partial_cmp(v, Value::from_fixnum(0))?
                    == Some(std::cmp::Ordering::Greater)
                {
                    Value::T
                } else {
                    Value::NIL
                },
            )
        });
        self.def_builtin("MINUSP", |vm, args| {
            let v = args[0];
            if let Some(n) = v.as_fixnum() {
                return Ok(if n < 0 { Value::T } else { Value::NIL });
            }
            Ok(
                if vm.num_partial_cmp(v, Value::from_fixnum(0))? == Some(std::cmp::Ordering::Less) {
                    Value::T
                } else {
                    Value::NIL
                },
            )
        });
        self.def_builtin("EVENP", |vm, args| {
            let v = args[0];
            if let Some(n) = v.as_fixnum() {
                return Ok(if (n & 1) == 0 { Value::T } else { Value::NIL });
            }
            if let Some(big) = vm.heap.get_int(v) {
                return Ok(if (big & 1) == 0 { Value::T } else { Value::NIL });
            }
            Err(vm.make_error("TYPE-ERROR", "EVENP requires an integer", v))
        });
        self.def_builtin("ODDP", |vm, args| {
            let v = args[0];
            if let Some(n) = v.as_fixnum() {
                return Ok(if (n & 1) != 0 { Value::T } else { Value::NIL });
            }
            if let Some(big) = vm.heap.get_int(v) {
                return Ok(if (big & 1) != 0 { Value::T } else { Value::NIL });
            }
            Err(vm.make_error("TYPE-ERROR", "ODDP requires an integer", v))
        });

        self.def_builtin("MAPCAR", |vm, args| {
            if args.len() < 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "MAPCAR requires function and at least 1 list",
                    Value::NIL,
                ));
            }
            let fn_val = vm.resolve_callable(args[0])?;
            let mut env = LexicalEnv::new();
            if args.len() == 2 {
                let mut cur = args[1];
                let mut out = Vec::new();
                while let Some(cid) = cur.as_cons() {
                    let item = vm.heap.conses.car(cid);
                    let next = vm.heap.conses.cdr(cid);
                    out.push(vm.apply_function(fn_val, &[item], &mut env)?);
                    cur = next;
                }
                if !cur.is_nil() {
                    return Err(vm.make_error("TYPE-ERROR", "Expected proper list", args[1]));
                }
                return Ok(vm.heap.list(&out));
            }
            let mut cursors: Vec<Value> = args[1..].to_vec();
            let mut out = Vec::new();
            let mut row = Vec::with_capacity(cursors.len());
            loop {
                row.clear();
                let mut done = false;
                for c in &mut cursors {
                    if let Some(cid) = c.as_cons() {
                        row.push(vm.heap.conses.car(cid));
                        *c = vm.heap.conses.cdr(cid);
                    } else if c.is_nil() {
                        done = true;
                        break;
                    } else {
                        return Err(vm.make_error("TYPE-ERROR", "Expected proper list", *c));
                    }
                }
                if done {
                    break;
                }
                out.push(vm.apply_function(fn_val, &row, &mut env)?);
            }
            Ok(vm.heap.list(&out))
        });

        fn filter_if_list(
            vm: &mut Vm,
            pred_arg: Value,
            seq: Value,
            keep_when_true: bool,
        ) -> Result<Value, ControlSignal> {
            let pred = vm.resolve_callable(pred_arg)?;
            let mut env = LexicalEnv::new();
            let mut kept = Vec::new();
            if seq.is_cons() || seq.is_nil() {
                let mut cur = seq;
                while let Some(cid) = cur.as_cons() {
                    let item = vm.heap.conses.car(cid);
                    let next = vm.heap.conses.cdr(cid);
                    if vm.apply_function(pred, &[item], &mut env)?.is_truthy() == keep_when_true {
                        kept.push(item);
                    }
                    cur = next;
                }
                if !cur.is_nil() {
                    return Err(vm.make_error("TYPE-ERROR", "Expected proper list", seq));
                }
                return Ok(vm.heap.list(&kept));
            }
            if let Some((0, v_idx)) = seq.as_vector()
                && let SpecializedVector::General(vec) = &vm.heap.vectors[v_idx as usize]
            {
                let items = vec.clone();
                for item in items {
                    if vm.apply_function(pred, &[item], &mut env)?.is_truthy() == keep_when_true {
                        kept.push(item);
                    }
                }
                return Ok(vm.heap.alloc_vector(kept));
            }
            Err(vm.make_error("TYPE-ERROR", "Expected SEQUENCE", seq))
        }

        self.def_builtin("REMOVE-IF", |vm, args| {
            filter_if_list(vm, args[0], args[1], false)
        });

        self.def_builtin("REMOVE-IF-NOT", |vm, args| {
            filter_if_list(vm, args[0], args[1], true)
        });

        self.def_builtin("REDUCE", |vm, args| {
            if args.len() < 2 {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "REDUCE requires (function sequence)",
                    Value::NIL,
                ));
            }
            let fn_val = vm.resolve_callable(args[0])?;
            let seq = args[1];
            let mut initial_value: Option<Value> = None;
            let mut from_end = false;
            let mut start_opt: Option<usize> = None;
            let mut end_opt: Option<usize> = None;
            let mut key_fn: Option<Value> = None;
            for pair in args[2..].as_chunks::<2>().0 {
                if let Some(sr) = pair[0].as_symbol_raw() {
                    match vm.heap.symbols.name(SymbolId(sr)) {
                        "INITIAL-VALUE" => initial_value = Some(pair[1]),
                        "FROM-END" => from_end = pair[1].is_truthy(),
                        "START" => start_opt = pair[1].as_fixnum().map(|n| n.max(0) as usize),
                        "END" => {
                            if !pair[1].is_nil() {
                                end_opt = pair[1].as_fixnum().map(|n| n.max(0) as usize);
                            }
                        }
                        "KEY" => {
                            if !pair[1].is_nil() {
                                key_fn = Some(vm.resolve_callable(pair[1])?);
                            }
                        }
                        _ => {}
                    }
                }
            }

            if !from_end
                && start_opt.is_none()
                && end_opt.is_none()
                && key_fn.is_none()
                && (seq.is_cons() || seq.is_nil())
            {
                let plus_sym = SymbolId(vm.heap.symbols.intern_cl("+").as_symbol_raw().unwrap());
                let plus_fn = vm.heap.symbols.get(plus_sym).function;
                if fn_val == plus_fn {
                    let init_ok =
                        initial_value.map_or(Some(0_i128), |v| v.as_fixnum().map(i128::from));
                    if let Some(mut sum) = init_ok {
                        let mut cur = seq;
                        let mut ok = true;
                        while let Some(cid) = cur.as_cons() {
                            if let Some(n) = vm.heap.conses.car(cid).as_fixnum() {
                                sum += i128::from(n);
                                cur = vm.heap.conses.cdr(cid);
                            } else {
                                ok = false;
                                break;
                            }
                        }
                        if ok && cur.is_nil() && (-(1_i128 << 59)..(1_i128 << 59)).contains(&sum) {
                            return Ok(Value::from_fixnum(sum as i64));
                        }
                    }
                }
            }

            let mut elems = if seq.is_cons() || seq.is_nil() {
                vm.heap
                    .list_to_vec(seq)
                    .map_err(|m| vm.make_error("TYPE-ERROR", &m, seq))?
            } else if let Some((0, v_idx)) = seq.as_vector()
                && let SpecializedVector::General(vec) = &vm.heap.vectors[v_idx as usize]
            {
                vec.clone()
            } else {
                return Err(vm.make_error("TYPE-ERROR", "Expected SEQUENCE", seq));
            };

            let start = start_opt.unwrap_or(0).min(elems.len());
            let end = end_opt.unwrap_or(elems.len()).min(elems.len());
            if start > end {
                return Err(vm.make_error("TYPE-ERROR", "START exceeds END", seq));
            }
            let slice = &mut elems[start..end];
            let mut env = LexicalEnv::new();
            let key_apply = |vm: &mut Vm, x: Value, kf: Option<Value>, env: &mut LexicalEnv| {
                if let Some(k) = kf {
                    vm.apply_function(k, &[x], env)
                } else {
                    Ok(x)
                }
            };

            if slice.is_empty() {
                return if let Some(iv) = initial_value {
                    Ok(iv)
                } else {
                    vm.apply_function(fn_val, &[], &mut env)
                };
            }

            if from_end {
                let (mut acc, rest_end) = if let Some(iv) = initial_value {
                    (iv, slice.len())
                } else {
                    let last = key_apply(vm, slice[slice.len() - 1], key_fn, &mut env)?;
                    (last, slice.len() - 1)
                };
                for &x in slice[..rest_end].iter().rev() {
                    let kx = key_apply(vm, x, key_fn, &mut env)?;
                    acc = vm.apply_function(fn_val, &[kx, acc], &mut env)?;
                }
                Ok(acc)
            } else {
                let (mut acc, rest_start) = if let Some(iv) = initial_value {
                    (iv, 0)
                } else {
                    let first = key_apply(vm, slice[0], key_fn, &mut env)?;
                    (first, 1)
                };
                for &x in &slice[rest_start..] {
                    let kx = key_apply(vm, x, key_fn, &mut env)?;
                    acc = vm.apply_function(fn_val, &[acc, kx], &mut env)?;
                }
                Ok(acc)
            }
        });

        self.def_builtin("FIND-IF", |vm, args| {
            let pred = args[0];
            let items = vm
                .heap
                .list_to_vec(args[1])
                .map_err(|m| vm.make_error("TYPE-ERROR", &m, args[1]))?;
            let mut env = LexicalEnv::new();
            for item in items {
                if vm.apply_function(pred, &[item], &mut env)?.is_truthy() {
                    return Ok(item);
                }
            }
            Ok(Value::NIL)
        });

        self.def_builtin("POSITION-IF", |vm, args| {
            let pred = args[0];
            let items = vm
                .heap
                .list_to_vec(args[1])
                .map_err(|m| vm.make_error("TYPE-ERROR", &m, args[1]))?;
            let mut env = LexicalEnv::new();
            for (idx, item) in items.into_iter().enumerate() {
                if vm.apply_function(pred, &[item], &mut env)?.is_truthy() {
                    return Ok(Value::from_fixnum(idx as i64));
                }
            }
            Ok(Value::NIL)
        });

        self.def_builtin("COUNT-IF", |vm, args| {
            let pred = args[0];
            let items = vm
                .heap
                .list_to_vec(args[1])
                .map_err(|m| vm.make_error("TYPE-ERROR", &m, args[1]))?;
            let mut env = LexicalEnv::new();
            let mut cnt = 0_i64;
            for item in items {
                if vm.apply_function(pred, &[item], &mut env)?.is_truthy() {
                    cnt += 1;
                }
            }
            Ok(Value::from_fixnum(cnt))
        });

        self.def_builtin("MAPCAN", |vm, args| {
            let fn_val = args[0];
            let items = vm
                .heap
                .list_to_vec(args[1])
                .map_err(|m| vm.make_error("TYPE-ERROR", &m, args[1]))?;
            let mut env = LexicalEnv::new();
            let mut out = Vec::new();
            for item in items {
                let sub_list = vm.apply_function(fn_val, &[item], &mut env)?;
                let sub_items = vm
                    .heap
                    .list_to_vec(sub_list)
                    .map_err(|m| vm.make_error("TYPE-ERROR", &m, sub_list))?;
                out.extend(sub_items);
            }
            Ok(vm.heap.list(&out))
        });

        self.def_builtin("COERCE", |vm, args| {
            let val = args[0];
            let ty_name = vm.designator_str(args[1]);
            match ty_name.as_str() {
                "LIST" => {
                    if val.is_list() {
                        Ok(val)
                    } else if let Some(s) = vm.heap.get_str(val) {
                        let chars: Vec<Value> = s.chars().map(Value::from_char).collect();
                        Ok(vm.heap.list(&chars))
                    } else if let Some((_, v_idx)) = val.as_vector() {
                        if let SpecializedVector::General(items) =
                            vm.heap.vectors[v_idx as usize].clone()
                        {
                            Ok(vm.heap.list(&items))
                        } else {
                            Ok(Value::NIL)
                        }
                    } else {
                        Ok(Value::NIL)
                    }
                }
                "VECTOR" => {
                    if val.is_list() {
                        let items = vm
                            .heap
                            .list_to_vec(val)
                            .map_err(|m| vm.make_error("TYPE-ERROR", &m, val))?;
                        Ok(vm.heap.alloc_vector(items))
                    } else {
                        Ok(val)
                    }
                }
                "STRING" => {
                    if val.is_list() {
                        let items = vm
                            .heap
                            .list_to_vec(val)
                            .map_err(|m| vm.make_error("TYPE-ERROR", &m, val))?;
                        let s: String = items.into_iter().filter_map(Value::as_char).collect();
                        Ok(vm.heap.alloc_str(&s))
                    } else {
                        Ok(val)
                    }
                }
                "FLOAT" => {
                    if val.as_f32().is_some() || vm.heap.get_f64(val).is_some() {
                        Ok(val)
                    } else {
                        let f = vm.num_to_f64(val)?;
                        Ok(Value::from_f32(f as f32))
                    }
                }
                "SINGLE-FLOAT" | "SHORT-FLOAT" => {
                    let f = vm.num_to_f64(val)?;
                    Ok(Value::from_f32(f as f32))
                }
                "DOUBLE-FLOAT" | "LONG-FLOAT" => {
                    let f = vm.num_to_f64(val)?;
                    Ok(vm.heap.alloc_f64(f))
                }
                _ => Ok(val),
            }
        });

        // String & Character Primitives (`STRING-UPCASE`, `STRING-DOWNCASE`, `CHAR`, `STRING=`, `SUBSEQ`, `CONCATENATE`)
        self.def_builtin("STRING-UPCASE", |vm, args| {
            let s = vm
                .heap
                .get_str(args[0])
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected STRING", args[0]))?;
            Ok(vm.heap.alloc_str(&s.to_uppercase()))
        });
        self.def_builtin("STRING-DOWNCASE", |vm, args| {
            let s = vm
                .heap
                .get_str(args[0])
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected STRING", args[0]))?;
            Ok(vm.heap.alloc_str(&s.to_lowercase()))
        });
        self.def_builtin("CHAR", |vm, args| {
            let s = vm
                .heap
                .get_str(args[0])
                .ok_or_else(|| vm.make_error("TYPE-ERROR", "Expected STRING", args[0]))?;
            let idx = args[1].as_fixnum().unwrap_or(0) as usize;
            let ch = s.chars().nth(idx).ok_or_else(|| {
                vm.make_error("INDEX-ERROR", "String index out of bounds", args[1])
            })?;
            Ok(Value::from_char(ch))
        });
        self.def_builtin("STRING=", |vm, args| {
            let s1 = vm.heap.get_str(args[0]);
            let s2 = vm.heap.get_str(args[1]);
            Ok(if s1.is_some() && s1 == s2 {
                Value::T
            } else {
                Value::NIL
            })
        });
        self.def_builtin("SUBSEQ", |vm, args| {
            let start = args[1].as_fixnum().unwrap_or(0) as usize;
            if let Some(s) = vm.heap.get_str(args[0]) {
                let chars: Vec<char> = s.chars().collect();
                let end = args
                    .get(2)
                    .and_then(|v| v.as_fixnum())
                    .map_or(chars.len(), |n| n as usize);
                let sub: String = chars[start..end.min(chars.len())].iter().collect();
                Ok(vm.heap.alloc_str(&sub))
            } else {
                let items = vm
                    .heap
                    .list_to_vec(args[0])
                    .map_err(|m| vm.make_error("TYPE-ERROR", &m, args[0]))?;
                let end = args
                    .get(2)
                    .and_then(|v| v.as_fixnum())
                    .map_or(items.len(), |n| n as usize);
                Ok(vm.heap.list(&items[start..end.min(items.len())]))
            }
        });
        self.def_builtin("CONCATENATE", |vm, args| {
            let mut out = String::new();
            for &a in &args[1..] {
                if let Some(s) = vm.heap.get_str(a) {
                    out.push_str(&s);
                }
            }
            Ok(vm.heap.alloc_str(&out))
        });

        self.register_sbcl_compat_packages();
        self.register_ecosystem_intrinsics();
    }

    /// Initialize standard `SB-*` compatibility packages (`SB-EXT`, `SB-THREAD`, `SB-SYS`,
    /// `SB-INTROSPECT`, `SB-MOP`, `SB-BSD-SOCKETS`, `UIOP`) backed by safe Rust `std`!
    fn register_sbcl_compat_packages(&mut self) {
        let cl_pkg = self.heap.symbols.cl_pkg;
        for (pkg, nicks) in [
            ("SB-EXT", &[][..]),
            ("SB-THREAD", &[][..]),
            ("SB-SYS", &[][..]),
            ("SB-INTROSPECT", &[][..]),
            ("SB-MOP", &["CLOSER-MOP"][..]),
            ("SB-BSD-SOCKETS", &[][..]),
            ("UIOP", &["ASDF/INTERFACE"][..]),
        ] {
            self.heap.symbols.make_package(pkg, nicks, &[cl_pkg]);
        }

        // Populate `*FEATURES*` in `COMMON-LISP`
        let feats: Vec<Value> = [
            ":RUCL",
            ":ANSI-CL",
            ":COMMON-LISP",
            ":IEEE-FLOATING-POINT",
            ":UNIX",
            ":SBCL-COMPAT",
            ":SBCL",
        ]
        .iter()
        .map(|k| self.heap.symbols.intern(k))
        .collect();
        let feat_list = self.heap.list(&feats);
        let feat_sym_val = self.heap.symbols.intern_cl("*FEATURES*");
        let feat_sym = SymbolId(feat_sym_val.as_symbol_raw().unwrap());
        self.heap.symbols.get_mut(feat_sym).is_special = true;
        self.heap.symbols.get_mut(feat_sym).value = feat_list;

        // `SB-EXT:*EVALUATOR-MODE*` -> `:AUTO` (default), `:INTERPRET`, or `:COMPILE`
        if let Some(sb_ext_pkg) = self.heap.symbols.find_package("SB-EXT") {
            let mode_sym_id = self.heap.symbols.intern_in(sb_ext_pkg, "*EVALUATOR-MODE*");
            self.heap.symbols.export(sb_ext_pkg, mode_sym_id);
            let kw_auto = self.heap.symbols.intern(":AUTO");
            let kw_interpret = self.heap.symbols.intern(":INTERPRET");
            let kw_compile = self.heap.symbols.intern(":COMPILE");
            self.heap.symbols.get_mut(mode_sym_id).is_special = true;
            self.heap.symbols.get_mut(mode_sym_id).value = kw_auto;
            self.evaluator_mode_sym = Some(mode_sym_id);
            self.kw_auto = kw_auto;
            self.kw_interpret = kw_interpret;
            self.kw_compile = kw_compile;
        }

        // `SB-EXT:GC` -> Triggers Nursery Minor GC!
        self.def_builtin_in_pkg("SB-EXT", "GC", |vm, _| {
            let mut roots = Vec::new();
            let promoted = vm.heap.conses.collect_nursery(&mut roots);
            Ok(Value::from_fixnum(promoted as i64))
        });

        // `SB-EXT:FUNCTION-TIER` -> Returns `0` (Tier-0 AST), `1` (Tier-1 Bytecode), or `2` (Native/JIT)!
        self.def_builtin_in_pkg("SB-EXT", "FUNCTION-TIER", |vm, args| {
            let target = args.first().copied().unwrap_or(Value::NIL);
            let fn_val = if let Some(s) = target.as_symbol_raw() {
                vm.heap.symbols.get(SymbolId(s)).function
            } else {
                target
            };
            let tier = match fn_val.as_function() {
                Some((2, bc_idx)) => {
                    if vm.bytecode_chunks[bc_idx as usize].jit_code.is_some() {
                        2
                    } else {
                        1
                    }
                }
                Some((0, c_idx)) => match vm.closures[c_idx as usize].compiled_bc {
                    Some(bc_idx) if vm.bytecode_chunks[bc_idx as usize].jit_code.is_some() => 2,
                    Some(_) => 1,
                    None => 0,
                },
                Some((1, _)) => 2,
                _ => 0,
            };
            Ok(Value::from_fixnum(tier))
        });

        // `SB-EXT:POSIX-GETENV` & `UIOP:GETENV` -> `std::env::var`
        let getenv_fn: BuiltinFn = |vm, args| {
            let key = args
                .first()
                .and_then(|v| vm.heap.get_str(*v))
                .ok_or_else(|| {
                    vm.make_error("TYPE-ERROR", "Expected string env var name", Value::NIL)
                })?;
            match std::env::var(&key) {
                Ok(val) => Ok(vm.heap.alloc_str(&val)),
                Err(_) => Ok(Value::NIL),
            }
        };
        self.def_builtin_in_pkg("SB-EXT", "POSIX-GETENV", getenv_fn);
        self.def_builtin_in_pkg("UIOP", "GETENV", getenv_fn);

        // `SB-THREAD` compatibility suite for `bordeaux-threads` (`bt`)!
        if let Some(sb_thread_pkg) = self.heap.symbols.find_package("SB-THREAD") {
            let cur_th_id = self
                .heap
                .symbols
                .intern_in(sb_thread_pkg, "*CURRENT-THREAD*");
            self.heap.symbols.export(sb_thread_pkg, cur_th_id);
            let tag = self.heap.symbols.intern(":SB-THREAD");
            let main_name = self.heap.alloc_str("main thread");
            let main_th = self.heap.alloc_vector(vec![tag, main_name, Value::T]);
            self.heap.symbols.get_mut(cur_th_id).is_special = true;
            self.heap.symbols.get_mut(cur_th_id).value = main_th;
        }
        self.def_builtin_in_pkg("SB-THREAD", "MAKE-THREAD", |vm, args| {
            if args.is_empty() {
                return Err(vm.make_error(
                    "PROGRAM-ERROR",
                    "MAKE-THREAD requires a function",
                    Value::NIL,
                ));
            }
            let tag = *vm
                .cached_thread_tag
                .get_or_insert_with(|| vm.heap.symbols.intern(":SB-THREAD"));
            let mut name_val = *vm
                .cached_anon_thread_name
                .get_or_insert_with(|| vm.heap.alloc_str("anonymous-thread"));
            if args.len() == 1 {
                let mut env = LexicalEnv::new();
                let res = vm.apply_function(args[0], &[], &mut env)?;
                return Ok(vm.heap.alloc_vector(vec![tag, name_val, res]));
            }
            let mut call_args = Vec::new();
            for pair in args[1..].chunks(2) {
                if pair.len() == 2 {
                    match vm.designator_str(pair[0]).as_str() {
                        "NAME" => name_val = pair[1],
                        "ARGUMENTS" => {
                            call_args = if pair[1].is_list() {
                                vm.heap.list_to_vec(pair[1]).unwrap_or_default()
                            } else {
                                vec![pair[1]]
                            };
                        }
                        _ => {}
                    }
                }
            }
            let mut env = LexicalEnv::new();
            let res = vm.apply_function(args[0], &call_args, &mut env)?;
            Ok(vm.heap.alloc_vector(vec![tag, name_val, res]))
        });
        self.def_builtin_in_pkg("SB-THREAD", "JOIN-THREAD", |vm, args| {
            let th = args.first().copied().unwrap_or(Value::NIL);
            if let Some((0, v_idx)) = th.as_vector()
                && let SpecializedVector::General(vec) = &vm.heap.vectors[v_idx as usize]
                && vec.len() == 3
            {
                return Ok(vec[2]);
            }
            Ok(th)
        });
        self.def_builtin_in_pkg("SB-THREAD", "THREAD-NAME", |vm, args| {
            let th = args.first().copied().unwrap_or(Value::NIL);
            if let Some((0, v_idx)) = th.as_vector()
                && let SpecializedVector::General(vec) = &vm.heap.vectors[v_idx as usize]
                && vec.len() >= 2
            {
                return Ok(vec[1]);
            }
            Ok(vm.heap.alloc_str("main thread"))
        });
        self.def_builtin_in_pkg("SB-THREAD", "THREAD-ALIVE-P", |_, _| Ok(Value::NIL));
        self.def_builtin_in_pkg("SB-THREAD", "THREAD-P", |vm, args| {
            let th = args.first().copied().unwrap_or(Value::NIL);
            let tag = vm.heap.symbols.intern(":SB-THREAD");
            let is_th = if let Some((0, v_idx)) = th.as_vector()
                && let SpecializedVector::General(vec) = &vm.heap.vectors[v_idx as usize]
            {
                vec.first().copied() == Some(tag)
            } else {
                false
            };
            Ok(if is_th { Value::T } else { Value::NIL })
        });
        self.def_builtin_in_pkg("SB-THREAD", "LIST-ALL-THREADS", |vm, _| {
            let tag = vm.heap.symbols.intern(":SB-THREAD");
            let main_name = vm.heap.alloc_str("main thread");
            let main_th = vm.heap.alloc_vector(vec![tag, main_name, Value::T]);
            Ok(vm.heap.list(&[main_th]))
        });
        self.def_builtin_in_pkg("SB-THREAD", "MAKE-MUTEX", |vm, args| {
            let mut name_val = vm.heap.alloc_str("anonymous-mutex");
            for pair in args.chunks(2) {
                if pair.len() == 2 && vm.designator_str(pair[0]) == "NAME" {
                    name_val = pair[1];
                }
            }
            let tag = vm.heap.symbols.intern(":SB-MUTEX");
            Ok(vm
                .heap
                .alloc_vector(vec![tag, name_val, Value::from_fixnum(0)]))
        });
        self.def_builtin_in_pkg("SB-THREAD", "MUTEX-NAME", |vm, args| {
            let m = args.first().copied().unwrap_or(Value::NIL);
            if let Some((0, v_idx)) = m.as_vector()
                && let SpecializedVector::General(vec) = &vm.heap.vectors[v_idx as usize]
                && vec.len() >= 2
            {
                return Ok(vec[1]);
            }
            Ok(Value::NIL)
        });
        self.def_builtin_in_pkg("SB-THREAD", "GRAB-MUTEX", |vm, args| {
            let m = args.first().copied().unwrap_or(Value::NIL);
            if let Some((0, v_idx)) = m.as_vector()
                && let SpecializedVector::General(vec) = &mut vm.heap.vectors[v_idx as usize]
                && vec.len() >= 3
            {
                let cur = vec[2].as_fixnum().unwrap_or(0);
                vec[2] = Value::from_fixnum(cur + 1);
            }
            Ok(Value::T)
        });
        self.def_builtin_in_pkg("SB-THREAD", "RELEASE-MUTEX", |vm, args| {
            let m = args.first().copied().unwrap_or(Value::NIL);
            if let Some((0, v_idx)) = m.as_vector()
                && let SpecializedVector::General(vec) = &mut vm.heap.vectors[v_idx as usize]
                && vec.len() >= 3
            {
                let cur = vec[2].as_fixnum().unwrap_or(0);
                vec[2] = Value::from_fixnum((cur - 1).max(0));
            }
            Ok(Value::T)
        });
        self.def_builtin_in_pkg("SB-THREAD", "WITH-MUTEX", |_, _| Ok(Value::T));
        self.def_builtin_in_pkg("SB-THREAD", "WITH-RECURSIVE-LOCK", |_, _| Ok(Value::T));
        self.def_builtin_in_pkg("SB-THREAD", "MAKE-WAITQUEUE", |vm, args| {
            let mut name_val = vm.heap.alloc_str("anonymous-waitqueue");
            for pair in args.chunks(2) {
                if pair.len() == 2 && vm.designator_str(pair[0]) == "NAME" {
                    name_val = pair[1];
                }
            }
            let tag = vm.heap.symbols.intern(":SB-WAITQUEUE");
            Ok(vm
                .heap
                .alloc_vector(vec![tag, name_val, Value::from_fixnum(0)]))
        });
        self.def_builtin_in_pkg("SB-THREAD", "WAITQUEUE-NAME", |vm, args| {
            let wq = args.first().copied().unwrap_or(Value::NIL);
            if let Some((0, v_idx)) = wq.as_vector()
                && let SpecializedVector::General(vec) = &vm.heap.vectors[v_idx as usize]
                && vec.len() >= 2
            {
                return Ok(vec[1]);
            }
            Ok(Value::NIL)
        });
        self.def_builtin_in_pkg("SB-THREAD", "CONDITION-WAIT", |_, _| Ok(Value::T));
        self.def_builtin_in_pkg("SB-THREAD", "CONDITION-NOTIFY", |_, _| Ok(Value::T));
        self.def_builtin_in_pkg("SB-THREAD", "MAKE-SEMAPHORE", |vm, args| {
            let mut name_val = vm.heap.alloc_str("anonymous-semaphore");
            let mut count_val = Value::from_fixnum(0);
            for pair in args.chunks(2) {
                if pair.len() == 2 {
                    match vm.designator_str(pair[0]).as_str() {
                        "NAME" => name_val = pair[1],
                        "COUNT" => count_val = pair[1],
                        _ => {}
                    }
                }
            }
            let tag = vm.heap.symbols.intern(":SB-SEMAPHORE");
            Ok(vm.heap.alloc_vector(vec![tag, name_val, count_val]))
        });
        self.def_builtin_in_pkg("SB-THREAD", "SEMAPHORE-NAME", |vm, args| {
            let sem = args.first().copied().unwrap_or(Value::NIL);
            if let Some((0, v_idx)) = sem.as_vector()
                && let SpecializedVector::General(vec) = &vm.heap.vectors[v_idx as usize]
                && vec.len() >= 2
            {
                return Ok(vec[1]);
            }
            Ok(Value::NIL)
        });
        self.def_builtin_in_pkg("SB-THREAD", "SEMAPHORE-COUNT", |vm, args| {
            let sem = args.first().copied().unwrap_or(Value::NIL);
            if let Some((0, v_idx)) = sem.as_vector()
                && let SpecializedVector::General(vec) = &vm.heap.vectors[v_idx as usize]
                && vec.len() >= 3
            {
                return Ok(vec[2]);
            }
            Ok(Value::from_fixnum(0))
        });
        self.def_builtin_in_pkg("SB-THREAD", "SIGNAL-SEMAPHORE", |vm, args| {
            let sem = args.first().copied().unwrap_or(Value::NIL);
            let delta = args.get(1).and_then(|v| v.as_fixnum()).unwrap_or(1);
            if let Some((0, v_idx)) = sem.as_vector()
                && let SpecializedVector::General(vec) = &mut vm.heap.vectors[v_idx as usize]
                && vec.len() >= 3
            {
                let cur = vec[2].as_fixnum().unwrap_or(0);
                vec[2] = Value::from_fixnum(cur + delta);
            }
            Ok(Value::T)
        });
        self.def_builtin_in_pkg("SB-THREAD", "WAIT-ON-SEMAPHORE", |vm, args| {
            let sem = args.first().copied().unwrap_or(Value::NIL);
            let mut n = 1_i64;
            for pair in args.get(1..).unwrap_or(&[]).chunks(2) {
                if pair.len() == 2 && vm.designator_str(pair[0]) == "N" {
                    n = pair[1].as_fixnum().unwrap_or(1);
                }
            }
            if let Some((0, v_idx)) = sem.as_vector()
                && let SpecializedVector::General(vec) = &mut vm.heap.vectors[v_idx as usize]
                && vec.len() >= 3
            {
                let cur = vec[2].as_fixnum().unwrap_or(0);
                let next = (cur - n).max(0);
                vec[2] = Value::from_fixnum(next);
                return Ok(vec[2]);
            }
            Ok(Value::from_fixnum(0))
        });

        // `SB-SYS:INT-SAP` & `SB-SYS:SAP-INT` (System Area Pointers for FFI)
        self.def_builtin_in_pkg("SB-SYS", "INT-SAP", |_, args| {
            Ok(args.first().copied().unwrap_or(Value::from_fixnum(0)))
        });
        self.def_builtin_in_pkg("SB-SYS", "SAP-INT", |_, args| {
            Ok(args.first().copied().unwrap_or(Value::from_fixnum(0)))
        });

        // `SB-INTROSPECT:FUNCTION-LAMBDA-LIST` -> Inspects function parameters for SLIME/Agents!
        self.def_builtin_in_pkg("SB-INTROSPECT", "FUNCTION-LAMBDA-LIST", |vm, args| {
            let target = args.first().copied().unwrap_or(Value::NIL);
            let fn_val = if let Some(s) = target.as_symbol_raw() {
                vm.heap.symbols.get(SymbolId(s)).function
            } else {
                target
            };
            if let Some((0, idx)) = fn_val.as_function() {
                let closure = vm.closures[idx as usize].clone();
                let mut syms = Vec::new();
                for pat in &closure.params.required {
                    if let ParamPattern::Symbol(s) = pat {
                        syms.push(Value::from_symbol_raw(s.0));
                    }
                }
                Ok(vm.heap.list(&syms))
            } else {
                Ok(Value::NIL)
            }
        });
    }

    /// Bootstrap standard ANSI Common Lisp macros & list utilities in Common Lisp itself!
    /// Provenance: Clean-room ANSI X3.226-1994 / Public Domain CMUCL idioms.
    fn load_bootstrap_stdlib(&mut self) {
        let boot_src = r#"
            (defmacro when (test &rest body)
              `(if ,test (progn ,@body) nil))

            (defmacro unless (test &rest body)
              `(if ,test nil (progn ,@body)))

            (defmacro cond (&rest clauses)
              (if (null clauses)
                  nil
                  (let ((clause (car clauses))
                        (rest-clauses (cdr clauses)))
                    (if (eq (car clause) t)
                        `(progn ,@(cdr clause))
                        `(if ,(car clause)
                             (progn ,@(cdr clause))
                             (cond ,@rest-clauses))))))

            (defmacro and (&rest forms)
              (if (null forms)
                  t
                  (if (null (cdr forms))
                      (car forms)
                      `(if ,(car forms) (and ,@(cdr forms)) nil))))

            (defmacro or (&rest forms)
              (if (null forms)
                  nil
                  (if (null (cdr forms))
                      (car forms)
                      (let ((tmp 'RUCL::__OR_TMP))
                        `(let ((,tmp ,(car forms)))
                           (if ,tmp ,tmp (or ,@(cdr forms))))))))

            (defmacro prog1 (first-form &rest body)
              `(let ((RUCL::__PROG1_VAL ,first-form))
                 ,@body
                 RUCL::__PROG1_VAL))

            (defmacro dolist (spec &rest body)
              (let ((var (car spec))
                    (list-form (car (cdr spec)))
                    (result-form (car (cdr (cdr spec)))))
                `(block nil
                   (let ((RUCL::__DOLIST_CUR ,list-form)
                         (,var nil))
                     (tagbody
                       RUCL::__LOOP_START
                       (if (null RUCL::__DOLIST_CUR)
                           (go RUCL::__LOOP_END))
                       (setq ,var (car RUCL::__DOLIST_CUR))
                       (setq RUCL::__DOLIST_CUR (cdr RUCL::__DOLIST_CUR))
                       ,@body
                       (go RUCL::__LOOP_START)
                       RUCL::__LOOP_END)
                     ,result-form))))

            (defmacro dotimes (spec &rest body)
              (let ((var (car spec))
                    (count-form (car (cdr spec)))
                    (result-form (car (cdr (cdr spec)))))
                `(block nil
                   (let ((RUCL::__DOTIMES_LIMIT ,count-form)
                         (,var 0))
                     (tagbody
                       RUCL::__DOTIMES_START
                       (if (>= ,var RUCL::__DOTIMES_LIMIT)
                           (go RUCL::__DOTIMES_END))
                       ,@body
                       (setq ,var (1+ ,var))
                       (go RUCL::__DOTIMES_START)
                       RUCL::__DOTIMES_END)
                     ,result-form))))
        "#;
        self.eval_str(boot_src)
            .expect("Bootstrap stdlib must compile and load cleanly");
    }
}
